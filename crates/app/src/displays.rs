//! Zenbook Duo display presets via `SetDisplayConfig` with 15-second Keep / Go Back confirmation,
//! numbered Identify overlays, single-screen & Top Strip path deactivation, and automatic restore.

use crate::state::AppState;
use newborg_core::duo::{
    apply, plan, plan_matches_snapshot, restored_message, saved_for_combo_message, Arrangement,
    AutoRestoreDecision, CombinationKey, DuoConnection, REVERT_FAILED_MSG,
};
use newborg_core::flyout::arrangement_tile_state;
use newborg_platform::dialogs::{self, KeepRevertChoice};
use newborg_platform::displayconfig::{DisplayConfig, Win32DisplayBackend};
use newborg_platform::paths;
use newborg_platform::util::now_ms;
use std::cell::RefCell;
use std::rc::Rc;

pub const TIMER_IDENTIFY_HIDE: usize = 30;
pub const TIMER_ACTION_TOAST_HIDE: usize = 31;

/// Returns per-arrangement enablement and an optional overall unavailable reason for the tray menu.
pub fn tray_menu_state(st: &AppState) -> (Vec<(Arrangement, bool)>, Option<String>) {
    if !st.settings.value.displays.enabled {
        return (Vec::new(), Some("Displays module is disabled in Settings.".into()));
    }
    let Ok(cfg) = DisplayConfig::query() else {
        return (Vec::new(), Some("Could not query Windows display configuration.".into()));
    };
    let endpoints = cfg.endpoints();
    let enrollment =
        st.profiles.value.enrollment.clone().or_else(|| DuoConnection::propose_enrollment(&endpoints));
    let conn = DuoConnection::resolve(&endpoints, enrollment.as_ref());
    match conn {
        DuoConnection::Both(_, _) | DuoConnection::UpperOnly(_) | DuoConnection::LowerOnly(_) => {
            let items =
                Arrangement::ALL.into_iter().map(|a| (a, arrangement_tile_state(&conn, a).enabled)).collect();
            (items, None)
        }
        DuoConnection::Ambiguous => (Vec::new(), Some("The two screens report the same identity.".into())),
        DuoConnection::NotEnrolled => (Vec::new(), Some("Set up Duo screens in Settings › Displays.".into())),
        DuoConnection::Absent => (Vec::new(), Some("Duo isn’t connected.".into())),
    }
}

/// Shows numbered layered Identify overlays on every connected screen for 8 seconds (#38).
pub fn identify_screens(st: &mut AppState) {
    st.refresh_monitors();
    let Ok(cfg) = DisplayConfig::query() else {
        log::warn!("identify_screens: DisplayConfig::query failed");
        return;
    };
    let endpoints = cfg.endpoints();
    st.identify_overlays.show_for(&endpoints, &st.monitors, st.accent, st.controller, TIMER_IDENTIFY_HIDE);
}

fn handle_revert_failure(app: &Rc<RefCell<AppState>>, err_code: i32) {
    log::error!("failed to revert display configuration ({err_code})");
    {
        let mut st = app.borrow_mut();
        if let Err(e) = st.profiles.update(|p| p.auto_restore = false) {
            log::warn!("failed to disable auto-restore after revert failure: {e}");
        }
        st.show_toast(REVERT_FAILED_MSG, None);
    }
    if let Err(e) = paths::open_display_settings() {
        log::warn!("failed to open ms-settings:display after revert failure: {e}");
    }
}

/// Combination of the currently active screens, if Windows answers.
fn current_combination() -> Option<CombinationKey> {
    DisplayConfig::query().ok().map(|c| CombinationKey::new(&c.endpoints()))
}

/// Records the result of our own display change with the auto-restore guard (the combination it
/// produced is never mistaken for screens being plugged in or out).
fn note_self_result(st: &mut AppState) {
    match current_combination() {
        Some(combo) => st.auto_restore.note_self_result(now_ms(), combo),
        None => st.auto_restore.note_self_change(now_ms()),
    }
}

fn restore_config(app: &Rc<RefCell<AppState>>, orig: &DisplayConfig) -> bool {
    let before = current_combination();
    {
        let mut st = app.borrow_mut();
        match &before {
            Some(b) => st.auto_restore.begin_self_change(now_ms(), b),
            None => st.auto_restore.note_self_change(now_ms()),
        }
    }
    match orig.restore() {
        Ok(()) => {
            let mut st = app.borrow_mut();
            note_self_result(&mut st);
            st.refresh_monitors();
            true
        }
        Err(e) => {
            handle_revert_failure(app, e);
            false
        }
    }
}

/// Applies a Duo preset temporarily (not saved to the Windows display database), then shows the
/// 15-second Keep / Go Back dialog. Saves only when the user clicks Keep Arrangement; otherwise
/// restores the exact pre-change `QueryDisplayConfig` paths and modes (including re-activating a
/// lower path deactivated by Top Strip).
pub fn apply_preset(app: &Rc<RefCell<AppState>>, arrangement: Arrangement) {
    apply_preset_inner(app, arrangement, true);
}

fn apply_preset_inner(app: &Rc<RefCell<AppState>>, arrangement: Arrangement, manual: bool) {
    // AppState is never borrowed while a message box or the Keep / Go Back dialog runs its modal
    // loop: those loops dispatch timer and hook messages back into the controller.
    let (owner, enabled, busy) = {
        let st = app.borrow();
        (st.controller, st.settings.value.displays.enabled, st.duo_dialog_open)
    };
    if !enabled || busy {
        return;
    }
    let cfg = match DisplayConfig::query() {
        Ok(c) => c,
        Err(e) => {
            if manual {
                dialogs::message_box_error(
                    owner,
                    "Display presets",
                    &format!("Could not read displays (error {e})."),
                );
            }
            return;
        }
    };
    let endpoints = cfg.endpoints();
    let combo_before = CombinationKey::new(&endpoints);
    let reference = endpoints.iter().find(|e| e.is_reference);

    let planned = {
        let mut st = app.borrow_mut();
        st.identify_overlays.hide();
        let enrollment = match st.profiles.value.enrollment.clone() {
            Some(e) => Some(e),
            None if manual => {
                let proposed = DuoConnection::propose_enrollment(&endpoints);
                if let Some(ref e) = proposed {
                    let _ = st.profiles.update(|p| p.enrollment = Some(e.clone()));
                }
                proposed
            }
            None => None,
        };
        let conn = DuoConnection::resolve(&endpoints, enrollment.as_ref());
        plan(arrangement, reference, &conn, st.profiles.value.top_strip_offset)
    };
    let display_plan = match planned {
        Ok(p) => p,
        Err(e) => {
            if manual {
                dialogs::message_box_info(owner, "Display presets", e.message());
            }
            return;
        }
    };

    // For automatic restore (#42): if Windows already restored this exact arrangement, don't
    // disturb the screens or show a modal dialog — show a brief toast with Undo instead.
    if !manual {
        let before_snap = cfg.snapshot();
        if plan_matches_snapshot(&display_plan, &before_snap) {
            let mut st = app.borrow_mut();
            st.last_revert_config = None;
            show_restore_undo_toast(&mut st, arrangement);
            log::info!("auto-restore: Windows already matched {:?}", arrangement);
            return;
        }
    }

    app.borrow_mut().auto_restore.begin_self_change(now_ms(), &combo_before);
    let mut backend = Win32DisplayBackend::new();
    if let Err(e) = apply(&display_plan, &mut backend) {
        log::warn!("Duo preset {:?} failed: {e}", arrangement);
        app.borrow_mut().auto_restore.note_self_change(now_ms());
        if manual {
            dialogs::message_box_error(owner, "Display presets", &e.to_string());
        }
        return;
    }
    note_self_result(&mut app.borrow_mut());

    // Automatic restore (#42) of an arrangement the user already confirmed for these screens:
    // like the Mac (`DisplaysModule.verify`, manual == false) there is no Keep / Go Back
    // question, just "Restored X." with Undo. It is saved to the Windows display database the
    // same way Keep saves it; Undo goes back to the exact pre-restore configuration.
    if !manual {
        if let Err(e) = DisplayConfig::persist_current() {
            log::warn!("DisplayConfig::persist_current failed ({e})");
        }
        let mut st = app.borrow_mut();
        note_self_result(&mut st);
        st.last_revert_config = backend.original;
        st.refresh_monitors();
        show_restore_undo_toast(&mut st, arrangement);
        log::info!("auto-restore: restored {:?}", arrangement);
        return;
    }

    app.borrow_mut().duo_dialog_open = true;
    // If Windows signs out / restarts with the question still open, go back right away: the
    // process may be ended before the modal loop returns, and an unconfirmed arrangement must
    // not outlive the session's answer (Mac: no answer means Go Back).
    let session_end_original = backend.original.clone();
    let choice = dialogs::show_keep_revert_dialog(arrangement.title(), move || {
        if let Some(orig) = session_end_original {
            match orig.restore() {
                Ok(()) => log::info!("session ending: reverted unconfirmed Duo arrangement {arrangement:?}"),
                Err(e) => log::warn!("session ending: revert failed ({e})"),
            }
        }
    });
    app.borrow_mut().duo_dialog_open = false;

    match choice {
        KeepRevertChoice::Keep => {
            if let Err(e) = DisplayConfig::persist_current() {
                log::warn!("DisplayConfig::persist_current failed ({e})");
            }
            let mut st = app.borrow_mut();
            note_self_result(&mut st);
            st.last_revert_config = backend.original;
            if let Err(e) = st.profiles.update(|p| {
                p.last_confirmed.insert(combo_before.0.clone(), arrangement);
            }) {
                log::warn!("failed to save display-profiles.json: {e}");
            }
            let msg = saved_for_combo_message(arrangement);
            st.show_toast(&msg, None);
            log::info!("kept Duo arrangement {:?}", arrangement);
        }
        KeepRevertChoice::SessionEnded => {
            log::info!("Keep dialog closed by session end; arrangement {:?} reverted", arrangement);
            return;
        }
        KeepRevertChoice::Revert => {
            if let Some(orig) = backend.original {
                if restore_config(app, &orig) {
                    app.borrow_mut().show_toast("Went back to the previous arrangement.", None);
                    log::info!("reverted Duo arrangement {:?}", arrangement);
                }
            }
        }
    }
    app.borrow_mut().refresh_monitors();
}

fn show_restore_undo_toast(st: &mut AppState, arrangement: Arrangement) {
    if st.monitors.is_empty() {
        st.refresh_monitors();
    }
    let Some(mon) = st.monitors.iter().find(|m| m.is_primary).or_else(|| st.monitors.first()).cloned() else {
        return;
    };
    let msg = restored_message(arrangement);
    st.action_toast.show(&msg, "Undo", &mon, st.accent, st.controller, TIMER_ACTION_TOAST_HIDE);
}

/// Called after `TIMER_TOPOLOGY_SETTLE` fires (#42). Must NOT be called with `AppState` borrowed.
pub fn handle_topology_settled(app: &Rc<RefCell<AppState>>) {
    let Ok(cfg) = DisplayConfig::query() else { return };
    let endpoints = cfg.endpoints();
    let combo = CombinationKey::new(&endpoints);

    let remembered = {
        let mut st = app.borrow_mut();
        let enabled = st.settings.value.displays.enabled && st.profiles.value.auto_restore;
        let busy = st.duo_dialog_open;
        let decision = st.auto_restore.on_settled(now_ms(), combo.clone(), enabled, busy);
        match decision {
            AutoRestoreDecision::Evaluate(key) => {
                let conn = DuoConnection::resolve(&endpoints, st.profiles.value.enrollment.as_ref());
                match conn {
                    DuoConnection::Both(_, _) | DuoConnection::UpperOnly(_) | DuoConnection::LowerOnly(_) => {
                        st.profiles.value.last_confirmed.get(&key.0).copied()
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    };

    if let Some(arrangement) = remembered {
        log::info!("auto-restore: applying remembered {:?} for combination {}", arrangement, combo);
        apply_preset_inner(app, arrangement, false);
    }
}

/// Undoes the last Duo arrangement restore (triggered by the Undo toast button or IPC).
pub fn undo_last_restore(app: &Rc<RefCell<AppState>>) {
    let orig = {
        let mut st = app.borrow_mut();
        st.action_toast.hide();
        st.last_revert_config.take()
    };
    match orig {
        Some(cfg) => {
            if restore_config(app, &cfg) {
                app.borrow_mut().show_toast("Went back to the previous arrangement.", None);
                log::info!("undid Duo arrangement restore");
            }
        }
        None => {
            // Windows itself restored the layout without us changing it; open Display settings
            // so the user can adjust it directly.
            let _ = paths::open_display_settings();
        }
    }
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
