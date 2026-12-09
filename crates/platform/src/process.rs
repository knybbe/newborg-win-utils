//! Process-level helpers: DPI awareness, elevation checks, single instance, packaging identity.

use crate::util::{wide, Hwnd};
use newborg_core::flyout::SettingsPage;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE};
use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows::Win32::Storage::Packaging::Appx::GetCurrentPackageFullName;
use windows::Win32::System::RemoteDesktop::{
    WTSRegisterSessionNotification, WTSUnRegisterSessionNotification, NOTIFY_FOR_THIS_SESSION,
};
use windows::Win32::System::Threading::{
    CreateMutexW, CreateProcessW, GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_CREATION_FLAGS,
    PROCESS_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, STARTUPINFOW,
};
use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, GetWindowThreadProcessId, SetForegroundWindow, ShowWindow, SW_RESTORE,
};

/// Per-monitor-v2 DPI awareness. The embedded manifest normally sets it already (then this call
/// fails harmlessly); it is the fallback when the build could not embed the manifest.
pub fn ensure_per_monitor_v2() {
    // SAFETY: process-wide setting with no memory arguments.
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
}

fn token_elevated(process: HANDLE) -> Option<bool> {
    let mut token = HANDLE::default();
    // SAFETY: valid out-pointer; the token handle is closed below.
    unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) }.ok()?;
    let mut el = TOKEN_ELEVATION::default();
    let mut len = 0u32;
    // SAFETY: buffer size matches TOKEN_ELEVATION.
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut el as *mut TOKEN_ELEVATION as *mut _),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        )
    }
    .is_ok();
    // SAFETY: closing the handle we opened.
    let _ = unsafe { CloseHandle(token) };
    ok.then_some(el.TokenIsElevated != 0)
}

pub fn self_is_elevated() -> bool {
    // SAFETY: the pseudo handle of the current process needs no closing.
    token_elevated(unsafe { GetCurrentProcess() }).unwrap_or(false)
}

/// True when the window belongs to an elevated process and we are not elevated: UIPI would
/// block moving it, so we skip it (and log) instead of failing mid-placement.
pub fn window_is_elevated_above_us(h: Hwnd) -> bool {
    if self_is_elevated() {
        return false;
    }
    let mut pid = 0u32;
    // SAFETY: valid out-pointer.
    unsafe { GetWindowThreadProcessId(h.raw(), Some(&mut pid)) };
    if pid == 0 {
        return false;
    }
    // SAFETY: limited query right; the handle is closed below. Opening an elevated process with
    // PROCESS_QUERY_LIMITED_INFORMATION is allowed, its token query may be denied.
    let Ok(p) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }) else {
        // Access denied to even limited info: protected/elevated — treat as not movable.
        return true;
    };
    let r = token_elevated(p);
    // SAFETY: closing the handle we opened.
    let _ = unsafe { CloseHandle(p) };
    r.unwrap_or(true)
}

pub const MUTEX_NAME: &str = "Local\\KimNyberg.NewborgWinUtils.SingleInstance";
pub const SETTINGS_MUTEX_NAME: &str = "Local\\KimNyberg.NewborgWinUtils.SettingsInstance";
pub const FLYOUT_MUTEX_NAME: &str = "Local\\KimNyberg.NewborgWinUtils.FlyoutInstance";
pub const CONTROLLER_CLASS: &str = "NewborgWinUtils.Controller";
pub const SETTINGS_WINDOW_TITLE: &str = "Newborg Win Utils Settings";
pub const FLYOUT_WINDOW_TITLE: &str = "Newborg Win Utils Flyout";

/// Holds the single-instance mutex for the lifetime of the process.
pub struct SingleInstance {
    handle: HANDLE,
}

impl Drop for SingleInstance {
    fn drop(&mut self) {
        // SAFETY: closing our own mutex handle once.
        let _ = unsafe { CloseHandle(self.handle) };
    }
}

pub enum InstanceCheck {
    First(SingleInstance),
    /// Another instance runs; its controller window (if found) was asked to open Settings.
    AlreadyRunning {
        notified: bool,
    },
}

pub fn single_instance(open_settings_msg: u32) -> InstanceCheck {
    let name = wide(MUTEX_NAME);
    // SAFETY: NUL-terminated name; the handle is owned by SingleInstance.
    let h = unsafe { CreateMutexW(None, true, PCWSTR(name.as_ptr())) };
    // SAFETY: no preconditions; read immediately after CreateMutexW.
    let existed = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    match h {
        Ok(handle) if !existed => InstanceCheck::First(SingleInstance { handle }),
        other => {
            if let Ok(handle) = other {
                // SAFETY: closing the handle to the existing mutex we just opened.
                let _ = unsafe { CloseHandle(handle) };
            }
            let mut notified =
                crate::ipc::send_tray_command(&newborg_core::ipc::TrayCommand::OpenSettings).is_ok();
            if !notified {
                let class = wide(CONTROLLER_CLASS);
                // SAFETY: NUL-terminated class name.
                let w = unsafe { FindWindowW(PCWSTR(class.as_ptr()), PCWSTR::null()) }.ok();
                notified = w.is_some_and(|w| crate::window::post(Hwnd::from_raw(w), open_settings_msg, 0, 0));
            }
            InstanceCheck::AlreadyRunning { notified }
        }
    }
}

/// Single-instance check for `newborg-settings.exe`: if already open, restores and focuses the
/// existing settings window.
pub fn single_instance_settings() -> InstanceCheck {
    let name = wide(SETTINGS_MUTEX_NAME);
    // SAFETY: NUL-terminated name; handle is owned by SingleInstance on first launch.
    let h = unsafe { CreateMutexW(None, true, PCWSTR(name.as_ptr())) };
    // SAFETY: read immediately after CreateMutexW.
    let existed = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    match h {
        Ok(handle) if !existed => InstanceCheck::First(SingleInstance { handle }),
        other => {
            if let Ok(handle) = other {
                // SAFETY: closing duplicate mutex handle.
                let _ = unsafe { CloseHandle(handle) };
            }
            let title = wide(SETTINGS_WINDOW_TITLE);
            // SAFETY: NUL-terminated window title.
            let notified = if let Ok(w) = unsafe { FindWindowW(PCWSTR::null(), PCWSTR(title.as_ptr())) } {
                // SAFETY: restoring and bringing existing settings window to front.
                unsafe {
                    let _ = ShowWindow(w, SW_RESTORE);
                    let _ = SetForegroundWindow(w);
                }
                true
            } else {
                false
            };
            InstanceCheck::AlreadyRunning { notified }
        }
    }
}

/// Separate single-instance mutex for `newborg-settings.exe --flyout` so the flyout never
/// blocks opening the full Settings window (and vice versa).
pub fn single_instance_flyout() -> InstanceCheck {
    let name = wide(FLYOUT_MUTEX_NAME);
    // SAFETY: NUL-terminated name; handle is owned by SingleInstance on first launch.
    let h = unsafe { CreateMutexW(None, true, PCWSTR(name.as_ptr())) };
    // SAFETY: read immediately after CreateMutexW.
    let existed = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    match h {
        Ok(handle) if !existed => InstanceCheck::First(SingleInstance { handle }),
        other => {
            if let Ok(handle) = other {
                // SAFETY: closing duplicate mutex handle.
                let _ = unsafe { CloseHandle(handle) };
            }
            InstanceCheck::AlreadyRunning { notified: false }
        }
    }
}

/// The open settings window, if any (found by title).
pub fn find_settings_window() -> Option<Hwnd> {
    let title = wide(SETTINGS_WINDOW_TITLE);
    // SAFETY: NUL-terminated window title.
    let w = unsafe { FindWindowW(PCWSTR::null(), PCWSTR(title.as_ptr())) }.ok()?;
    (!w.0.is_null()).then(|| Hwnd::from_raw(w))
}

/// The open tray flyout window, if any (found by title).
pub fn find_flyout_window() -> Option<Hwnd> {
    let title = wide(FLYOUT_WINDOW_TITLE);
    // SAFETY: NUL-terminated window title.
    let w = unsafe { FindWindowW(PCWSTR::null(), PCWSTR(title.as_ptr())) }.ok()?;
    (!w.0.is_null()).then(|| Hwnd::from_raw(w))
}

/// The running tray controller window, if any.
pub fn find_controller_window() -> Option<Hwnd> {
    let class = wide(CONTROLLER_CLASS);
    // SAFETY: NUL-terminated class name.
    let w = unsafe { FindWindowW(PCWSTR(class.as_ptr()), PCWSTR::null()) }.ok()?;
    (!w.0.is_null()).then(|| Hwnd::from_raw(w))
}

/// Launches `newborg-settings.exe` from the same directory as the running tray executable.
pub fn launch_settings_exe() -> Result<(), String> {
    launch_settings_exe_page(None)
}

/// Launches `newborg-settings.exe`, optionally selecting a starting page (`--page <tag>`). Only
/// a [`SettingsPage`] can be passed, so the command line only ever carries one of its five tags.
pub fn launch_settings_exe_page(page: Option<SettingsPage>) -> Result<(), String> {
    // If settings is already open, just bring it to front without spawning a process.
    let title = wide(SETTINGS_WINDOW_TITLE);
    // SAFETY: NUL-terminated window title.
    if let Ok(w) = unsafe { FindWindowW(PCWSTR::null(), PCWSTR(title.as_ptr())) } {
        if !w.0.is_null() {
            // SAFETY: restoring and focusing existing settings window.
            unsafe {
                let _ = ShowWindow(w, SW_RESTORE);
                let _ = SetForegroundWindow(w);
            }
            return Ok(());
        }
    }
    let dir = crate::paths::exe_dir().ok_or_else(|| "cannot resolve exe directory".to_string())?;
    let exe = dir.join("newborg-settings.exe");
    if !exe.exists() {
        return Err(format!("settings executable not found at {}", exe.display()));
    }
    let args = page.map(|p| format!("--page {}", p.tag())).unwrap_or_default();
    spawn_exe_with_args(&exe, &args).map_err(|e| format!("failed to launch {}: {e}", exe.display()))
}

/// Launches `newborg-settings.exe --flyout` with optional tray icon rect and target window HWND.
pub fn launch_flyout_exe(
    icon_rect: Option<newborg_core::geometry::PixelRect>,
    target_hwnd: Option<Hwnd>,
) -> Result<(), String> {
    let dir = crate::paths::exe_dir().ok_or_else(|| "cannot resolve exe directory".to_string())?;
    let exe = dir.join("newborg-settings.exe");
    if !exe.exists() {
        return Err(format!("settings executable not found at {}", exe.display()));
    }
    let args = newborg_core::flyout::SettingsLaunchArgs::format_flyout_args(
        icon_rect,
        target_hwnd.map(|h| h.as_u64()),
    );
    spawn_exe_with_args(&exe, &args).map_err(|e| format!("failed to launch flyout {}: {e}", exe.display()))
}

/// Starts an executable directly with `CreateProcessW` (no shell). Used instead of
/// `std::process::Command`, whose Windows implementation links its batch-file path and embeds a
/// `cmd.exe` string that the WACK "Blocked executables" test flags.
fn spawn_exe_with_args(exe: &std::path::Path, args: &str) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    let app: Vec<u16> = exe.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    // Command line must be writable and starts with the quoted program path.
    let line = if args.is_empty() {
        format!("\"{}\"", exe.display())
    } else {
        format!("\"{}\" {args}", exe.display())
    };
    let mut cmdline: Vec<u16> = line.encode_utf16().chain(std::iter::once(0)).collect();
    let si = STARTUPINFOW { cb: std::mem::size_of::<STARTUPINFOW>() as u32, ..Default::default() };
    let mut pi = PROCESS_INFORMATION::default();
    // SAFETY: NUL-terminated application path and writable NUL-terminated command line that
    // outlive the call; valid STARTUPINFOW/PROCESS_INFORMATION pointers; no handle inheritance.
    unsafe {
        CreateProcessW(
            PCWSTR(app.as_ptr()),
            Some(windows::core::PWSTR(cmdline.as_mut_ptr())),
            None,
            None,
            false,
            PROCESS_CREATION_FLAGS(0),
            None,
            PCWSTR::null(),
            &si,
            &mut pi,
        )
    }
    .map_err(|e| e.to_string())?;
    // SAFETY: closing the process/thread handles CreateProcessW returned; the child keeps running.
    unsafe {
        let _ = CloseHandle(pi.hThread);
        let _ = CloseHandle(pi.hProcess);
    }
    Ok(())
}

/// Registers `hwnd` to receive `WM_WTSSESSION_CHANGE` (unlock/lock) notifications.
pub fn register_session_notification(hwnd: Hwnd) -> bool {
    // SAFETY: registering our own controller window for session notifications.
    unsafe { WTSRegisterSessionNotification(hwnd.raw(), NOTIFY_FOR_THIS_SESSION) }.is_ok()
}

pub fn unregister_session_notification(hwnd: Hwnd) {
    // SAFETY: unregistering our own controller window.
    let _ = unsafe { WTSUnRegisterSessionNotification(hwnd.raw()) };
}

/// True when running with MSIX package identity.
pub fn is_packaged() -> bool {
    let mut len = 0u32;
    // SAFETY: querying the required length with a null buffer is the documented pattern;
    // APPMODEL_ERROR_NO_PACKAGE (15700) means no identity.
    let r = unsafe { GetCurrentPackageFullName(&mut len, None) };
    r.0 != 15700
}
