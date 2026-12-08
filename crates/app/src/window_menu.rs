//! Native Window menu anchored at the foreground window's title-bar area.

use crate::screenshot;
use crate::snap;
use crate::state::AppState;
use newborg_core::display::monitor_for_rect;
use newborg_core::geometry::PixelPoint;
use newborg_core::placement::{center_in, move_to_work_area};
use newborg_core::window_menu::{WindowCommand, WindowMenu};
use newborg_platform::{dialogs, menu, winpos, Hwnd};
use std::cell::RefCell;
use std::rc::Rc;

/// Resolves the active target window (live foreground, falling back to the last tracked
/// non-Newborg window — the same tracker the flyout uses) and opens the Window Menu for it.
pub fn show_for_foreground(app: &Rc<RefCell<AppState>>) {
    let target = {
        let st = app.borrow();
        if !st.settings.value.window_menu.enabled {
            return;
        }
        st.active_target_window(false)
    };
    let Some(target) = target else {
        log::info!("window menu skipped: no active target window");
        return;
    };
    show_for_target(app, target);
}

/// Displays the native Window Menu anchored near `target`'s caption bar and executes the chosen
/// command.
pub fn show_for_target(app: &Rc<RefCell<AppState>>, target: Hwnd) {
    // Build the menu under a short borrow, then release AppState BEFORE the modal popup loop so
    // timers (watchdog, snap session) keep running and nothing re-enters a held borrow.
    let prepared = {
        let mut st = app.borrow_mut();
        if !st.settings.value.window_menu.enabled {
            return;
        }
        if let Some(why) = winpos::unsnappable_reason(target) {
            log::info!("window menu skipped for {:?}: {why}", target);
            return;
        }
        let Some(vis) = winpos::visible_frame(target) else { return };
        st.refresh_monitors();
        let current_idx = monitor_for_rect(&st.monitors, &vis)
            .and_then(|m| st.monitors.iter().position(|x| x.device == m.device));
        let zones = current_idx
            .and_then(|i| st.monitors.get(i).cloned())
            .and_then(|m| st.ensure_layout_for(&m))
            .map(|l| l.zones)
            .unwrap_or_default();
        let topmost = winpos::is_topmost(target);
        let keep = st.settings.value.screenshot.preservation;
        let initial_custom =
            (st.settings.value.screenshot.custom_width, st.settings.value.screenshot.custom_height);
        let built = WindowMenu::build(topmost, keep, &st.monitors, current_idx, &zones);
        (st.controller, target, vis, current_idx, topmost, keep, initial_custom, built)
    };
    let (owner, target, vis, current_idx, topmost, keep, initial_custom, built) = prepared;
    let anchor = PixelPoint::new(vis.x + 24, vis.y + 32);

    let Some(cmd_id) = menu::show_popup(owner, anchor, &built.items) else { return };
    let Some(cmd) = built.command(cmd_id).cloned() else { return };
    match cmd {
        // Needs no app state: SetWindowPos runs without any guard alive.
        WindowCommand::ToggleTopmost => {
            let _ = winpos::set_topmost(target, !topmost);
            return;
        }
        // Modal custom-size dialog must run without holding an AppState borrow.
        WindowCommand::CustomSize => {
            if let Some((w, h)) = dialogs::custom_size_dialog(owner, initial_custom) {
                screenshot::resize_window_to_custom(&mut app.borrow_mut(), target, w, h);
            }
            return;
        }
        // Brief yield so the popup menu disappears before capturing (not under a borrow).
        WindowCommand::Capture => std::thread::sleep(std::time::Duration::from_millis(60)),
        _ => {}
    }
    // The remaining commands need `&mut AppState` (pending placement, toast, clipboard owner).
    // No modal loop runs under this guard; the only messages they can send synchronously to our
    // own windows are WM_WINDOWPOS*/WM_PRINT*, which no handler answers by borrowing AppState.
    let mut guard = app.borrow_mut();
    let st: &mut AppState = &mut guard;

    match cmd {
        WindowCommand::ToggleTopmost | WindowCommand::CustomSize => {}
        WindowCommand::MoveToMonitor { index } => {
            if let (Some(from_i), Some(to_m)) = (current_idx, st.monitors.get(index).cloned()) {
                if let Some(from_m) = st.monitors.get(from_i) {
                    let next = move_to_work_area(&vis, &from_m.work, &to_m.work);
                    snap::start_placement(st, target, next);
                }
            }
        }
        WindowCommand::SnapTo { rect } => {
            snap::start_placement(st, target, rect);
        }
        WindowCommand::ResizePreset { id } => {
            screenshot::resize_window_to_preset(st, target, &id);
        }
        WindowCommand::ResizeAspect { id } => {
            screenshot::resize_window_to_aspect(st, target, &id, keep);
        }
        WindowCommand::SetKeep { keep: next_keep } => {
            if let Err(e) = st.settings.update(|s| s.screenshot.preservation = next_keep) {
                log::warn!("failed to save aspect preservation preference: {e}");
            }
        }
        WindowCommand::Center => {
            if let Some(m) = current_idx.and_then(|i| st.monitors.get(i)) {
                let next = center_in(&vis, &m.work);
                snap::start_placement(st, target, next);
            }
        }
        WindowCommand::Capture => screenshot::capture_window(st, target),
    }
}
