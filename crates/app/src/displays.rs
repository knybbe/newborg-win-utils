//! Zenbook Duo display presets via `SetDisplayConfig` with a 15-second Keep/Revert confirmation
//! that automatically reverts if not confirmed.

use crate::state::AppState;
use newborg_core::duo::{apply, plan, Arrangement, CombinationKey, DuoConnection};
use newborg_platform::dialogs::{self, KeepRevertChoice};
use newborg_platform::displayconfig::{DisplayConfig, Win32DisplayBackend};
use std::cell::RefCell;
use std::rc::Rc;

/// Returns `(available, reason)` for the current display topology.
pub fn availability(st: &AppState) -> (bool, Option<String>) {
    if !st.settings.value.displays.enabled {
        return (false, Some("Displays module is disabled in Settings.".into()));
    }
    let Ok(cfg) = DisplayConfig::query() else {
        return (false, Some("Could not query Windows display configuration.".into()));
    };
    let endpoints = cfg.endpoints();
    let enrollment =
        st.profiles.value.enrollment.clone().or_else(|| DuoConnection::propose_enrollment(&endpoints));
    match DuoConnection::resolve(&endpoints, enrollment.as_ref()) {
        DuoConnection::Both(_, _) => (true, None),
        DuoConnection::Ambiguous => {
            (false, Some("Two extra displays could not be distinguished uniquely.".into()))
        }
        _ => (
            false,
            Some("Connect two extra displays alongside your primary display to use Duo presets.".into()),
        ),
    }
}

/// Applies a Duo preset temporarily (not saved to the Windows display database), then shows a
/// 15-second Keep/Revert dialog. Saves only when the user clicks Keep; otherwise restores the
/// exact pre-change configuration.
pub fn apply_preset(app: &Rc<RefCell<AppState>>, arrangement: Arrangement) {
    // AppState is never borrowed while a message box or the Keep/Revert dialog runs its modal
    // loop: those loops dispatch timer and hook messages back into the controller.
    let owner = app.borrow().controller;
    if !app.borrow().settings.value.displays.enabled {
        return;
    }
    let cfg = match DisplayConfig::query() {
        Ok(c) => c,
        Err(e) => {
            dialogs::message_box_error(
                owner,
                "Display presets",
                &format!("Could not read displays (error {e})."),
            );
            return;
        }
    };
    let endpoints = cfg.endpoints();
    let reference = endpoints.iter().find(|e| e.is_reference);

    let planned = {
        let mut st = app.borrow_mut();
        let enrollment = match st.profiles.value.enrollment.clone() {
            Some(e) => Some(e),
            None => {
                let proposed = DuoConnection::propose_enrollment(&endpoints);
                if let Some(ref e) = proposed {
                    let _ = st.profiles.update(|p| p.enrollment = Some(e.clone()));
                }
                proposed
            }
        };
        let conn = DuoConnection::resolve(&endpoints, enrollment.as_ref());
        plan(arrangement, reference, &conn, st.profiles.value.top_strip_offset)
    };
    let display_plan = match planned {
        Ok(p) => p,
        Err(e) => {
            dialogs::message_box_info(owner, "Display presets", e.message());
            return;
        }
    };

    let mut backend = Win32DisplayBackend::new();
    if let Err(e) = apply(&display_plan, &mut backend) {
        log::warn!("Duo preset {:?} failed: {e}", arrangement);
        dialogs::message_box_error(owner, "Display presets", &e.to_string());
        return;
    }

    let choice = dialogs::show_keep_revert_dialog(arrangement.title());
    match choice {
        KeepRevertChoice::Keep => {
            if let Err(e) = DisplayConfig::persist_current() {
                log::warn!("DisplayConfig::persist_current failed ({e})");
            }
            let key = CombinationKey::new(&endpoints).to_string();
            if let Err(e) = app.borrow_mut().profiles.update(|p| {
                p.last_confirmed.insert(key, arrangement);
            }) {
                log::warn!("failed to save display-profiles.json: {e}");
            }
            log::info!("kept Duo arrangement {:?}", arrangement);
        }
        KeepRevertChoice::Revert => {
            if let Some(orig) = backend.original {
                if let Err(e) = orig.restore() {
                    log::error!("failed to revert display configuration ({e})");
                } else {
                    log::info!("reverted Duo arrangement {:?}", arrangement);
                }
            }
        }
    }
    app.borrow_mut().refresh_monitors();
}

/// Swaps the enrolled upper and lower Duo screens.
pub fn swap_duo_screens(st: &mut AppState) {
    let Ok(cfg) = DisplayConfig::query() else { return };
    let endpoints = cfg.endpoints();
    let current =
        st.profiles.value.enrollment.clone().or_else(|| DuoConnection::propose_enrollment(&endpoints));
    if let Some(mut e) = current {
        std::mem::swap(&mut e.upper, &mut e.lower);
        if let Err(err) = st.profiles.update(|p| p.enrollment = Some(e)) {
            log::warn!("failed to save swapped Duo enrollment: {err}");
        }
    }
}
