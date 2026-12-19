use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// A single structured latency/telemetry record emitted for an action or MCP tool call.
/// Privacy-first: raw text payloads are omitted unless `include_text` (`--timings-text`) is enabled.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TelemetryRecord {
    pub seq: u64,
    pub ts_unix_ms: u64,
    pub elapsed_ms: u64,
    pub kind: String,
    pub name: String,
    pub duration_ms: u64,
    pub success: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chars: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Aggregated latency percentiles and recent events for the current session.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TelemetrySummary {
    pub session_uptime_ms: u64,
    pub file_logging_enabled: bool,
    pub include_text: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub log_path: Option<String>,
    pub total_events: u64,
    pub success_count: u64,
    pub error_count: u64,
    pub p50_ms: u64,
    pub p95_ms: u64,
    pub max_ms: u64,
    pub mean_ms: f64,
    pub recent: Vec<TelemetryRecord>,
}

struct TelemetryInner {
    started_at: Instant,
    seq: u64,
    success_count: u64,
    error_count: u64,
    include_text: bool,
    log_path: Option<PathBuf>,
    log_file: Option<File>,
    ring: VecDeque<TelemetryRecord>,
    max_ring: usize,
}

/// Thread-safe monotonic telemetry recorder with optional JSONL file output.
pub struct TelemetryRecorder {
    inner: Mutex<TelemetryInner>,
}

static GLOBAL_TELEMETRY: OnceLock<TelemetryRecorder> = OnceLock::new();

pub fn global_telemetry() -> &'static TelemetryRecorder {
    GLOBAL_TELEMETRY.get_or_init(|| {
        let rec = TelemetryRecorder::new(500);
        if let Ok(path) = std::env::var("CU_TIMINGS_FILE") {
            if !path.trim().is_empty() {
                let include_text = std::env::var("CU_TIMINGS_TEXT")
                    .map(|v| {
                        matches!(
                            v.trim().to_lowercase().as_str(),
                            "1" | "true" | "on" | "yes"
                        )
                    })
                    .unwrap_or(false);
                let _ = rec.configure_file(Path::new(&path), include_text);
            }
        }
        rec
    })
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

impl TelemetryRecorder {
    pub fn new(max_ring: usize) -> Self {
        Self {
            inner: Mutex::new(TelemetryInner {
                started_at: Instant::now(),
                seq: 0,
                success_count: 0,
                error_count: 0,
                include_text: false,
                log_path: None,
                log_file: None,
                ring: VecDeque::with_capacity(max_ring.min(1024)),
                max_ring: max_ring.max(16),
            }),
        }
    }

    /// Enables append-only JSONL telemetry logging to `path`.
    pub fn configure_file(&self, path: &Path, include_text: bool) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let file = OpenOptions::new().create(true).append(true).open(path)?;
        if let Ok(mut g) = self.inner.lock() {
            g.include_text = include_text;
            g.log_path = Some(path.to_path_buf());
            g.log_file = Some(file);
        }
        Ok(())
    }

    /// Records a completed event (e.g., MCP tool call or agent step).
    pub fn record(
        &self,
        kind: &str,
        name: &str,
        duration_ms: u64,
        success: bool,
        raw_text: Option<&str>,
        detail: Option<&str>,
    ) {
        if let Ok(mut g) = self.inner.lock() {
            g.seq += 1;
            if success {
                g.success_count += 1;
            } else {
                g.error_count += 1;
            }
            let chars = raw_text.map(|s| s.chars().count());
            let text = if g.include_text {
                raw_text.map(|s| s.to_string())
            } else {
                None
            };
            let rec = TelemetryRecord {
                seq: g.seq,
                ts_unix_ms: unix_ms(),
                elapsed_ms: g.started_at.elapsed().as_millis() as u64,
                kind: kind.to_string(),
                name: name.to_string(),
                duration_ms,
                success,
                chars,
                text,
                detail: detail.map(|s| s.to_string()),
            };
            if let Some(ref mut f) = g.log_file {
                if let Ok(line) = serde_json::to_string(&rec) {
                    let _ = writeln!(f, "{}", line);
                }
            }
            if g.ring.len() >= g.max_ring {
                g.ring.pop_front();
            }
            g.ring.push_back(rec);
        }
    }

    /// Resets in-memory telemetry counters and ring buffer.
    pub fn reset(&self) {
        if let Ok(mut g) = self.inner.lock() {
            g.seq = 0;
            g.success_count = 0;
            g.error_count = 0;
            g.ring.clear();
        }
    }

    /// Returns a summary with p50/p95/max/mean latency and the `recent_limit` newest records.
    pub fn summary(&self, recent_limit: usize) -> TelemetrySummary {
        let g = match self.inner.lock() {
            Ok(g) => g,
            Err(_) => {
                return TelemetrySummary {
                    session_uptime_ms: 0,
                    file_logging_enabled: false,
                    include_text: false,
                    log_path: None,
                    total_events: 0,
                    success_count: 0,
                    error_count: 0,
                    p50_ms: 0,
                    p95_ms: 0,
                    max_ms: 0,
                    mean_ms: 0.0,
                    recent: Vec::new(),
                }
            }
        };

        let mut durations: Vec<u64> = g.ring.iter().map(|r| r.duration_ms).collect();
        durations.sort_unstable();

        let (p50_ms, p95_ms, max_ms, mean_ms) = if durations.is_empty() {
            (0, 0, 0, 0.0)
        } else {
            let n = durations.len();
            let p50 = durations[(n - 1) / 2];
            let p95 = durations[((n - 1) * 95) / 100];
            let max = *durations.last().unwrap_or(&0);
            let sum: u64 = durations.iter().sum();
            (p50, p95, max, (sum as f64) / (n as f64))
        };

        let lim = recent_limit.min(g.ring.len());
        let recent: Vec<TelemetryRecord> = g
            .ring
            .iter()
            .rev()
            .take(lim)
            .cloned()
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();

        TelemetrySummary {
            session_uptime_ms: g.started_at.elapsed().as_millis() as u64,
            file_logging_enabled: g.log_file.is_some(),
            include_text: g.include_text,
            log_path: g.log_path.as_ref().map(|p| p.to_string_lossy().to_string()),
            total_events: g.seq,
            success_count: g.success_count,
            error_count: g.error_count,
            p50_ms,
            p95_ms,
            max_ms,
            mean_ms,
            recent,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_text_by_default_and_computes_percentiles() {
        let rec = TelemetryRecorder::new(64);
        rec.record("tool", "cu_type", 10, true, Some("super-secret"), None);
        rec.record("tool", "cu_observe", 40, true, None, Some("12 marks"));
        rec.record("tool", "cu_click", 100, false, None, Some("stale"));

        let s = rec.summary(10);
        assert_eq!(s.total_events, 3);
        assert_eq!(s.success_count, 2);
        assert_eq!(s.error_count, 1);
        assert_eq!(s.p50_ms, 40);
        assert_eq!(s.max_ms, 100);
        assert_eq!(s.recent[0].chars, Some(12));
        assert!(
            s.recent[0].text.is_none(),
            "Text must be redacted by default"
        );
    }

    #[test]
    fn writes_jsonl_when_file_configured() {
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("timings.jsonl");
        let rec = TelemetryRecorder::new(32);
        rec.configure_file(&file_path, true).unwrap();
        rec.record("step", "click_mark", 15, true, Some("hello"), None);

        let content = std::fs::read_to_string(&file_path).unwrap();
        let line: serde_json::Value = serde_json::from_str(content.trim()).unwrap();
        assert_eq!(line["name"], "click_mark");
        assert_eq!(line["text"], "hello");
        assert_eq!(line["chars"], 5);
    }
}
