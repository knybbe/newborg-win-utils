//! Caps2Ctrl support: the `Scancode Map` registry value, the elevated helper launch and sign-out.
//! The plan (what to write) is pure and lives in `newborg_core::keymap`.
//!
//! Test hook: `NEWBORG_CAPS2CTRL_TEST_KEY=HKCU\Some\Subkey` redirects reads and writes to that
//! HKCU subkey (value name stays `Scancode Map`) and makes [`run_elevated_and_wait`] launch with
//! the plain "open" verb, so the whole settings → helper → registry path can be exercised without
//! touching HKLM or showing UAC. Any other value of the variable is ignored and logged.

use crate::util::{wide, Hwnd};
use newborg_core::keymap::{SCANCODE_MAP_KEY, SCANCODE_MAP_VALUE};
use std::path::Path;
use std::time::Duration;
use windows::core::{HRESULT, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_CANCELLED, ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_SUCCESS,
    WAIT_OBJECT_0, WAIT_TIMEOUT, WIN32_ERROR,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_BINARY,
    REG_OPTION_NON_VOLATILE, REG_SAM_FLAGS, REG_VALUE_TYPE,
};
use windows::Win32::System::Shutdown::{
    ExitWindowsEx, EWX_LOGOFF, SHTDN_REASON_FLAG_PLANNED, SHTDN_REASON_MAJOR_OTHER,
    SHTDN_REASON_MINOR_RECONFIG,
};
use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
use windows::Win32::UI::Shell::{
    ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;

/// Environment variable of the test hook (see module docs).
pub const TEST_KEY_ENV: &str = "NEWBORG_CAPS2CTRL_TEST_KEY";

const SYSTEM_SUBKEY: &str = r"SYSTEM\CurrentControlSet\Control\Keyboard Layout";

/// Where the `Scancode Map` value is read and written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScancodeMapLocation {
    /// `HKLM\SYSTEM\CurrentControlSet\Control\Keyboard Layout` (the real one).
    System,
    /// Test hook: an HKCU subkey (without the `HKCU\` prefix).
    TestHkcu(String),
}

impl ScancodeMapLocation {
    /// The real location, or the HKCU test key when `NEWBORG_CAPS2CTRL_TEST_KEY` is valid.
    pub fn current() -> ScancodeMapLocation {
        let Some(raw) = std::env::var_os(TEST_KEY_ENV) else {
            return ScancodeMapLocation::System;
        };
        let raw = raw.to_string_lossy();
        let sub = raw
            .get(..5)
            .filter(|p| p.eq_ignore_ascii_case(r"HKCU\"))
            .and_then(|_| raw.get(5..))
            .map(|s| s.trim_matches('\\'))
            .filter(|s| !s.is_empty());
        match sub {
            Some(sub) => {
                log::info!("caps2ctrl: test hook active, using HKCU\\{sub}");
                ScancodeMapLocation::TestHkcu(sub.to_string())
            }
            None => {
                log::warn!("caps2ctrl: ignoring {TEST_KEY_ENV}={raw:?} (must start with HKCU\\)");
                ScancodeMapLocation::System
            }
        }
    }

    pub fn is_test(&self) -> bool {
        matches!(self, Self::TestHkcu(_))
    }

    /// Full path including the value name, for logs and backups.
    pub fn display_path(&self) -> String {
        match self {
            Self::System => format!(r"{SCANCODE_MAP_KEY}\{SCANCODE_MAP_VALUE}"),
            Self::TestHkcu(sub) => format!(r"HKCU\{sub}\{SCANCODE_MAP_VALUE}"),
        }
    }

    fn root_and_subkey(&self) -> (HKEY, &str) {
        match self {
            Self::System => (HKEY_LOCAL_MACHINE, SYSTEM_SUBKEY),
            Self::TestHkcu(sub) => (HKEY_CURRENT_USER, sub.as_str()),
        }
    }
}

/// Registry failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RegError {
    AccessDenied,
    /// The value exists but is not REG_BINARY (raw type).
    WrongType(u32),
    Other(String),
}

impl std::fmt::Display for RegError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::AccessDenied => write!(f, "access denied"),
            Self::WrongType(t) => write!(f, "value has registry type {t}, REG_BINARY expected"),
            Self::Other(s) => write!(f, "{s}"),
        }
    }
}

fn reg_err(op: &str, code: WIN32_ERROR) -> RegError {
    if code == ERROR_ACCESS_DENIED {
        RegError::AccessDenied
    } else {
        RegError::Other(format!(
            "{op} failed: {}",
            windows::core::Error::from_hresult(HRESULT::from_win32(code.0))
        ))
    }
}

/// An open registry key, closed on drop.
struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: closing a key handle we opened exactly once.
        let _ = unsafe { RegCloseKey(self.0) };
    }
}

/// Opens the key; `Ok(None)` when it does not exist.
fn open_key(loc: &ScancodeMapLocation, access: REG_SAM_FLAGS) -> Result<Option<Key>, RegError> {
    let (root, sub) = loc.root_and_subkey();
    let sub = wide(sub);
    let mut key = HKEY::default();
    // SAFETY: predefined root key, NUL-terminated subkey, valid out-pointer.
    let rc = unsafe { RegOpenKeyExW(root, PCWSTR(sub.as_ptr()), None, access, &mut key) };
    match rc {
        ERROR_SUCCESS => Ok(Some(Key(key))),
        ERROR_FILE_NOT_FOUND => Ok(None),
        other => Err(reg_err("RegOpenKeyExW", other)),
    }
}

/// Opens the key for writing; the HKCU test key is created when missing.
fn open_key_for_write(loc: &ScancodeMapLocation) -> Result<Key, RegError> {
    let access = KEY_SET_VALUE | KEY_QUERY_VALUE;
    match loc {
        ScancodeMapLocation::System => {
            open_key(loc, access)?.ok_or_else(|| RegError::Other("Keyboard Layout key not found".into()))
        }
        ScancodeMapLocation::TestHkcu(sub) => {
            let sub = wide(sub);
            let mut key = HKEY::default();
            // SAFETY: predefined root, NUL-terminated subkey, no class/security, valid out-pointer.
            let rc = unsafe {
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    PCWSTR(sub.as_ptr()),
                    None,
                    PCWSTR::null(),
                    REG_OPTION_NON_VOLATILE,
                    access,
                    None,
                    &mut key,
                    None,
                )
            };
            if rc == ERROR_SUCCESS {
                Ok(Key(key))
            } else {
                Err(reg_err("RegCreateKeyExW", rc))
            }
        }
    }
}

/// Reads the `Scancode Map` value. `Ok(None)` when the value (or key) does not exist.
pub fn read_scancode_map(loc: &ScancodeMapLocation) -> Result<Option<Vec<u8>>, RegError> {
    let Some(key) = open_key(loc, KEY_QUERY_VALUE)? else {
        return Ok(None);
    };
    let name = wide(SCANCODE_MAP_VALUE);
    // The value can change between the size query and the read: retry a few times.
    for _ in 0..4 {
        let mut ty = REG_VALUE_TYPE::default();
        let mut len = 0u32;
        // SAFETY: open key, NUL-terminated name, valid out-pointers, no data buffer (size query).
        let rc = unsafe {
            RegQueryValueExW(key.0, PCWSTR(name.as_ptr()), None, Some(&mut ty), None, Some(&mut len))
        };
        match rc {
            ERROR_SUCCESS => {}
            ERROR_FILE_NOT_FOUND => return Ok(None),
            other => return Err(reg_err("RegQueryValueExW", other)),
        }
        if ty != REG_BINARY {
            return Err(RegError::WrongType(ty.0));
        }
        let mut buf = vec![0u8; len as usize];
        let mut got = len;
        // SAFETY: `buf` holds `got` writable bytes; valid out-pointers for type and size.
        let rc = unsafe {
            RegQueryValueExW(
                key.0,
                PCWSTR(name.as_ptr()),
                None,
                Some(&mut ty),
                Some(buf.as_mut_ptr()),
                Some(&mut got),
            )
        };
        match rc {
            ERROR_SUCCESS => {
                if ty != REG_BINARY {
                    return Err(RegError::WrongType(ty.0));
                }
                buf.truncate(got as usize);
                return Ok(Some(buf));
            }
            ERROR_MORE_DATA => continue,
            ERROR_FILE_NOT_FOUND => return Ok(None),
            other => return Err(reg_err("RegQueryValueExW", other)),
        }
    }
    Err(RegError::Other("Scancode Map kept changing while being read".into()))
}

/// Writes the value as REG_BINARY, or deletes it for `None` (already missing is fine).
pub fn write_scancode_map(loc: &ScancodeMapLocation, value: Option<&[u8]>) -> Result<(), RegError> {
    let key = open_key_for_write(loc)?;
    let name = wide(SCANCODE_MAP_VALUE);
    let rc = match value {
        // SAFETY: open key with KEY_SET_VALUE, NUL-terminated name, byte slice valid for the call.
        Some(bytes) => unsafe { RegSetValueExW(key.0, PCWSTR(name.as_ptr()), None, REG_BINARY, Some(bytes)) },
        // SAFETY: open key with KEY_SET_VALUE and NUL-terminated name.
        None => match unsafe { RegDeleteValueW(key.0, PCWSTR(name.as_ptr())) } {
            ERROR_FILE_NOT_FOUND => ERROR_SUCCESS,
            other => other,
        },
    };
    if rc == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(reg_err(if value.is_some() { "RegSetValueExW" } else { "RegDeleteValueW" }, rc))
    }
}

/// How an elevated launch ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ElevatedOutcome {
    /// The process ran and exited with this code.
    Exited(u32),
    /// The user declined the UAC prompt or it timed out (`ERROR_CANCELLED`). Nothing ran.
    Cancelled,
    /// The process started but did not exit within the timeout (left running, handle closed).
    TimedOut,
}

/// Runs `exe args` elevated (verb "runas"; verb "open" when the HKCU test hook is active) and
/// waits for it to exit. Blocks while UAC is shown, so call it off the UI thread. Never retries.
/// `owner` (may be null) parents the consent prompt. COM should be initialised on the calling
/// thread (ShellExecuteEx may use Shell extensions).
pub fn run_elevated_and_wait(
    owner: Hwnd,
    exe: &Path,
    args: &str,
    timeout: Duration,
) -> Result<ElevatedOutcome, String> {
    let verb = if ScancodeMapLocation::current().is_test() { "open" } else { "runas" };
    let verb_w = wide(verb);
    let file_w = wide(&exe.to_string_lossy());
    let args_w = wide(args);
    let dir_w = exe.parent().map(|d| wide(&d.to_string_lossy()));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        hwnd: owner.raw(),
        lpVerb: PCWSTR(verb_w.as_ptr()),
        lpFile: PCWSTR(file_w.as_ptr()),
        lpParameters: PCWSTR(args_w.as_ptr()),
        lpDirectory: dir_w.as_ref().map_or(PCWSTR::null(), |d| PCWSTR(d.as_ptr())),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    log::info!("caps2ctrl: launching helper ({verb}) {} {args}", exe.display());
    // SAFETY: `info` is fully initialised with cbSize set; all strings are NUL-terminated and
    // outlive the call; with SEE_MASK_NOCLOSEPROCESS we own `info.hProcess` afterwards.
    if let Err(e) = unsafe { ShellExecuteExW(&mut info) } {
        if e.code() == HRESULT::from_win32(ERROR_CANCELLED.0) {
            log::info!("caps2ctrl: elevation cancelled (declined or timed out)");
            return Ok(ElevatedOutcome::Cancelled);
        }
        return Err(format!("could not start {}: {e}", exe.display()));
    }
    let process = info.hProcess;
    if process.is_invalid() {
        return Err("ShellExecuteExW returned no process handle".into());
    }
    let ms = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX - 1);
    // SAFETY: `process` is a valid process handle we own.
    let wait = unsafe { WaitForSingleObject(process, ms) };
    let outcome = if wait == WAIT_OBJECT_0 {
        let mut code = 0u32;
        // SAFETY: valid process handle and out-pointer.
        match unsafe { GetExitCodeProcess(process, &mut code) } {
            Ok(()) => Ok(ElevatedOutcome::Exited(code)),
            Err(e) => Err(format!("GetExitCodeProcess failed: {e}")),
        }
    } else if wait == WAIT_TIMEOUT {
        Ok(ElevatedOutcome::TimedOut)
    } else {
        Err(format!("waiting for the helper failed ({})", wait.0))
    };
    // SAFETY: closing the process handle ShellExecuteExW gave us, exactly once.
    let _ = unsafe { CloseHandle(process) };
    outcome
}

/// Signs the current user out (`ExitWindowsEx(EWX_LOGOFF)`); apps may still ask to save work.
pub fn sign_out() -> Result<(), String> {
    log::info!("signing out at the user's request");
    // SAFETY: no pointer arguments; EWX_LOGOFF needs no privilege.
    unsafe {
        ExitWindowsEx(
            EWX_LOGOFF,
            SHTDN_REASON_MAJOR_OTHER | SHTDN_REASON_MINOR_RECONFIG | SHTDN_REASON_FLAG_PLANNED,
        )
    }
    .map_err(|e| e.to_string())
}
