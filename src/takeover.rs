use crate::desktop::is_own_input_tag;
use crate::error::{CuError, Result};
use crate::types::Point;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Category of human takeover detected while an autonomous agent is acting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HumanTakeoverKind {
    ExplicitUserTakeover,
    PointerMoved,
    HardwareInput,
    FrontAppSwitched,
}

/// Recorded event describing when and why the agent yielded control to the human.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HumanTakeoverEvent {
    pub kind: HumanTakeoverKind,
    pub detected_at_ms: u64,
    pub detail: String,
}

/// Live status snapshot of the `HumanTakeoverMonitor` and optional OS input hooks.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HumanTakeoverStatus {
    pub enabled: bool,
    pub hooks_active: bool,
    pub human_in_control: bool,
    pub explicit_pause: bool,
    pub pointer_tolerance_px: f64,
    pub yield_cooldown_ms: u64,
    pub human_events_observed: u64,
    pub own_events_observed: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_event: Option<HumanTakeoverEvent>,
}

// ---------------------------------------------------------------------------
// Global low-level Windows input hook watcher (lazy, zero-overhead when off)
// ---------------------------------------------------------------------------

static MONO_ORIGIN: OnceLock<Instant> = OnceLock::new();
static HOOKS_ACTIVE: AtomicBool = AtomicBool::new(false);
static HOOK_THREAD_ID: AtomicU32 = AtomicU32::new(0);
static HUMAN_EVENTS: AtomicU64 = AtomicU64::new(0);
static OWN_EVENTS: AtomicU64 = AtomicU64::new(0);
static LAST_HUMAN_HW_MS: AtomicI64 = AtomicI64::new(-1);
static HOOK_GATE: OnceLock<Mutex<Option<std::thread::JoinHandle<()>>>> = OnceLock::new();

#[inline]
pub fn monotonic_ms() -> u64 {
    MONO_ORIGIN.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// Returns milliseconds elapsed since the last physical human mouse click, wheel, or key press
/// observed by the low-level input hook, or `None` if hooks are not running or no physical input
/// has been observed yet.
pub fn ms_since_last_human_hardware_input() -> Option<u64> {
    if !HOOKS_ACTIVE.load(Ordering::Acquire) {
        return None;
    }
    let last = LAST_HUMAN_HW_MS.load(Ordering::Acquire);
    if last < 0 {
        return None;
    }
    Some(monotonic_ms().saturating_sub(last as u64))
}

pub fn hooks_active() -> bool {
    HOOKS_ACTIVE.load(Ordering::Acquire)
}

pub fn human_events_count() -> u64 {
    HUMAN_EVENTS.load(Ordering::Relaxed)
}

pub fn own_events_count() -> u64 {
    OWN_EVENTS.load(Ordering::Relaxed)
}

/// Starts the background low-level `WH_MOUSE_LL` + `WH_KEYBOARD_LL` watcher thread.
/// Every event stamped with `CU_OWN_INPUT_TAG` is ignored as synthetic; physical human clicks,
/// scroll wheel events, and keystrokes update the hardware-activity timestamp immediately.
pub fn start_input_hooks() -> bool {
    let gate = HOOK_GATE.get_or_init(|| Mutex::new(None));
    let mut guard = match gate.lock() {
        Ok(g) => g,
        Err(_) => return false,
    };
    if guard.is_some() {
        return HOOKS_ACTIVE.load(Ordering::Acquire);
    }

    let ready = std::sync::Arc::new((Mutex::new(false), std::sync::Condvar::new()));
    let ready_clone = ready.clone();

    let handle = std::thread::Builder::new()
        .name("cu-input-watch".into())
        .spawn(move || {
            run_hook_pump(ready_clone);
        });

    match handle {
        Ok(h) => {
            *guard = Some(h);
            let (lock, cvar) = &*ready;
            if let Ok(mut done) = lock.lock() {
                let deadline = Instant::now() + Duration::from_millis(1500);
                while !*done {
                    let rem = deadline.saturating_duration_since(Instant::now());
                    if rem.is_zero() {
                        break;
                    }
                    let (next, _) = cvar.wait_timeout(done, rem).unwrap();
                    done = next;
                }
            }
            HOOKS_ACTIVE.load(Ordering::Acquire)
        }
        Err(_) => false,
    }
}

/// Stops the background low-level input watcher thread and unhooks cleanly.
pub fn stop_input_hooks() {
    let gate = HOOK_GATE.get_or_init(|| Mutex::new(None));
    let handle = {
        let mut guard = match gate.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        let tid = HOOK_THREAD_ID.swap(0, Ordering::AcqRel);
        if tid != 0 {
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::PostThreadMessageW(
                    tid,
                    0x0012, // WM_QUIT
                    windows::Win32::Foundation::WPARAM(0),
                    windows::Win32::Foundation::LPARAM(0),
                );
            }
        }
        guard.take()
    };
    if let Some(h) = handle {
        let _ = h.join();
    }
    HOOKS_ACTIVE.store(false, Ordering::Release);
}

fn run_hook_pump(ready: std::sync::Arc<(Mutex<bool>, std::sync::Condvar)>) {
    use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, GetMessageW, PeekMessageW, SetWindowsHookExW, UnhookWindowsHookEx,
        KBDLLHOOKSTRUCT, MSG, MSLLHOOKSTRUCT, PM_NOREMOVE, WH_KEYBOARD_LL, WH_MOUSE_LL,
    };

    unsafe extern "system" fn mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code >= 0 && lparam.0 != 0 {
            let info = &*(lparam.0 as *const MSLLHOOKSTRUCT);
            let msg = wparam.0 as u32;
            let is_button_or_wheel =
                matches!(msg, 0x0201 | 0x0204 | 0x0207 | 0x020B | 0x020A | 0x020E);
            if is_own_input_tag(info.dwExtraInfo) {
                OWN_EVENTS.fetch_add(1, Ordering::Relaxed);
            } else {
                HUMAN_EVENTS.fetch_add(1, Ordering::Relaxed);
                if is_button_or_wheel {
                    LAST_HUMAN_HW_MS.store(monotonic_ms() as i64, Ordering::Release);
                }
            }
        }
        CallNextHookEx(None, code, wparam, lparam)
    }

    unsafe extern "system" fn key_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code >= 0 && lparam.0 != 0 {
            let msg = wparam.0 as u32;
            if msg == 0x0100 || msg == 0x0104 {
                // WM_KEYDOWN / WM_SYSKEYDOWN
                let info = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
                if is_own_input_tag(info.dwExtraInfo) {
                    OWN_EVENTS.fetch_add(1, Ordering::Relaxed);
                } else {
                    HUMAN_EVENTS.fetch_add(1, Ordering::Relaxed);
                    LAST_HUMAN_HW_MS.store(monotonic_ms() as i64, Ordering::Release);
                }
            }
        }
        CallNextHookEx(None, code, wparam, lparam)
    }

    unsafe {
        let tid = GetCurrentThreadId();
        HOOK_THREAD_ID.store(tid, Ordering::Release);
        let hmod = GetModuleHandleW(None).ok().map(Into::into);
        let mouse_hook = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), hmod, 0).ok();
        let key_hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(key_proc), hmod, 0).ok();
        let active = mouse_hook.is_some() && key_hook.is_some();
        HOOKS_ACTIVE.store(active, Ordering::Release);

        // Force message queue creation before signaling ready
        let mut msg = MSG::default();
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
        {
            let (lock, cvar) = &*ready;
            if let Ok(mut done) = lock.lock() {
                *done = true;
                cvar.notify_all();
            }
        }

        if active {
            while GetMessageW(&mut msg, None, 0, 0).0 > 0 {}
        }

        if let Some(h) = mouse_hook {
            let _ = UnhookWindowsHookEx(h);
        }
        if let Some(h) = key_hook {
            let _ = UnhookWindowsHookEx(h);
        }
        HOOKS_ACTIVE.store(false, Ordering::Release);
        HOOK_THREAD_ID.store(0, Ordering::Release);
    }
}

// ---------------------------------------------------------------------------
// HumanTakeoverMonitor state machine (deterministic & testable)
// ---------------------------------------------------------------------------

/// Monitors whether the human has taken back physical control of the desktop (pointer drift,
/// physical hardware input, foreground app switch, or explicit pause).
pub struct HumanTakeoverMonitor {
    pub enabled: bool,
    pub pointer_tolerance_px: f64,
    pub synthetic_grace_ms: u64,
    pub yield_cooldown_ms: u64,
    pub own_activation_window_ms: u64,
    explicit_pause: bool,
    expected_pointer: Option<Point>,
    last_synthetic_input_ms: Option<u64>,
    own_activation_ms: Option<u64>,
    yield_until_ms: Option<u64>,
    last_event: Option<HumanTakeoverEvent>,
}

impl Default for HumanTakeoverMonitor {
    fn default() -> Self {
        let enabled = std::env::var("CU_HUMAN_TAKEOVER")
            .map(|v| {
                matches!(
                    v.trim().to_lowercase().as_str(),
                    "1" | "true" | "on" | "yes"
                )
            })
            .unwrap_or(false);
        Self::new(enabled)
    }
}

impl HumanTakeoverMonitor {
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled,
            pointer_tolerance_px: 18.0,
            synthetic_grace_ms: 60,
            yield_cooldown_ms: 800,
            own_activation_window_ms: 2000,
            explicit_pause: false,
            expected_pointer: None,
            last_synthetic_input_ms: None,
            own_activation_ms: None,
            yield_until_ms: None,
            last_event: None,
        }
    }

    pub fn enable(&mut self, install_hooks: bool) -> bool {
        self.enabled = true;
        if install_hooks {
            start_input_hooks()
        } else {
            hooks_active()
        }
    }

    pub fn disable(&mut self) {
        self.enabled = false;
        self.resume();
    }

    pub fn pause(&mut self, reason: impl Into<String>) {
        self.pause_at(monotonic_ms(), reason);
    }

    pub fn pause_at(&mut self, now_ms: u64, reason: impl Into<String>) {
        self.explicit_pause = true;
        self.last_event = Some(HumanTakeoverEvent {
            kind: HumanTakeoverKind::ExplicitUserTakeover,
            detected_at_ms: now_ms,
            detail: reason.into(),
        });
    }

    pub fn resume(&mut self) {
        self.explicit_pause = false;
        self.yield_until_ms = None;
        self.last_event = None;
        self.expected_pointer = None;
    }

    pub fn record_synthetic_pointer(&mut self, at: Point) {
        self.record_synthetic_pointer_at(monotonic_ms(), at);
    }

    pub fn record_synthetic_pointer_at(&mut self, now_ms: u64, at: Point) {
        self.expected_pointer = Some(at);
        self.last_synthetic_input_ms = Some(now_ms);
    }

    pub fn record_synthetic_input(&mut self) {
        self.last_synthetic_input_ms = Some(monotonic_ms());
    }

    pub fn record_own_activation(&mut self) {
        self.own_activation_ms = Some(monotonic_ms());
    }

    pub fn end_pointer_action(&mut self) {
        self.expected_pointer = None;
    }

    pub fn is_human_in_control_at(&self, now_ms: u64) -> bool {
        if self.explicit_pause {
            return true;
        }
        if let Some(until) = self.yield_until_ms {
            if now_ms < until {
                return true;
            }
        }
        false
    }

    pub fn status(&self) -> HumanTakeoverStatus {
        let now_ms = monotonic_ms();
        HumanTakeoverStatus {
            enabled: self.enabled,
            hooks_active: hooks_active(),
            human_in_control: self.is_human_in_control_at(now_ms),
            explicit_pause: self.explicit_pause,
            pointer_tolerance_px: self.pointer_tolerance_px,
            yield_cooldown_ms: self.yield_cooldown_ms,
            human_events_observed: human_events_count(),
            own_events_observed: own_events_count(),
            last_event: self.last_event.clone(),
        }
    }

    /// Evaluates takeover using live Windows probes (`GetCursorPos` + low-level input hook).
    pub fn check_takeover_live(
        &mut self,
        expected_front_pid: Option<u32>,
        current_front_pid: Option<u32>,
    ) -> Option<HumanTakeoverEvent> {
        if !self.enabled && !self.explicit_pause {
            return None;
        }
        let cur_ptr = crate::screen::cursor_position().ok();
        let hw_idle = ms_since_last_human_hardware_input();
        self.check_takeover_at(
            monotonic_ms(),
            expected_front_pid,
            current_front_pid,
            cur_ptr,
            hw_idle,
        )
    }

    /// Pure deterministic takeover check (injected clock & probe readings for zero-flake tests).
    pub fn check_takeover_at(
        &mut self,
        now_ms: u64,
        expected_front_pid: Option<u32>,
        current_front_pid: Option<u32>,
        current_pointer: Option<Point>,
        ms_since_hw_input: Option<u64>,
    ) -> Option<HumanTakeoverEvent> {
        if self.explicit_pause {
            let ev = self.last_event.clone().unwrap_or(HumanTakeoverEvent {
                kind: HumanTakeoverKind::ExplicitUserTakeover,
                detected_at_ms: now_ms,
                detail: "User explicitly paused agent control.".into(),
            });
            self.last_event = Some(ev.clone());
            return Some(ev);
        }
        if !self.enabled {
            return None;
        }
        if let Some(until) = self.yield_until_ms {
            if now_ms < until {
                return self.last_event.clone();
            }
        }

        // 1. Foreground app switch (unless agent activated a window itself recently with no human hw input since)
        if let (Some(exp), Some(cur)) = (expected_front_pid, current_front_pid) {
            if exp != 0 && cur != 0 && exp != cur {
                let own_switch = self
                    .own_activation_ms
                    .map(|own_at| {
                        now_ms.saturating_sub(own_at) <= self.own_activation_window_ms
                            && ms_since_hw_input
                                .map(|idle| now_ms.saturating_sub(idle) <= own_at)
                                .unwrap_or(true)
                    })
                    .unwrap_or(false);
                if !own_switch {
                    return Some(self.yield_control(
                        now_ms,
                        HumanTakeoverKind::FrontAppSwitched,
                        format!(
                            "Active application changed from PID {} to PID {}.",
                            exp, cur
                        ),
                    ));
                }
            }
        }

        // 2. Pointer moved away from expected synthetic target
        if let (Some(target), Some(actual)) = (self.expected_pointer, current_pointer) {
            let dx = (actual.x - target.x) as f64;
            let dy = (actual.y - target.y) as f64;
            let dist = (dx * dx + dy * dy).sqrt();
            if dist > self.pointer_tolerance_px {
                return Some(self.yield_control(
                    now_ms,
                    HumanTakeoverKind::PointerMoved,
                    format!(
                        "Human moved pointer {} px away from agent target ({}, {}).",
                        dist.round() as i32,
                        target.x,
                        target.y
                    ),
                ));
            }
        }

        // 3. Recent physical keyboard or mouse button/wheel input (outside synthetic grace window)
        if let Some(idle_ms) = ms_since_hw_input {
            let within_grace = self
                .last_synthetic_input_ms
                .map(|s| now_ms.saturating_sub(s) <= self.synthetic_grace_ms)
                .unwrap_or(false);
            if !within_grace && idle_ms <= 150 {
                return Some(self.yield_control(
                    now_ms,
                    HumanTakeoverKind::HardwareInput,
                    format!(
                        "Physical keyboard or mouse input detected ({} ms ago).",
                        idle_ms
                    ),
                ));
            }
        }

        None
    }

    /// Returns `Err(CuError::HumanTakeover)` if the human currently owns control.
    pub fn ensure_agent_control(
        &mut self,
        expected_front_pid: Option<u32>,
        current_front_pid: Option<u32>,
    ) -> Result<()> {
        if let Some(ev) = self.check_takeover_live(expected_front_pid, current_front_pid) {
            return Err(CuError::HumanTakeover(format!(
                "{} Call cu_human_takeover(action='resume') to resume.",
                ev.detail
            )));
        }
        Ok(())
    }

    fn yield_control(
        &mut self,
        now_ms: u64,
        kind: HumanTakeoverKind,
        detail: String,
    ) -> HumanTakeoverEvent {
        let ev = HumanTakeoverEvent {
            kind,
            detected_at_ms: now_ms,
            detail,
        };
        self.last_event = Some(ev.clone());
        self.yield_until_ms = Some(now_ms + self.yield_cooldown_ms);
        ev
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pointer_drift_triggers_takeover_and_cooldown() {
        let mut mon = HumanTakeoverMonitor::new(true);
        mon.record_synthetic_pointer_at(1000, Point { x: 500, y: 500 });

        // Within tolerance -> no takeover
        assert!(mon
            .check_takeover_at(1100, None, None, Some(Point { x: 505, y: 505 }), None)
            .is_none());

        // Moved 80px away -> takeover triggered
        let ev = mon
            .check_takeover_at(1200, None, None, Some(Point { x: 580, y: 500 }), None)
            .unwrap();
        assert_eq!(ev.kind, HumanTakeoverKind::PointerMoved);
        assert!(mon.is_human_in_control_at(1500));

        // Cooldown expires after 800ms
        mon.end_pointer_action();
        assert!(!mon.is_human_in_control_at(2100));
        assert!(mon
            .check_takeover_at(2100, None, None, Some(Point { x: 580, y: 500 }), None)
            .is_none());
    }

    #[test]
    fn explicit_pause_holds_until_resume() {
        let mut mon = HumanTakeoverMonitor::new(false);
        mon.pause_at(100, "User pressed stop");
        assert!(mon.is_human_in_control_at(999_999));
        let ev = mon
            .check_takeover_at(999_999, None, None, None, None)
            .unwrap();
        assert_eq!(ev.kind, HumanTakeoverKind::ExplicitUserTakeover);

        mon.resume();
        assert!(!mon.is_human_in_control_at(999_999));
    }

    #[test]
    fn foreground_switch_detects_user_alt_tab_but_ignores_own_activation() {
        let mut mon = HumanTakeoverMonitor::new(true);
        mon.own_activation_ms = Some(1000);
        // Within own activation window & no hardware input -> allowed
        assert!(mon
            .check_takeover_at(1500, Some(100), Some(200), None, None)
            .is_none());

        // Outside own activation window -> user switched app
        let ev = mon
            .check_takeover_at(4000, Some(100), Some(200), None, None)
            .unwrap();
        assert_eq!(ev.kind, HumanTakeoverKind::FrontAppSwitched);
    }
}
