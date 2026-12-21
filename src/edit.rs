use crate::error::{CuError, Result};
use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetForegroundWindow, GetGUIThreadInfo, GetWindowLongPtrW,
    GetWindowThreadProcessId, SendMessageTimeoutW, GUITHREADINFO, GWL_STYLE, SMTO_ABORTIFHUNG,
};

const WM_GETTEXT: u32 = 0x000D;
const WM_GETTEXTLENGTH: u32 = 0x000E;
const EM_GETSEL: u32 = 0x00B0;
const EM_REPLACESEL: u32 = 0x00C2;
const ES_PASSWORD: isize = 0x0020;
const ES_READONLY: isize = 0x0800;
const WS_DISABLED: isize = 0x0800_0000;

/// Metadata about the currently focused text/edit control in the foreground application.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FocusedEditInfo {
    pub hwnd: isize,
    pub pid: u32,
    pub class_name: String,
    pub control_type: String,
    pub text_length: usize,
    /// Preview of text (automatically redacted to `None` when `is_password == true`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_preview: Option<String>,
    pub selection_start: usize,
    pub selection_len: usize,
    pub is_password: bool,
    pub is_read_only: bool,
    pub is_enabled: bool,
    /// Insertion route: `"win32_edit"`, `"uia_value"`, or `"keyboard"`.
    pub route: String,
}

fn is_classic_edit_class(class_name: &str) -> bool {
    let low = class_name.to_lowercase();
    low == "edit"
        || low.starts_with("richedit")
        || low.contains(".edit.")
        || low.contains("riched20")
}

fn variant_is_true(v: &uiautomation::variants::Variant) -> bool {
    matches!(
        v.to_string().trim().to_lowercase().as_str(),
        "true" | "1" | "bool(true)"
    )
}

fn truncate_preview(s: &str, max_chars: usize) -> String {
    if s.chars().count() > max_chars {
        let prefix: String = s.chars().take(max_chars).collect();
        format!("{}...", prefix)
    } else {
        s.to_string()
    }
}

unsafe fn read_classic_edit_text(hwnd: HWND) -> Option<String> {
    let mut len_res: usize = 0;
    let ok = SendMessageTimeoutW(
        hwnd,
        WM_GETTEXTLENGTH,
        WPARAM(0),
        LPARAM(0),
        SMTO_ABORTIFHUNG,
        500,
        Some(&mut len_res),
    );
    if ok.0 == 0 {
        return None;
    }
    let cap = (len_res.min(65536)) + 2;
    let mut buf = vec![0u16; cap];
    let mut copied: usize = 0;
    let ok2 = SendMessageTimeoutW(
        hwnd,
        WM_GETTEXT,
        WPARAM(cap),
        LPARAM(buf.as_mut_ptr() as isize),
        SMTO_ABORTIFHUNG,
        500,
        Some(&mut copied),
    );
    if ok2.0 == 0 {
        return None;
    }
    let actual = copied.min(buf.len());
    Some(String::from_utf16_lossy(&buf[..actual]))
}

unsafe fn read_classic_edit_selection(hwnd: HWND, text_len: usize) -> (usize, usize) {
    if text_len < 0xFFFF {
        let mut packed: usize = 0;
        let ok = SendMessageTimeoutW(
            hwnd,
            EM_GETSEL,
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            500,
            Some(&mut packed),
        );
        if ok.0 != 0 {
            let start = packed & 0xFFFF;
            let end = (packed >> 16) & 0xFFFF;
            let lo = start.min(end);
            let hi = start.max(end);
            return (lo, hi - lo);
        }
    } else {
        let mut start: u32 = 0;
        let mut end: u32 = 0;
        let mut res: usize = 0;
        let ok = SendMessageTimeoutW(
            hwnd,
            EM_GETSEL,
            WPARAM(&mut start as *mut u32 as usize),
            LPARAM(&mut end as *mut u32 as isize),
            SMTO_ABORTIFHUNG,
            500,
            Some(&mut res),
        );
        if ok.0 != 0 {
            let lo = start.min(end) as usize;
            let hi = start.max(end) as usize;
            return (lo, hi - lo);
        }
    }
    (0, 0)
}

/// Fast non-blocking check for whether the currently focused control in the foreground window
/// is a password / credential field (`ES_PASSWORD` or UIA `IsPassword`).
pub fn is_focused_password_field() -> bool {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() {
            return false;
        }
        let mut pid: u32 = 0;
        let tid = GetWindowThreadProcessId(fg, Some(&mut pid));
        let mut gui = GUITHREADINFO {
            cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        if GetGUIThreadInfo(tid, &mut gui).is_ok() && !gui.hwndFocus.0.is_null() {
            let mut cls_buf = [0u16; 128];
            let clen = GetClassNameW(gui.hwndFocus, &mut cls_buf).max(0) as usize;
            let cls = String::from_utf16_lossy(&cls_buf[..clen]);
            if is_classic_edit_class(&cls) {
                let style = GetWindowLongPtrW(gui.hwndFocus, GWL_STYLE);
                if (style & ES_PASSWORD) != 0 {
                    return true;
                }
            }
        }
    }

    // Fallback to UIA IsPassword property on focused element
    if let Ok(auto) = uiautomation::core::UIAutomation::new() {
        if let Ok(el) = auto.get_focused_element() {
            if let Ok(prop) = el.get_property_value(uiautomation::types::UIProperty::IsPassword) {
                if variant_is_true(&prop) {
                    return true;
                }
            }
        }
    }
    false
}

/// Inspects the currently focused edit/input control via Win32 `GetGUIThreadInfo` + `SendMessageTimeoutW`
/// (with UIA fallback), returning text preview (redacted for password fields), selection range,
/// read-only/password flags, and optimal insertion route.
pub fn inspect_focused_edit() -> Result<FocusedEditInfo> {
    let _ = crate::desktop::attach_thread_to_input_desktop();
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() {
            return Err(CuError::NotFound("No foreground window".into()));
        }
        let mut pid: u32 = 0;
        let tid = GetWindowThreadProcessId(fg, Some(&mut pid));
        let mut gui = GUITHREADINFO {
            cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        if GetGUIThreadInfo(tid, &mut gui).is_ok() && !gui.hwndFocus.0.is_null() {
            let focus = gui.hwndFocus;
            let mut cls_buf = [0u16; 128];
            let clen = GetClassNameW(focus, &mut cls_buf).max(0) as usize;
            let cls = String::from_utf16_lossy(&cls_buf[..clen]);
            if is_classic_edit_class(&cls) {
                let style = GetWindowLongPtrW(focus, GWL_STYLE);
                let is_password = (style & ES_PASSWORD) != 0;
                let is_read_only = (style & ES_READONLY) != 0;
                let is_enabled = (style & WS_DISABLED) == 0;
                let text = if is_password {
                    String::new()
                } else {
                    read_classic_edit_text(focus).unwrap_or_default()
                };
                let text_length = text.chars().count();
                let (sel_start, sel_len) = read_classic_edit_selection(focus, text_length);
                return Ok(FocusedEditInfo {
                    hwnd: focus.0 as isize,
                    pid,
                    class_name: cls,
                    control_type: "Edit".into(),
                    text_length,
                    text_preview: if is_password {
                        None
                    } else {
                        Some(truncate_preview(&text, 240))
                    },
                    selection_start: sel_start,
                    selection_len: sel_len,
                    is_password,
                    is_read_only,
                    is_enabled,
                    route: if is_password || is_read_only || !is_enabled {
                        "keyboard".into()
                    } else {
                        "win32_edit".into()
                    },
                });
            }
        }
    }

    // UIA fallback for WinUI 3, Chrome/Edge, Electron, WPF, etc.
    let auto =
        uiautomation::core::UIAutomation::new().map_err(|e| CuError::Windows(e.to_string()))?;
    let el = auto
        .get_focused_element()
        .map_err(|e| CuError::NotFound(format!("No focused UIA control: {}", e)))?;
    let control_type = format!(
        "{:?}",
        el.get_control_type()
            .unwrap_or(uiautomation::controls::ControlType::Custom)
    );
    let class_name = el.get_classname().unwrap_or_default();
    let is_enabled = el.is_enabled().unwrap_or(true);
    let is_password = el
        .get_property_value(uiautomation::types::UIProperty::IsPassword)
        .ok()
        .map(|v| variant_is_true(&v))
        .unwrap_or(false);
    let is_read_only = el
        .get_property_value(uiautomation::types::UIProperty::ValueIsReadOnly)
        .ok()
        .map(|v| variant_is_true(&v))
        .unwrap_or(false);
    let pid = el.get_process_id().unwrap_or(0);
    let hwnd = el
        .get_native_window_handle()
        .ok()
        .map(|h| {
            let s = format!("{:?}", h);
            let hex = s.trim_start_matches("Handle(0x").trim_end_matches(')');
            isize::from_str_radix(hex, 16).unwrap_or(0)
        })
        .unwrap_or(0);
    let value = if is_password {
        None
    } else {
        crate::uia::get_element_value(&el)
    };
    let text_length = value.as_ref().map(|s| s.chars().count()).unwrap_or(0);
    let text_preview = value.map(|s| truncate_preview(&s, 240));
    let route = if !is_password
        && !is_read_only
        && is_enabled
        && matches!(control_type.as_str(), "Edit" | "Document" | "ComboBox")
    {
        "uia_value".into()
    } else {
        "keyboard".into()
    };

    Ok(FocusedEditInfo {
        hwnd,
        pid,
        class_name,
        control_type,
        text_length,
        text_preview,
        selection_start: 0,
        selection_len: 0,
        is_password,
        is_read_only,
        is_enabled,
        route,
    })
}

/// Inserts `text` into the currently focused control using the fastest safe route:
/// 1. Refuses to type into system security dialogs (`Windows Security` / `Shell_SystemDialog`)
///    and, when `expected_hwnd` is provided, verifies that the foreground window still matches
///    `expected_hwnd` (or its PID) so text can never leak into an unexpected window.
/// 2. For writable, non-password classic Win32 `Edit`/`RichEdit` controls, sends `EM_REPLACESEL`
///    via `SendMessageTimeoutW` (500ms) — replacing only the selection and preserving native Undo
///    without touching the user's clipboard.
/// 3. For all other controls (WinUI 3, browsers, Electron, etc.), falls back to non-destructive
///    `paste_text` (when > 48 chars) or `type_text`.
///
/// Returns the insertion route used (`"win32_edit"`, `"paste"`, or `"type"`).
pub fn insert_focused_text_in_window(text: &str, expected_hwnd: Option<isize>) -> Result<String> {
    let _ = crate::desktop::attach_thread_to_input_desktop();

    // Guard 1: Verify foreground window identity & refuse system security dialogs
    if let Ok(fg_info) = crate::window::foreground_window() {
        if crate::window::is_system_security_dialog(&fg_info) {
            return Err(CuError::PermissionDenied(format!(
                "Refusing to insert text into foreground system security dialog \"{}\" (class '{}', PID {}).",
                fg_info.title, fg_info.class_name, fg_info.pid
            )));
        }
        if let Some(exp_hwnd) = expected_hwnd.filter(|&h| h != 0) {
            let exp_pid = crate::window::find_window_by_hwnd(exp_hwnd)
                .map(|w| w.pid)
                .unwrap_or(0);
            if fg_info.hwnd != exp_hwnd && (exp_pid == 0 || fg_info.pid != exp_pid) {
                return Err(CuError::StaleTarget(format!(
                    "Expected foreground HWND {} (PID {}), but active window is \"{}\" (HWND {}, PID {}). Aborting text insertion to avoid typing into the wrong window.",
                    exp_hwnd, exp_pid, fg_info.title, fg_info.hwnd, fg_info.pid
                )));
            }
        }
        crate::desktop::ensure_can_drive_window(fg_info.hwnd)?;
    }

    unsafe {
        let fg = GetForegroundWindow();
        if !fg.0.is_null() {
            let mut pid: u32 = 0;
            let tid = GetWindowThreadProcessId(fg, Some(&mut pid));
            let mut gui = GUITHREADINFO {
                cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
                ..Default::default()
            };
            if GetGUIThreadInfo(tid, &mut gui).is_ok() && !gui.hwndFocus.0.is_null() {
                let focus = gui.hwndFocus;
                let mut cls_buf = [0u16; 128];
                let clen = GetClassNameW(focus, &mut cls_buf).max(0) as usize;
                let cls = String::from_utf16_lossy(&cls_buf[..clen]);
                if is_classic_edit_class(&cls) {
                    let style = GetWindowLongPtrW(focus, GWL_STYLE);
                    if (style & ES_READONLY) != 0 {
                        return Err(CuError::PermissionDenied(
                            "Focused edit control is read-only.".into(),
                        ));
                    }
                    if (style & WS_DISABLED) != 0 {
                        return Err(CuError::PermissionDenied(
                            "Focused edit control is disabled.".into(),
                        ));
                    }
                    if (style & ES_PASSWORD) == 0 {
                        let wide: Vec<u16> =
                            text.encode_utf16().chain(std::iter::once(0)).collect();
                        let mut res: usize = 0;
                        let ok = SendMessageTimeoutW(
                            focus,
                            EM_REPLACESEL,
                            WPARAM(1), // fCanUndo = TRUE
                            LPARAM(wide.as_ptr() as isize),
                            SMTO_ABORTIFHUNG,
                            500,
                            Some(&mut res),
                        );
                        if ok.0 != 0 && GetForegroundWindow() == fg {
                            return Ok("win32_edit".into());
                        }
                    }
                }
            }
        }
    }

    if text.chars().count() > 48 {
        crate::keyboard::paste_text(text)?;
        Ok("paste".into())
    } else {
        crate::keyboard::type_text(text)?;
        Ok("type".into())
    }
}

/// Inserts `text` into the currently focused control (refusing system security dialogs).
pub fn insert_focused_text(text: &str) -> Result<String> {
    insert_focused_text_in_window(text, None)
}
