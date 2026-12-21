use crate::error::{CuError, Result};
use crate::types::{Rect, WindowInfo};
use std::mem;
use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetForegroundWindow, GetWindowLongPtrW, GetWindowRect,
    GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow,
    IsWindowVisible, IsZoomed, SetForegroundWindow, SetLayeredWindowAttributes, SetWindowLongPtrW,
    SetWindowPos, ShowWindow, GWL_EXSTYLE, HWND_NOTOPMOST, HWND_TOPMOST, LWA_ALPHA, SWP_NOMOVE,
    SWP_NOSIZE, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE, WS_EX_LAYERED,
};

unsafe fn build_window_info(hwnd: HWND) -> WindowInfo {
    let len = GetWindowTextLengthW(hwnd).max(0) as usize;
    let mut title_buf = vec![0u16; len + 1];
    let got = GetWindowTextW(hwnd, &mut title_buf).max(0) as usize;
    let title = String::from_utf16_lossy(&title_buf[..got]).to_string();

    let mut cls_buf = [0u16; 256];
    let clen = GetClassNameW(hwnd, &mut cls_buf).max(0) as usize;
    let class_name = String::from_utf16_lossy(&cls_buf[..clen]).to_string();

    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));

    let mut r = RECT::default();
    let _ = GetWindowRect(hwnd, &mut r);

    WindowInfo {
        hwnd: hwnd.0 as isize,
        title,
        class_name,
        pid,
        rect: Rect {
            x: r.left,
            y: r.top,
            width: (r.right - r.left).max(0) as u32,
            height: (r.bottom - r.top).max(0) as u32,
        },
        is_visible: IsWindowVisible(hwnd).as_bool(),
        is_minimized: IsIconic(hwnd).as_bool(),
        is_maximized: IsZoomed(hwnd).as_bool(),
    }
}

pub fn list_windows(visible_only: bool) -> Result<Vec<WindowInfo>> {
    let _ = crate::desktop::attach_thread_to_input_desktop();
    unsafe {
        let mut out: Vec<WindowInfo> = Vec::new();
        let ptr = &mut out as *mut Vec<WindowInfo>;
        unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> windows::core::BOOL {
            let out = &mut *(lparam.0 as *mut Vec<WindowInfo>);
            out.push(build_window_info(hwnd));
            windows::core::BOOL(1)
        }
        let _ = EnumWindows(Some(cb), LPARAM(ptr as isize));
        if visible_only {
            out.retain(|w| w.is_visible && !w.title.is_empty());
        }
        Ok(out)
    }
}

pub fn find_window(title_contains: &str) -> Result<WindowInfo> {
    let wins = list_windows(false)?;
    let lower = title_contains.to_lowercase();
    // 1. Prioritize visible windows with non-empty dimensions
    if let Some(w) = wins.iter().find(|w| {
        w.is_visible
            && (w.is_minimized || (w.rect.width > 10 && w.rect.height > 10))
            && w.title.to_lowercase().contains(&lower)
    }) {
        return Ok(w.clone());
    }
    // 2. Fallback to any visible window matching title
    if let Some(w) = wins
        .iter()
        .find(|w| w.is_visible && w.title.to_lowercase().contains(&lower))
    {
        return Ok(w.clone());
    }
    // 3. Last resort: hidden/background windows matching title
    wins.into_iter()
        .find(|w| w.title.to_lowercase().contains(&lower))
        .ok_or_else(|| CuError::NotFound(format!("window '{}'", title_contains)))
}

pub fn find_window_by_hwnd(hwnd: isize) -> Result<WindowInfo> {
    if hwnd == 0 {
        return Err(CuError::NotFound("hwnd 0".into()));
    }
    unsafe {
        let h = HWND(hwnd as *mut _);
        if !IsWindow(Some(h)).as_bool() {
            return Err(CuError::NotFound(format!("hwnd {}", hwnd)));
        }
        Ok(build_window_info(h))
    }
}

pub fn foreground_window() -> Result<WindowInfo> {
    let _ = crate::desktop::attach_thread_to_input_desktop();
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return Err(CuError::NotFound("no foreground window".into()));
        }
        Ok(build_window_info(hwnd))
    }
}

pub fn focus_window(hwnd: isize) -> Result<()> {
    unsafe {
        let frame_h = HWND(hwnd as *mut _);
        if !IsWindow(Some(frame_h)).as_bool() {
            return Err(CuError::NotFound(format!("hwnd {}", hwnd)));
        }

        // Restore top-level window first before inspecting UWP child HWNDs
        if IsIconic(frame_h).as_bool() {
            let _ = ShowWindow(frame_h, SW_RESTORE).as_bool();
            std::thread::sleep(std::time::Duration::from_millis(100));
        }

        // UWP/WinUI 3 resolution: if the window is an ApplicationFrameWindow container,
        // locate the visible child HWND (CoreWindow / packaged input host) for input attachment.
        let mut focus_h = frame_h;
        let mut cls_buf = [0u16; 64];
        let clen = GetClassNameW(frame_h, &mut cls_buf).max(0) as usize;
        let cls_name = String::from_utf16_lossy(&cls_buf[..clen]);
        if cls_name == "ApplicationFrameWindow" {
            unsafe extern "system" fn enum_child(
                child: HWND,
                lparam: LPARAM,
            ) -> windows::core::BOOL {
                if IsWindowVisible(child).as_bool() {
                    let out = &mut *(lparam.0 as *mut HWND);
                    *out = child;
                    return windows::core::BOOL(0);
                }
                windows::core::BOOL(1)
            }
            let mut real_child = HWND::default();
            let ptr = &mut real_child as *mut HWND;
            use windows::Win32::UI::WindowsAndMessaging::EnumChildWindows;
            let _ = EnumChildWindows(Some(frame_h), Some(enum_child), LPARAM(ptr as isize));
            if !real_child.0.is_null() {
                focus_h = real_child;
            }
        }

        use windows::Win32::UI::WindowsAndMessaging::{
            AllowSetForegroundWindow, GetWindowThreadProcessId,
        };

        #[link(name = "user32")]
        extern "system" {
            fn AttachThreadInput(
                idAttach: u32,
                idAttachTo: u32,
                fAttach: windows::core::BOOL,
            ) -> windows::core::BOOL;
        }
        let _ = AllowSetForegroundWindow(0xFFFFFFFF); // ASFW_ANY

        let current_tid = windows::Win32::System::Threading::GetCurrentThreadId();
        let target_tid = GetWindowThreadProcessId(focus_h, None);
        if current_tid != target_tid && target_tid != 0 {
            let _ = AttachThreadInput(current_tid, target_tid, windows::core::BOOL(1));
        }

        let _ = SetWindowPos(
            frame_h,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE,
        );
        let _ = SetWindowPos(
            frame_h,
            Some(HWND_NOTOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE,
        );

        let ok = SetForegroundWindow(frame_h);
        if !ok.as_bool() || GetForegroundWindow() != frame_h {
            // Try Airglide's zero-delta tagged mouse move trick first: satisfies Windows'
            // foreground lock without delivering an Alt press that could open app ribbon/menu tips.
            let _ = crate::mouse::send_zero_delta_move();
            std::thread::sleep(std::time::Duration::from_millis(15));
            let _ = SetForegroundWindow(frame_h);
        }
        if GetForegroundWindow() != frame_h {
            crate::keyboard::key_press("alt").ok();
            std::thread::sleep(std::time::Duration::from_millis(30));
            let _ = SetForegroundWindow(frame_h);
        }
        if focus_h != frame_h {
            let _ = SetForegroundWindow(focus_h);
        }

        if current_tid != target_tid && target_tid != 0 {
            let _ = AttachThreadInput(current_tid, target_tid, windows::core::BOOL(0));
        }

        Ok(())
    }
}

/// Returns `true` if `win` is a Windows system security, credential, or UAC modal dialog
/// (`Shell_SystemDialog`, `Credential Dialog Xaml Host`, "Windows Security", "User Account Control").
pub fn is_system_security_dialog(win: &WindowInfo) -> bool {
    let cls = win.class_name.to_lowercase();
    let title = win.title.to_lowercase();
    cls == "shell_systemdialog"
        || cls == "shell_systemdialogproxy"
        || cls.contains("credential dialog")
        || title == "windows security"
        || title == "segurança do windows"
        || title.contains("user account control")
        || title.contains("controle de conta de usuário")
}

/// Focuses `hwnd` and verifies that Windows actually transferred foreground focus to `hwnd`
/// (or a window belonging to the same process). Fails cleanly with `CuError::PermissionDenied`
/// if a system security dialog is locking focus, or `CuError::StaleTarget` if focus stayed elsewhere.
pub fn focus_window_verified(hwnd: isize) -> Result<()> {
    let target = find_window_by_hwnd(hwnd)?;
    focus_window(hwnd)?;
    for _ in 0..6 {
        if let Ok(fg) = foreground_window() {
            if fg.hwnd == hwnd || (target.pid != 0 && fg.pid == target.pid) {
                return Ok(());
            }
            if is_system_security_dialog(&fg) {
                return Err(CuError::PermissionDenied(format!(
                    "Cannot focus \"{}\" (HWND {}): blocked by foreground system security dialog \"{}\" (class '{}', PID {}). Dismiss or complete the security dialog first.",
                    target.title, hwnd, fg.title, fg.class_name, fg.pid
                )));
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let actual = foreground_window()
        .map(|w| {
            format!(
                "\"{}\" (HWND {}, class '{}')",
                w.title, w.hwnd, w.class_name
            )
        })
        .unwrap_or_else(|_| "unknown".into());
    Err(CuError::StaleTarget(format!(
        "Focus did not transfer to \"{}\" (HWND {}); foreground remained {}",
        target.title, hwnd, actual
    )))
}

pub fn focus_by_title(title_contains: &str) -> Result<WindowInfo> {
    let w = find_window(title_contains)?;
    focus_window(w.hwnd)?;
    std::thread::sleep(std::time::Duration::from_millis(150));
    Ok(w)
}

pub fn minimize_window(hwnd: isize) -> Result<()> {
    unsafe {
        let h = HWND(hwnd as *mut _);
        let _ = ShowWindow(h, SW_MINIMIZE).as_bool();
    }
    Ok(())
}

pub fn maximize_window(hwnd: isize) -> Result<()> {
    unsafe {
        let h = HWND(hwnd as *mut _);
        let _ = ShowWindow(h, SW_MAXIMIZE).as_bool();
    }
    Ok(())
}

pub fn restore_window(hwnd: isize) -> Result<()> {
    unsafe {
        let h = HWND(hwnd as *mut _);
        let _ = ShowWindow(h, SW_RESTORE).as_bool();
    }
    Ok(())
}

pub fn close_window(hwnd: isize) -> Result<()> {
    use windows::Win32::Foundation::WPARAM;
    use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
    unsafe {
        let h = HWND(hwnd as *mut _);
        let _ = PostMessageW(Some(h), 0x0010, WPARAM(0), LPARAM(0));
    }
    Ok(())
}

pub fn move_resize_window(hwnd: isize, rect: Rect) -> Result<()> {
    use windows::Win32::UI::WindowsAndMessaging::MoveWindow;
    unsafe {
        let h = HWND(hwnd as *mut _);
        let _ = MoveWindow(
            h,
            rect.x,
            rect.y,
            rect.width as i32,
            rect.height as i32,
            true,
        );
    }
    Ok(())
}

/// Snaps a window to a human workspace layout (`left`, `right`, `top`, `bottom`, `top_left`, `top_right`, `bottom_left`, `bottom_right`, `center`, `maximize`)
/// on the monitor where the window currently resides (or the primary monitor).
pub fn snap_window(hwnd: isize, position: &str) -> Result<Rect> {
    let win = find_window_by_hwnd(hwnd)?;
    let monitors = crate::screen::list_monitors()?;
    let win_cx = win.rect.x + (win.rect.width as i32 / 2);
    let win_cy = win.rect.y + (win.rect.height as i32 / 2);
    let mon = monitors
        .iter()
        .find(|m| {
            win_cx >= m.rect.x
                && win_cx < m.rect.x + (m.rect.width as i32)
                && win_cy >= m.rect.y
                && win_cy < m.rect.y + (m.rect.height as i32)
        })
        .or_else(|| monitors.iter().find(|m| m.is_primary))
        .or_else(|| monitors.first())
        .ok_or_else(|| CuError::NotFound("no monitors".into()))?;

    let mx = mon.work_area.x;
    let my = mon.work_area.y;
    let mw = mon.work_area.width;
    let mh = mon.work_area.height;
    let hw = mw / 2;
    let hh = mh / 2;

    restore_window(hwnd)?;
    let pos = position.trim().to_lowercase().replace('-', "_");
    let target = match pos.as_str() {
        "left" => Rect {
            x: mx,
            y: my,
            width: hw,
            height: mh,
        },
        "right" => Rect {
            x: mx + hw as i32,
            y: my,
            width: mw - hw,
            height: mh,
        },
        "top" => Rect {
            x: mx,
            y: my,
            width: mw,
            height: hh,
        },
        "bottom" => Rect {
            x: mx,
            y: my + hh as i32,
            width: mw,
            height: mh - hh,
        },
        "top_left" | "topleft" => Rect {
            x: mx,
            y: my,
            width: hw,
            height: hh,
        },
        "top_right" | "topright" => Rect {
            x: mx + hw as i32,
            y: my,
            width: mw - hw,
            height: hh,
        },
        "bottom_left" | "bottomleft" => Rect {
            x: mx,
            y: my + hh as i32,
            width: hw,
            height: mh - hh,
        },
        "bottom_right" | "bottomright" => Rect {
            x: mx + hw as i32,
            y: my + hh as i32,
            width: mw - hw,
            height: mh - hh,
        },
        "center" => {
            let cw = (mw * 3) / 4;
            let ch = (mh * 3) / 4;
            Rect {
                x: mx + ((mw - cw) / 2) as i32,
                y: my + ((mh - ch) / 2) as i32,
                width: cw,
                height: ch,
            }
        }
        "maximize" | "full" => {
            maximize_window(hwnd)?;
            return Ok(mon.rect);
        }
        other => {
            return Err(CuError::InvalidArg(format!(
                "Unknown snap position '{}'",
                other
            )))
        }
    };
    move_resize_window(hwnd, target)?;
    Ok(target)
}

pub fn wait_for_window(title_contains: &str, timeout_ms: u64) -> Result<WindowInfo> {
    let start = std::time::Instant::now();
    loop {
        if let Ok(w) = find_window(title_contains) {
            return Ok(w);
        }
        if start.elapsed().as_millis() as u64 >= timeout_ms {
            return Err(CuError::NotFound(format!(
                "window '{}' not found within {}ms",
                title_contains, timeout_ms
            )));
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

pub fn set_topmost(hwnd: isize, topmost: bool) -> Result<()> {
    unsafe {
        let h = HWND(hwnd as *mut _);
        let insert_after = if topmost {
            HWND_TOPMOST
        } else {
            HWND_NOTOPMOST
        };
        SetWindowPos(h, Some(insert_after), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE)
            .map_err(|e| CuError::Windows(format!("SetWindowPos topmost failed: {}", e)))?;
        Ok(())
    }
}

pub fn set_opacity(hwnd: isize, alpha: u8) -> Result<()> {
    use windows::Win32::Foundation::COLORREF;
    unsafe {
        let h = HWND(hwnd as *mut _);
        let ex_style = GetWindowLongPtrW(h, GWL_EXSTYLE);
        SetWindowLongPtrW(h, GWL_EXSTYLE, ex_style | (WS_EX_LAYERED.0 as isize));
        SetLayeredWindowAttributes(h, COLORREF(0), alpha, LWA_ALPHA)
            .map_err(|e| CuError::Windows(format!("SetLayeredWindowAttributes failed: {}", e)))?;
        Ok(())
    }
}

/// Automates the standard Windows "Save As" Common Item Dialog (`#32770`).
/// Triggers `Ctrl+S` if not already open, detects the dialog, normalizes path separators (`/` -> `\`),
/// pastes the target path non-destructively, submits with `Enter`, and confirms any overwrite modal.
pub fn save_file_dialog(path: &str, timeout_ms: u64) -> Result<()> {
    let normalized_path = path.replace('/', "\\");
    if let Some(parent) = std::path::Path::new(&normalized_path).parent() {
        if !parent.as_os_str().is_empty() {
            let _ = std::fs::create_dir_all(parent);
        }
    }

    // If no dialog is currently visible, press Ctrl+S
    let dialog_open = list_windows(true)?.into_iter().any(|w| {
        w.class_name == "#32770"
            || w.title.to_lowercase().contains("save as")
            || w.title.to_lowercase().contains("salvar como")
    });

    if !dialog_open {
        let _ = crate::keyboard::combo_str("ctrl+s");
    }

    // Wait for the dialog to appear
    let start = std::time::Instant::now();
    let mut dlg_hwnd = 0isize;
    while start.elapsed().as_millis() as u64 <= timeout_ms {
        if let Ok(windows) = list_windows(true) {
            if let Some(w) = windows.into_iter().find(|w| {
                w.class_name == "#32770"
                    || w.title.to_lowercase().contains("save as")
                    || w.title.to_lowercase().contains("salvar como")
            }) {
                dlg_hwnd = w.hwnd;
                break;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }

    if dlg_hwnd == 0 {
        return Err(CuError::NotFound(format!(
            "Save As dialog did not appear within {}ms",
            timeout_ms
        )));
    }

    // Focus dialog and enter target path using non-destructive paste
    focus_window(dlg_hwnd)?;
    std::thread::sleep(std::time::Duration::from_millis(120));

    let _ = crate::keyboard::combo_str("alt+n");
    std::thread::sleep(std::time::Duration::from_millis(40));
    let _ = crate::keyboard::combo_str("ctrl+a");
    std::thread::sleep(std::time::Duration::from_millis(30));
    crate::keyboard::paste_text(&normalized_path)?;
    std::thread::sleep(std::time::Duration::from_millis(80));
    crate::keyboard::key_press("enter")?;

    // Wait for dialog to dismiss, automatically confirming overwrite popups if they appear
    let dismiss_start = std::time::Instant::now();
    while dismiss_start.elapsed().as_millis() < 2000 {
        if let Ok(windows) = list_windows(true) {
            // Check if a secondary overwrite confirmation dialog (#32770) popped up
            if let Some(confirm_dlg) = windows
                .iter()
                .find(|w| w.class_name == "#32770" && w.hwnd != dlg_hwnd)
            {
                let _ = focus_window(confirm_dlg.hwnd);
                let _ = crate::keyboard::key_press("left");
                std::thread::sleep(std::time::Duration::from_millis(25));
                let _ = crate::keyboard::key_press("enter");
            }
            if !windows.iter().any(|w| w.hwnd == dlg_hwnd && w.is_visible) {
                break;
            }
        } else {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(30));
    }

    Ok(())
}

/// Detects whether the target or active window is blocked by a modal dialog (`#32770`)
/// or an active Windows system security / credential dialog (`Shell_SystemDialog`).
pub fn get_blocking_modal(target_hwnd: isize) -> Result<Option<WindowInfo>> {
    if let Ok(fg) = foreground_window() {
        if fg.hwnd != target_hwnd && is_system_security_dialog(&fg) {
            return Ok(Some(fg));
        }
    }
    let wins = list_windows(true)?;
    let target = if target_hwnd != 0 {
        find_window_by_hwnd(target_hwnd).ok()
    } else {
        foreground_window().ok()
    };

    let target_pid = target.map(|w| w.pid).unwrap_or(0);
    for w in wins {
        if w.hwnd != target_hwnd
            && ((w.class_name == "#32770" && (target_pid == 0 || w.pid == target_pid))
                || is_system_security_dialog(&w))
        {
            return Ok(Some(w));
        }
    }
    Ok(None)
}

/// Resolves the executable image basename (e.g. `"notepad.exe"`) for a given PID.
pub fn process_name_for_pid(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    use windows::core::PWSTR;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 520];
        let mut len = buf.len() as u32;
        let ok =
            QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len)
                .is_ok();
        let _ = CloseHandle(h);
        if !ok || len == 0 {
            return None;
        }
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        std::path::Path::new(&full)
            .file_name()
            .and_then(|s| s.to_str())
            .map(|s| s.to_string())
            .or(Some(full))
    }
}

/// Pre-input hit-test verification: confirms that a screen coordinate `point` actually hits
/// `expected_hwnd` (or an owned popup/window belonging to the same process) rather than an
/// unexpected occluding window, notification toast, or UAC dialog.
pub fn verify_point_hits_window(point: crate::types::Point, expected_hwnd: isize) -> Result<()> {
    if expected_hwnd == 0 {
        return Ok(());
    }
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetAncestor, WindowFromPoint, GA_ROOT, GA_ROOTOWNER,
    };
    unsafe {
        let exp_h = HWND(expected_hwnd as *mut _);
        if !IsWindow(Some(exp_h)).as_bool() {
            return Err(CuError::StaleTarget(format!(
                "Target window HWND {} no longer exists",
                expected_hwnd
            )));
        }
        let mut expected_pid: u32 = 0;
        GetWindowThreadProcessId(exp_h, Some(&mut expected_pid));

        let hit_raw = WindowFromPoint(POINT {
            x: point.x,
            y: point.y,
        });
        if hit_raw.0.is_null() {
            return Err(CuError::StaleTarget(format!(
                "No window found at screen point ({}, {})",
                point.x, point.y
            )));
        }
        let hit_root = GetAncestor(hit_raw, GA_ROOT);
        let hit_owner = GetAncestor(hit_raw, GA_ROOTOWNER);
        let exp_root = GetAncestor(exp_h, GA_ROOT);
        let exp_owner = GetAncestor(exp_h, GA_ROOTOWNER);

        if hit_root == exp_root || hit_owner == exp_owner || hit_raw == exp_h {
            return Ok(());
        }

        let mut hit_pid: u32 = 0;
        GetWindowThreadProcessId(hit_root, Some(&mut hit_pid));
        if expected_pid != 0 && hit_pid == expected_pid {
            return Ok(());
        }

        let occluder = build_window_info(hit_root);
        let proc_name =
            process_name_for_pid(occluder.pid).unwrap_or_else(|| format!("PID {}", occluder.pid));
        Err(CuError::StaleTarget(format!(
            "Point ({}, {}) is occluded by \"{}\" ({}, HWND {}) instead of expected HWND {}",
            point.x, point.y, occluder.title, proc_name, occluder.hwnd, expected_hwnd
        )))
    }
}

/// Lists visible top-level windows running at a higher Windows integrity level than the current process
/// (windows that Windows UIPI will block from receiving `SendInput`).
pub fn list_elevated_visible_windows() -> Vec<WindowInfo> {
    if crate::desktop::is_current_process_elevated() {
        return Vec::new();
    }
    list_windows(true)
        .unwrap_or_default()
        .into_iter()
        .filter(|w| w.pid != 0 && !crate::desktop::can_drive_process(w.pid))
        .collect()
}

#[allow(dead_code)]
fn _use_mem() {
    let _ = mem::size_of::<i32>();
}
