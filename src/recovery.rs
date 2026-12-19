use serde::{Deserialize, Serialize};

/// Detects stuck autonomous agent loops where consecutive actions produce no observable
/// UI structure or visual change (inspired by Airglide's `StallDetector`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StallDetector {
    pub max_consecutive_stalls: usize,
    pub consecutive_stalls: usize,
    last_fingerprint: Option<u64>,
}

impl Default for StallDetector {
    fn default() -> Self {
        Self::new(3)
    }
}

impl StallDetector {
    pub fn new(max_consecutive_stalls: usize) -> Self {
        Self {
            max_consecutive_stalls: max_consecutive_stalls.max(1),
            consecutive_stalls: 0,
            last_fingerprint: None,
        }
    }

    pub fn is_stalled(&self) -> bool {
        self.consecutive_stalls >= self.max_consecutive_stalls
    }

    pub fn reset(&mut self) {
        self.consecutive_stalls = 0;
        self.last_fingerprint = None;
    }

    /// Records whether the latest action caused a real state change or closed the target window.
    /// Returns `true` when the consecutive stall threshold has been reached.
    pub fn record(&mut self, changed: bool, window_closed: bool) -> bool {
        if changed || window_closed {
            self.consecutive_stalls = 0;
        } else {
            self.consecutive_stalls += 1;
        }
        self.is_stalled()
    }

    /// Records a combined state fingerprint `(hwnd, title, marks_count, visual_checksum)`.
    /// Returns `(changed, is_stalled)`.
    pub fn record_state(
        &mut self,
        hwnd: isize,
        title: &str,
        marks_count: usize,
        visual_checksum: u64,
    ) -> (bool, bool) {
        let fp = compute_state_fingerprint(hwnd, title, marks_count, visual_checksum);
        let changed = match self.last_fingerprint {
            None => true,
            Some(prev) => prev != fp,
        };
        self.last_fingerprint = Some(fp);
        let stalled = self.record(changed, false);
        (changed, stalled)
    }
}

/// Computes a fast 64-bit FNV-1a fingerprint representing the observable desktop state.
pub fn compute_state_fingerprint(
    hwnd: isize,
    title: &str,
    marks_count: usize,
    visual_checksum: u64,
) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in hwnd.to_le_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    for b in title.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    for b in (marks_count as u64).to_le_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    for b in visual_checksum.to_le_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// Fingerprint of a committed desktop edit used to suppress duplicate re-execution on retries.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommittedEdit {
    pub action_summary: String,
    pub window_hwnd: isize,
    pub before_hash: u64,
    pub after_hash: Option<u64>,
    pub timestamp_ms: u64,
}

/// Decision returned by `DuplicateActionGuard::evaluate_retry`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum DuplicateDecision {
    SafeToExecute,
    SkipAlreadyApplied { reason: String },
    InspectBeforeActing { reason: String },
}

/// Tracks recently committed mutating actions so retries after transient reconnects or tool
/// timeouts never accidentally double-paste, double-click, or double-submit an already-applied edit.
#[derive(Debug, Clone, Default)]
pub struct DuplicateActionGuard {
    committed: Vec<CommittedEdit>,
    max_entries: usize,
}

impl DuplicateActionGuard {
    pub fn new(max_entries: usize) -> Self {
        Self {
            committed: Vec::new(),
            max_entries: max_entries.clamp(8, 512),
        }
    }

    pub fn record_committed(
        &mut self,
        action_summary: impl Into<String>,
        window_hwnd: isize,
        before_hash: u64,
        after_hash: Option<u64>,
        timestamp_ms: u64,
    ) {
        self.committed.push(CommittedEdit {
            action_summary: action_summary.into(),
            window_hwnd,
            before_hash,
            after_hash,
            timestamp_ms,
        });
        if self.committed.len() > self.max_entries {
            let excess = self.committed.len() - self.max_entries;
            self.committed.drain(0..excess);
        }
    }

    pub fn clear(&mut self) {
        self.committed.clear();
    }

    pub fn len(&self) -> usize {
        self.committed.len()
    }

    pub fn is_empty(&self) -> bool {
        self.committed.is_empty()
    }

    /// Evaluates whether retrying `action_summary` against `window_hwnd` with `current_hash`
    /// is safe, already applied, or requires fresh host inspection.
    pub fn evaluate_retry(
        &self,
        action_summary: &str,
        window_hwnd: isize,
        current_hash: u64,
    ) -> DuplicateDecision {
        for entry in self.committed.iter().rev() {
            if entry.window_hwnd != window_hwnd || entry.action_summary != action_summary {
                continue;
            }
            if let Some(after) = entry.after_hash {
                if current_hash == after && after != entry.before_hash {
                    return DuplicateDecision::SkipAlreadyApplied {
                        reason: format!(
                            "Action '{}' already transitioned HWND {} to current state (hash={:#x}).",
                            action_summary, window_hwnd, current_hash
                        ),
                    };
                }
                if current_hash != entry.before_hash {
                    return DuplicateDecision::InspectBeforeActing {
                        reason: format!(
                            "Host state on HWND {} diverged since '{}' was committed; re-observe before retrying.",
                            window_hwnd, action_summary
                        ),
                    };
                }
            }
        }
        DuplicateDecision::SafeToExecute
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stall_detector_trips_on_repeated_unchanged_states() {
        let mut det = StallDetector::new(2);
        assert_eq!(det.record_state(100, "Notepad", 5, 0xABCD), (true, false));
        assert_eq!(det.record_state(100, "Notepad", 5, 0xABCD), (false, false));
        assert_eq!(det.record_state(100, "Notepad", 5, 0xABCD), (false, true));
        assert!(det.is_stalled());

        // Real change resets consecutive stall counter
        assert_eq!(det.record_state(100, "Notepad*", 6, 0x1234), (true, false));
        assert!(!det.is_stalled());
    }

    #[test]
    fn duplicate_guard_suppresses_already_applied_retry() {
        let mut guard = DuplicateActionGuard::new(32);
        guard.record_committed("fill_mark:3:hello", 42, 0x1111, Some(0x2222), 1000);

        assert!(matches!(
            guard.evaluate_retry("fill_mark:3:hello", 42, 0x2222),
            DuplicateDecision::SkipAlreadyApplied { .. }
        ));
        assert!(matches!(
            guard.evaluate_retry("fill_mark:3:hello", 42, 0x3333),
            DuplicateDecision::InspectBeforeActing { .. }
        ));
        assert_eq!(
            guard.evaluate_retry("fill_mark:3:hello", 42, 0x1111),
            DuplicateDecision::SafeToExecute
        );
    }
}
