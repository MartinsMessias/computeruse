use crate::error::{CuError, Result};
use std::sync::atomic::{AtomicBool, Ordering};
use windows::Win32::Foundation::{CloseHandle, HWND};
use windows::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TokenIntegrityLevel,
    TOKEN_MANDATORY_LABEL, TOKEN_QUERY,
};
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, OpenInputDesktop, SetThreadDesktop, DESKTOP_ACCESS_FLAGS, DESKTOP_CONTROL_FLAGS,
};
use windows::Win32::System::Threading::{
    OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;

static DESKTOP_ATTACHED: AtomicBool = AtomicBool::new(false);
static DPI_INITIALIZED: AtomicBool = AtomicBool::new(false);

const DESKTOP_GENERIC_ACCESS: u32 = 0x01FF;
const DESKTOP_READOBJECTS: u32 = 0x0001;

/// Unique extra-info signature stamped onto every `SendInput` mouse and keyboard event emitted
/// by `computeruse`, enabling low-level hooks and human-takeover monitors to distinguish
/// `computeruse`'s own synthetic events from real physical user input.
#[cfg(target_pointer_width = "64")]
pub const CU_OWN_INPUT_TAG: usize = 0x4355_494E_5055_5400; // "CUINPUT\0"
#[cfg(target_pointer_width = "32")]
pub const CU_OWN_INPUT_TAG: usize = 0x4355_494E; // "CUIN"

/// Returns `true` when `extra_info` matches `computeruse`'s synthetic input tag.
#[inline]
pub fn is_own_input_tag(extra_info: usize) -> bool {
    extra_info == CU_OWN_INPUT_TAG
}

/// Standard Windows Mandatory Integrity Level RIDs.
pub const INTEGRITY_UNTRUSTED: u32 = 0x0000;
pub const INTEGRITY_LOW: u32 = 0x1000;
pub const INTEGRITY_MEDIUM: u32 = 0x2000;
pub const INTEGRITY_MEDIUM_PLUS: u32 = 0x2100;
pub const INTEGRITY_HIGH: u32 = 0x3000;
pub const INTEGRITY_SYSTEM: u32 = 0x4000;

/// Human-readable label for a Windows Mandatory Integrity Level RID.
pub fn integrity_level_name(rid: u32) -> &'static str {
    if rid >= INTEGRITY_SYSTEM {
        "System"
    } else if rid >= INTEGRITY_HIGH {
        "High (Elevated)"
    } else if rid >= INTEGRITY_MEDIUM_PLUS {
        "MediumPlus"
    } else if rid >= INTEGRITY_MEDIUM {
        "Medium"
    } else if rid >= INTEGRITY_LOW {
        "Low"
    } else {
        "Untrusted"
    }
}

/// Enables Per-Monitor DPI Awareness V2 for the current process so all Win32 and UIA coordinates
/// map 1:1 to true physical pixels without Windows bitmap virtualization distortion.
pub fn enable_per_monitor_dpi_v2() {
    if !DPI_INITIALIZED.swap(true, Ordering::SeqCst) {
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        }
    }
}

/// Returns `true` if the Per-Monitor DPI v2 awareness context has been initialized by this process.
pub fn is_dpi_v2_initialized() -> bool {
    DPI_INITIALIZED.load(Ordering::SeqCst)
}

/// Non-invasively checks whether the interactive user input desktop is currently open and accessible.
/// Returns `false` when the workstation is locked, on a UAC secure desktop, or running in a
/// headless Session 0 service without desktop access.
pub fn is_input_desktop_open() -> bool {
    unsafe {
        match OpenInputDesktop(
            DESKTOP_CONTROL_FLAGS(0),
            false,
            DESKTOP_ACCESS_FLAGS(DESKTOP_READOBJECTS),
        ) {
            Ok(desk) => {
                let _ = CloseDesktop(desk);
                true
            }
            Err(_) => false,
        }
    }
}

/// Reads the Windows Mandatory Integrity Level RID of a process (`0x2000` Medium, `0x3000` High/Admin, `0x4000` System).
/// Returns `None` if the process cannot be opened or its token cannot be queried (e.g., protected/system process).
pub fn process_integrity_level(pid: u32) -> Option<u32> {
    if pid == 0 {
        return None;
    }
    unsafe {
        let proc_handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut token = windows::Win32::Foundation::HANDLE::default();
        let token_ok = OpenProcessToken(proc_handle, TOKEN_QUERY, &mut token).is_ok();
        let _ = CloseHandle(proc_handle);
        if !token_ok {
            return None;
        }

        let mut needed: u32 = 0;
        let _ = GetTokenInformation(token, TokenIntegrityLevel, None, 0, &mut needed);
        if needed == 0 {
            let _ = CloseHandle(token);
            return None;
        }

        let mut buf = vec![0u8; needed as usize];
        let info_ok = GetTokenInformation(
            token,
            TokenIntegrityLevel,
            Some(buf.as_mut_ptr() as *mut _),
            needed,
            &mut needed,
        )
        .is_ok();
        let _ = CloseHandle(token);
        if !info_ok {
            return None;
        }

        let label = &*(buf.as_ptr() as *const TOKEN_MANDATORY_LABEL);
        if label.Label.Sid.is_invalid() {
            return None;
        }
        let sub_count_ptr = GetSidSubAuthorityCount(label.Label.Sid);
        if sub_count_ptr.is_null() {
            return None;
        }
        let sub_count = *sub_count_ptr;
        if sub_count == 0 {
            return None;
        }
        let rid_ptr = GetSidSubAuthority(label.Label.Sid, (sub_count - 1) as u32);
        if rid_ptr.is_null() {
            return None;
        }
        Some(*rid_ptr)
    }
}

/// Reads the Windows Mandatory Integrity Level RID of the current `computeruse` process.
pub fn current_process_integrity_level() -> Option<u32> {
    process_integrity_level(std::process::id())
}

/// Returns `true` when the current process is running elevated (`>= High` integrity level).
pub fn is_current_process_elevated() -> bool {
    current_process_integrity_level()
        .map(|rid| rid >= INTEGRITY_HIGH)
        .unwrap_or(false)
}

/// Returns `true` if Windows UIPI (User Interface Privilege Isolation) permits the current process
/// to inject input (`SendInput`) into `target_pid`.
///
/// If the target runs at a strictly higher integrity level (e.g., an Administrator window while
/// `computeruse` is Medium integrity), `SendInput` would be silently dropped by the kernel.
pub fn can_drive_process(target_pid: u32) -> bool {
    if target_pid == 0 || target_pid == std::process::id() {
        return true;
    }
    let self_il = current_process_integrity_level().unwrap_or(INTEGRITY_MEDIUM);
    match process_integrity_level(target_pid) {
        Some(target_il) => self_il >= target_il,
        // If we cannot query token integrity with PROCESS_QUERY_LIMITED_INFORMATION at Medium IL,
        // the target is typically an elevated/protected process unless we are already High/System.
        None => self_il >= INTEGRITY_HIGH,
    }
}

/// Verifies that the interactive desktop is unlocked and that UIPI allows injecting input into `hwnd`.
/// Returns an actionable `CuError::PermissionDenied` if input would be silently blocked by Windows.
pub fn ensure_can_drive_window(hwnd: isize) -> Result<()> {
    if !is_input_desktop_open() {
        return Err(CuError::PermissionDenied(
            "Interactive input desktop is unavailable (workstation locked, UAC secure desktop active, or headless Session 0).".into(),
        ));
    }
    if hwnd == 0 {
        return Ok(());
    }
    let mut pid: u32 = 0;
    unsafe {
        GetWindowThreadProcessId(HWND(hwnd as *mut _), Some(&mut pid));
    }
    if pid != 0 && !can_drive_process(pid) {
        let self_il = current_process_integrity_level()
            .map(integrity_level_name)
            .unwrap_or("Medium");
        let target_il = process_integrity_level(pid)
            .map(integrity_level_name)
            .unwrap_or("High (Elevated)");
        let proc_label =
            crate::window::process_name_for_pid(pid).unwrap_or_else(|| format!("PID {}", pid));
        return Err(CuError::PermissionDenied(format!(
            "Windows UIPI blocks input to elevated target '{}' ({}, PID {}) from {} integrity process. Run computeruse elevated or target a non-elevated window.",
            proc_label, target_il, pid, self_il
        )));
    }
    Ok(())
}

/// Attempt to attach the calling thread to the currently active input desktop (e.g. "Default").
/// This is critical when running from service or background processes where the thread
/// is not attached to the interactive desktop by default.
pub fn attach_thread_to_input_desktop() -> Result<()> {
    enable_per_monitor_dpi_v2();
    unsafe {
        let desk = OpenInputDesktop(
            DESKTOP_CONTROL_FLAGS(0),
            false,
            DESKTOP_ACCESS_FLAGS(DESKTOP_GENERIC_ACCESS),
        )
        .map_err(|e| CuError::Windows(format!("OpenInputDesktop failed: {}", e)))?;
        let res = SetThreadDesktop(desk);
        let _ = CloseDesktop(desk);
        if let Err(e) = res {
            return Err(CuError::Windows(format!("SetThreadDesktop failed: {}", e)));
        }
        DESKTOP_ATTACHED.store(true, Ordering::SeqCst);
        Ok(())
    }
}

/// Execute a function ensuring it runs in a thread attached to the active input desktop.
/// If the current thread can attach (or is already attached), runs directly.
/// If current thread fails due to ERROR_BUSY (it already created GUI objects/windows),
/// a dedicated worker thread is spawned to execute the work on the input desktop.
pub fn with_input_desktop<F, R>(f: F) -> Result<R>
where
    F: FnOnce() -> Result<R> + Send + 'static,
    R: Send + 'static,
{
    match attach_thread_to_input_desktop() {
        Ok(_) => f(),
        Err(e) => {
            let err_str = e.to_string();
            if err_str.contains("170")
                || err_str.contains("0x800700AA")
                || err_str.contains("in use")
            {
                let handle = std::thread::spawn(move || -> Result<R> {
                    let _ = attach_thread_to_input_desktop();
                    f()
                });
                handle.join().map_err(|_| {
                    CuError::Internal("Thread panicked while executing desktop operation".into())
                })?
            } else {
                f()
            }
        }
    }
}
