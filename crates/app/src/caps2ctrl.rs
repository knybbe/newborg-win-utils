//! `newborg-win-utils.exe --caps2ctrl on|off [--previous 0xXXXXXXXX]`: the short-lived elevated
//! helper that edits the `Scancode Map` value. Settings launches it with "runas" once per toggle.
//!
//! It never trusts bytes from the caller: it re-reads the current value, computes the plan with
//! `newborg_core::keymap`, writes or deletes, re-reads to verify and exits with a
//! [`HelperExit`] code. No window, no tray, no COM.

use newborg_core::keymap::{disable_caps2ctrl, enable_caps2ctrl, to_hex, HelperExit, HelperRequest};
use newborg_platform::keyboard::{read_scancode_map, write_scancode_map, RegError, ScancodeMapLocation};

/// Runs the helper for already-parsed arguments and returns the process exit code.
pub fn run(request: Result<HelperRequest, String>) -> i32 {
    let code = match request {
        Ok(req) => apply(req),
        Err(e) => {
            log::error!("caps2ctrl: {e}");
            HelperExit::Other
        }
    };
    log::info!("caps2ctrl: exit {} ({code:?})", code.code());
    code.code()
}

fn reg_exit(e: &RegError) -> HelperExit {
    match e {
        RegError::AccessDenied => HelperExit::AccessDenied,
        RegError::WrongType(_) => HelperExit::Malformed,
        RegError::Other(_) => HelperExit::Other,
    }
}

fn apply(req: HelperRequest) -> HelperExit {
    let loc = ScancodeMapLocation::current();
    let path = loc.display_path();
    log::info!(
        "caps2ctrl: request {} (previous {:?}) for {path}, elevated: {}",
        if req.enable { "on" } else { "off" },
        req.previous.map(newborg_core::keymap::format_entry),
        newborg_platform::process::self_is_elevated()
    );
    let current = match read_scancode_map(&loc) {
        Ok(v) => v,
        Err(e) => {
            log::error!("caps2ctrl: reading {path} failed: {e}");
            return reg_exit(&e);
        }
    };
    log::info!("caps2ctrl: current value: {}", current.as_deref().map_or("<missing>".into(), to_hex));
    let plan = if req.enable {
        enable_caps2ctrl(current.as_deref())
    } else {
        disable_caps2ctrl(current.as_deref(), req.previous)
    };
    let plan = match plan {
        Ok(p) => p,
        Err(e) => {
            log::warn!("caps2ctrl: refusing to change an unrecognised Scancode Map ({e})");
            return HelperExit::Malformed;
        }
    };
    if !plan.changed {
        log::info!("caps2ctrl: already in the requested state; nothing written");
        return HelperExit::Ok;
    }
    if let Some(old) = plan.replaced_caps_entry {
        log::info!("caps2ctrl: replacing Caps Lock mapping {}", newborg_core::keymap::format_entry(old));
    }
    log::info!("caps2ctrl: new value: {}", plan.new_value.as_deref().map_or("<delete>".into(), to_hex));
    if let Err(e) = write_scancode_map(&loc, plan.new_value.as_deref()) {
        log::error!("caps2ctrl: writing {path} failed: {e}");
        return reg_exit(&e);
    }
    match read_scancode_map(&loc) {
        Ok(after) if after == plan.new_value => {
            log::info!("caps2ctrl: verified");
            HelperExit::Ok
        }
        Ok(after) => {
            log::error!(
                "caps2ctrl: verify failed, value is {}",
                after.as_deref().map_or("<missing>".into(), to_hex)
            );
            HelperExit::VerifyFailed
        }
        Err(e) => {
            log::error!("caps2ctrl: re-reading {path} failed: {e}");
            HelperExit::VerifyFailed
        }
    }
}
