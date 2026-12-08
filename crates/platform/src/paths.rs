//! Standard directories (LocalState, logs, Pictures\Newborg Screenshots), Explorer launch,
//! and local wall-clock time for log entries and screenshot filenames.

use crate::util::wide;
use std::path::{Path, PathBuf};
use windows::core::PCWSTR;
use windows::Win32::Foundation::SYSTEMTIME;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::Shell::{
    FOLDERID_LocalAppData, FOLDERID_Pictures, SHGetKnownFolderPath, ShellExecuteW, KF_FLAG_DEFAULT,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

fn known_folder(id: &windows::core::GUID) -> Option<PathBuf> {
    // SAFETY: SHGetKnownFolderPath allocates a PWSTR via CoTaskMemAlloc; we free it below.
    let pwstr = unsafe { SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None) }.ok()?;
    // SAFETY: `pwstr` is a valid NUL-terminated UTF-16 string returned by SHGetKnownFolderPath.
    let s = unsafe { pwstr.to_string() }.ok();
    // SAFETY: freeing the allocator-owned buffer returned by SHGetKnownFolderPath.
    unsafe { CoTaskMemFree(Some(pwstr.0 as *const _)) };
    s.map(PathBuf::from)
}

/// Application data directory: `%LOCALAPPDATA%\NewborgWinUtils`. When MSIX-packaged, Windows
/// automatically virtualises `%LOCALAPPDATA%` into the package's `LocalCache\Local` directory,
/// shared between `newborg-win-utils.exe` and `newborg-settings.exe`.
///
/// Test hook: a non-empty `NEWBORG_STATE_DIR` replaces this directory for every process that
/// inherits the variable (tray, Settings, self-tests). Everything Newborg stores — settings,
/// layouts, display catalog, display profiles, logs, backups — lives under it.
pub fn local_state_dir() -> PathBuf {
    if let Some(dir) = state_dir_override() {
        return dir;
    }
    if let Some(base) = known_folder(&FOLDERID_LocalAppData) {
        return base.join("NewborgWinUtils");
    }
    if let Some(env) = std::env::var_os("LOCALAPPDATA") {
        return PathBuf::from(env).join("NewborgWinUtils");
    }
    std::env::temp_dir().join("NewborgWinUtils")
}

/// Environment variable that redirects [`local_state_dir`] (developer/test hook).
pub const STATE_DIR_ENV: &str = "NEWBORG_STATE_DIR";

/// The `NEWBORG_STATE_DIR` override, if set and non-empty.
pub fn state_dir_override() -> Option<PathBuf> {
    std::env::var_os(STATE_DIR_ENV).filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// Directory for the rotating local log files.
pub fn logs_dir() -> PathBuf {
    local_state_dir().join("logs")
}

/// Directory for JSON diagnostic reports (`logs/reports`: crash, panic, hang, WER).
pub fn reports_dir() -> PathBuf {
    logs_dir().join("reports")
}

/// Windows Error Reporting `ReportArchive` directory (`%LOCALAPPDATA%\Microsoft\Windows\WER\ReportArchive`).
/// When `NEWBORG_STATE_DIR` is set (tests/isolated runs), returns `<state_dir>/wer-archive` so
/// tests never read or touch the real `%LOCALAPPDATA%`.
pub fn wer_report_archive_dir() -> Option<PathBuf> {
    if let Some(dir) = state_dir_override() {
        return Some(dir.join("wer-archive"));
    }
    let base = known_folder(&FOLDERID_LocalAppData)
        .or_else(|| std::env::var_os("LOCALAPPDATA").map(PathBuf::from))?;
    Some(base.join("Microsoft").join("Windows").join("WER").join("ReportArchive"))
}

/// Directory for saved screenshots (`Pictures\Newborg Screenshots`).
pub fn screenshots_dir() -> PathBuf {
    if let Some(pics) = known_folder(&FOLDERID_Pictures) {
        return pics.join("Newborg Screenshots");
    }
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        return PathBuf::from(profile).join("Pictures").join("Newborg Screenshots");
    }
    local_state_dir().join("Screenshots")
}

/// Directory containing the current executable.
pub fn exe_dir() -> Option<PathBuf> {
    std::env::current_exe().ok()?.parent().map(Path::to_path_buf)
}

/// Creates `path` if missing and opens it in File Explorer.
pub fn open_folder(path: &Path) -> Result<(), String> {
    let _ = std::fs::create_dir_all(path);
    let verb = wide("open");
    let target = wide(&path.to_string_lossy());
    // SAFETY: NUL-terminated UTF-16 strings; ShellExecuteW returns an HINSTANCE > 32 on success.
    let h = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(target.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if (h.0 as isize) > 32 {
        Ok(())
    } else {
        Err(format!("ShellExecuteW failed ({})", h.0 as isize))
    }
}

/// Opens an `https://` URL in the default browser via `ShellExecuteW`. Refuses non-HTTPS URLs.
pub fn open_url(url: &str) -> Result<(), String> {
    if !newborg_core::update::is_https_url(url) {
        return Err("refused non-HTTPS URL".into());
    }
    let verb = wide("open");
    let target = wide(url);
    // SAFETY: NUL-terminated UTF-16 strings; URL validated as https:// above.
    let h = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(target.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if (h.0 as isize) > 32 {
        Ok(())
    } else {
        Err(format!("ShellExecuteW failed ({})", h.0 as isize))
    }
}

/// Opens Windows Display settings (`ms-settings:display`) via `ShellExecuteW`.
pub fn open_display_settings() -> Result<(), String> {
    let verb = wide("open");
    let target = wide("ms-settings:display");
    // SAFETY: NUL-terminated UTF-16 strings for the built-in Windows Settings URI.
    let h = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(target.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if (h.0 as isize) > 32 {
        Ok(())
    } else {
        Err(format!("ShellExecuteW failed ({})", h.0 as isize))
    }
}

/// Local wall-clock date/time as `(year, month, day, hour, minute, second)`.
pub fn local_time_ymd_hms() -> (u16, u16, u16, u16, u16, u16) {
    // SAFETY: GetLocalTime writes a SYSTEMTIME value with no preconditions.
    let st: SYSTEMTIME = unsafe { GetLocalTime() };
    (st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond)
}
