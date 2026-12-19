use crate::desktop;
use crate::policy::SafetyMode;
use crate::screen;
use crate::takeover;
use crate::types::{Monitor, Rect};
use crate::window;
use serde::{Deserialize, Serialize};
use std::sync::mpsc;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ElevatedWindowSummary {
    pub hwnd: isize,
    pub pid: u32,
    pub process_name: String,
    pub title: String,
}

/// Comprehensive Windows environment & automation readiness diagnostic report (`cu doctor` / `cu_diagnostics`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiagnosticsReport {
    pub version: String,
    pub pid: u32,
    pub dpi_v2_initialized: bool,
    pub input_desktop_open: bool,
    pub uia_responsive: bool,
    pub uia_probe_ms: u64,
    pub screen_capture_ok: bool,
    pub integrity_level_rid: Option<u32>,
    pub integrity_level: String,
    pub is_elevated: bool,
    pub elevated_blocking_windows: Vec<ElevatedWindowSummary>,
    pub monitor_count: usize,
    pub monitors: Vec<Monitor>,
    pub safety_mode: SafetyMode,
    pub human_takeover_hooks_active: bool,
    pub warnings: Vec<String>,
    pub healthy: bool,
}

fn probe_uia_bounded(timeout: Duration) -> (bool, u64) {
    let start = Instant::now();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = desktop::attach_thread_to_input_desktop();
        let mut ok = false;
        for _ in 0..5 {
            if uiautomation::core::UIAutomation::new()
                .and_then(|a| a.get_root_element())
                .is_ok()
            {
                ok = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = tx.send(ok);
    });
    match rx.recv_timeout(timeout) {
        Ok(ok) => (ok, start.elapsed().as_millis() as u64),
        Err(_) => (false, start.elapsed().as_millis() as u64),
    }
}

/// Runs a full non-destructive health & permissions probe of the Windows automation environment.
/// All probes are timeout-bounded so hung desktop windows can never freeze `cu doctor`.
pub fn run_diagnostics() -> DiagnosticsReport {
    desktop::enable_per_monitor_dpi_v2();

    let input_desktop_open = desktop::is_input_desktop_open();
    let (uia_responsive, uia_probe_ms) = probe_uia_bounded(Duration::from_millis(1500));

    let monitors = screen::list_monitors().unwrap_or_default();
    let screen_capture_ok = if let Some(primary) = monitors
        .iter()
        .find(|m| m.is_primary)
        .or_else(|| monitors.first())
    {
        crate::pixel::region_visual_checksum(Rect {
            x: primary.rect.x,
            y: primary.rect.y,
            width: 8,
            height: 8,
        })
        .is_ok()
    } else {
        false
    };

    let integrity_level_rid = desktop::current_process_integrity_level();
    let integrity_level = integrity_level_rid
        .map(desktop::integrity_level_name)
        .unwrap_or("Unknown")
        .to_string();
    let is_elevated = desktop::is_current_process_elevated();

    let elevated_blocking_windows: Vec<ElevatedWindowSummary> =
        window::list_elevated_visible_windows()
            .into_iter()
            .take(12)
            .map(|w| ElevatedWindowSummary {
                hwnd: w.hwnd,
                pid: w.pid,
                process_name: window::process_name_for_pid(w.pid)
                    .unwrap_or_else(|| format!("PID {}", w.pid)),
                title: w.title,
            })
            .collect();

    let mut warnings = Vec::new();
    if !input_desktop_open {
        warnings.push(
            "Input desktop is not open (screen locked, UAC secure desktop active, or Session 0 service)."
                .into(),
        );
    }
    if !uia_responsive {
        warnings.push(format!(
            "Windows UI Automation did not respond within {} ms.",
            uia_probe_ms
        ));
    }
    if !screen_capture_ok {
        warnings.push("GDI screen capture probe failed on the primary display.".into());
    }
    if !elevated_blocking_windows.is_empty() {
        warnings.push(format!(
            "{} visible elevated window(s) will block SendInput via Windows UIPI unless computeruse runs elevated.",
            elevated_blocking_windows.len()
        ));
    }

    let healthy = input_desktop_open && uia_responsive && screen_capture_ok && !monitors.is_empty();

    DiagnosticsReport {
        version: env!("CARGO_PKG_VERSION").to_string(),
        pid: std::process::id(),
        dpi_v2_initialized: desktop::is_dpi_v2_initialized(),
        input_desktop_open,
        uia_responsive,
        uia_probe_ms,
        screen_capture_ok,
        integrity_level_rid,
        integrity_level,
        is_elevated,
        elevated_blocking_windows,
        monitor_count: monitors.len(),
        monitors,
        safety_mode: SafetyMode::from_env(),
        human_takeover_hooks_active: takeover::hooks_active(),
        warnings,
        healthy,
    }
}
