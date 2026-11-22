//! Cross-process `WM_COPYDATA` IPC between `newborg-settings.exe` / second instances and the
//! tray process's message-only window (`NewborgWinUtils.Tray`).

use crate::util::{wide, Hwnd};
use newborg_core::ipc::{TrayCommand, COPYDATA_TRAY_COMMAND, MAX_MESSAGE_BYTES};
use std::ffi::c_void;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, SendMessageTimeoutW, HWND_MESSAGE, SMTO_ABORTIFHUNG, WM_COPYDATA,
};

/// Window class of the tray process's message-only IPC window (see SPEC.md).
pub const TRAY_IPC_CLASS: &str = "NewborgWinUtils.Tray";

/// Finds the tray process's message-only IPC window, if running.
pub fn find_tray_ipc_window() -> Option<Hwnd> {
    let class = wide(TRAY_IPC_CLASS);
    // SAFETY: NUL-terminated UTF-16 class name; HWND_MESSAGE searches message-only windows.
    let hwnd =
        unsafe { FindWindowExW(Some(HWND_MESSAGE), None, PCWSTR(class.as_ptr()), PCWSTR::null()) }.ok()?;
    let h = Hwnd::from_raw(hwnd);
    (!h.is_null()).then_some(h)
}

/// Sends a [`TrayCommand`] as UTF-8 JSON to the running tray process via `WM_COPYDATA`.
pub fn send_tray_command(cmd: &TrayCommand) -> Result<(), String> {
    let target = find_tray_ipc_window().ok_or_else(|| "tray process is not running".to_string())?;
    let json = cmd.to_json()?;
    let bytes = json.as_bytes();
    let cds = COPYDATASTRUCT {
        dwData: COPYDATA_TRAY_COMMAND,
        cbData: u32::try_from(bytes.len()).map_err(|_| "payload too large".to_string())?,
        lpData: bytes.as_ptr() as *mut c_void,
    };
    let mut result: usize = 0;
    // SAFETY: `cds` and `bytes` remain alive for the duration of the synchronous SendMessageTimeoutW.
    let ok = unsafe {
        SendMessageTimeoutW(
            target.raw(),
            WM_COPYDATA,
            WPARAM(0),
            LPARAM(&cds as *const COPYDATASTRUCT as isize),
            SMTO_ABORTIFHUNG,
            1_500,
            Some(&mut result),
        )
    };
    if ok.0 != 0 {
        Ok(())
    } else {
        Err("tray process did not acknowledge WM_COPYDATA".into())
    }
}

/// Extracts a [`TrayCommand`] from a `WM_COPYDATA` `lparam`, returning `None` if the tag does
/// not match or the payload is invalid/oversized.
pub fn decode_copydata(lparam: isize) -> Option<TrayCommand> {
    // SAFETY: during WM_COPYDATA, lParam points to a valid COPYDATASTRUCT owned by the caller.
    let cds = unsafe { (lparam as *const COPYDATASTRUCT).as_ref() }?;
    if cds.dwData != COPYDATA_TRAY_COMMAND {
        return None;
    }
    let len = cds.cbData as usize;
    if len == 0 || len > MAX_MESSAGE_BYTES || cds.lpData.is_null() {
        return None;
    }
    // SAFETY: `lpData` is valid for `cbData` bytes during WM_COPYDATA dispatch.
    let slice = unsafe { std::slice::from_raw_parts(cds.lpData as *const u8, len) };
    let text = std::str::from_utf8(slice).ok()?;
    TrayCommand::parse(text).ok()
}
