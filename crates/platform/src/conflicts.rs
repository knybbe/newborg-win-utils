//! Read-only detection of other snapping tools (see `newborg_core::conflicts`).
//!
//! Cheap enough to call when a settings page opens: one process snapshot, then at most one
//! small file read. Never writes anything, never polls.

use newborg_core::conflicts::fancyzones_shift_drag;
pub use newborg_core::conflicts::FancyZonesInfo;
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::System::Threading::GetCurrentProcessId;

const FANCYZONES_EXE: &str = "PowerToys.FancyZones.exe";

fn session_of(pid: u32) -> Option<u32> {
    let mut session = 0u32;
    // SAFETY: `session` is a valid out-pointer for the duration of the call.
    unsafe { ProcessIdToSessionId(pid, &mut session) }.ok().map(|_| session)
}

/// True when a process named `exe_name` (case-insensitive) runs in our session.
fn process_running_in_my_session(exe_name: &str) -> bool {
    // SAFETY: no preconditions; returns our own process id.
    let my_session = session_of(unsafe { GetCurrentProcessId() });
    // SAFETY: process snapshot of the whole system; the handle is closed below.
    let Ok(snapshot) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
        return false;
    };
    let mut entry =
        PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
    let mut found = false;
    // SAFETY: `snapshot` is a valid process snapshot and `entry.dwSize` is initialised.
    let mut ok = unsafe { Process32FirstW(snapshot, &mut entry) }.is_ok();
    while ok {
        let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
        let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
        if name.eq_ignore_ascii_case(exe_name) {
            // Another user's FancyZones (fast user switching) does not touch our drags.
            if my_session.is_none() || session_of(entry.th32ProcessID) == my_session {
                found = true;
                break;
            }
        }
        // SAFETY: same snapshot and entry as above.
        ok = unsafe { Process32NextW(snapshot, &mut entry) }.is_ok();
    }
    // SAFETY: closing the snapshot handle we own exactly once.
    let _ = unsafe { CloseHandle(snapshot) };
    found
}

/// PowerToys FancyZones running in this session, with its Shift-drag setting; `None` when it is
/// not running. If its settings file is missing or unreadable, Shift-drag is assumed on (the
/// FancyZones default).
pub fn fancyzones() -> Option<FancyZonesInfo> {
    if !process_running_in_my_session(FANCYZONES_EXE) {
        return None;
    }
    let shift_drag = std::env::var_os("LOCALAPPDATA")
        .map(|base| {
            std::path::PathBuf::from(base)
                .join("Microsoft")
                .join("PowerToys")
                .join("FancyZones")
                .join("settings.json")
        })
        .and_then(|path| std::fs::read_to_string(path).ok())
        .map(|text| fancyzones_shift_drag(&text))
        .unwrap_or(true);
    Some(FancyZonesInfo { shift_drag })
}
