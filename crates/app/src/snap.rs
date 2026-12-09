//! Snap drag pipeline: connects WinEvent + listen-only WH_MOUSE_LL (with 60 Hz fallback poll)
//! to `newborg_core::drag::DragMachine`, `ZoneSelector`, `SnapOverlays`, and verified placement.

use crate::state::{AppState, PendingPlacement};
use newborg_core::display::monitor_at;
use newborg_core::drag::{DragInput, DragOutput, ResetReason, SnapTarget, WindowId};
use newborg_core::feedback::{placement_feedback, PlacementFeedback, SNAP_CANNOT_MOVE};
use newborg_core::geometry::{scale_px, PixelPoint, PixelRect};
use newborg_core::health::{HealthAction, RecoveryDecision, RecoveryTarget, RecoveryTrigger};
use newborg_core::placement::{PlacementJob, PlacementVerdict};
use newborg_platform::util::now_ms;
use newborg_platform::{input, window, winpos, Hwnd};

pub const TIMER_SESSION: usize = 10;
pub const TIMER_FALLBACK_POLL: usize = 11;
pub const TIMER_PLACEMENT_VERIFY: usize = 12;

pub fn handle_movesize(st: &mut AppState, start: bool, hwnd: Hwnd) {
    if !st.settings.value.snap.enabled || st.editor_open || st.region_open {
        return;
    }
    let now = now_ms();
    let window_id = WindowId(hwnd.as_u64());
    let input = if start {
        let reason = winpos::unsnappable_reason(hwnd);
        if let Some(why) = reason {
            log::debug!("ignoring move/size start for {:?}: {why}", hwnd);
            if why.starts_with("elevated") {
                st.elevated_drag = Some(hwnd);
            }
        } else {
            st.elevated_drag = None;
        }
        DragInput::MoveSizeStart { window: window_id, now, snappable: reason.is_none() }
    } else {
        if st.elevated_drag == Some(hwnd) {
            st.elevated_drag = None;
            if input::modifier_down(st.modifier_key()) {
                st.show_toast(SNAP_CANNOT_MOVE, input::cursor_pos());
            }
        }
        DragInput::MoveSizeEnd { window: window_id, now }
    };
    let outputs = st.drag.handle(input);
    apply_outputs(st, outputs);

    // Sample immediately on start so holding Shift before grabbing shows the overlay right away.
    if start && st.drag.is_tracking() {
        sample_pointer(st, false);
    }
}

/// WM_NB_LL_STATUS from the input thread: the only confirmation of a (re)install. Status 1
/// confirms a pending recovery attempt; status 0 fails it and marks the hook as not installed
/// (so the silence check doesn't keep firing for a hook that doesn't exist).
pub fn handle_ll_status(st: &mut AppState, installed: bool) {
    if installed {
        st.health.ll_installed(now_ms());
        st.recovery.record_healthy(RecoveryTarget::MouseHook);
        if st.fallback_poll_active {
            window::kill_timer(st.controller, TIMER_FALLBACK_POLL);
            st.fallback_poll_active = false;
        }
        return;
    }
    st.health.ll_removed();
    if st.recovery.attempt_failed(RecoveryTarget::MouseHook, now_ms()) {
        log::warn!(
            "recovery: WH_MOUSE_LL reinstall failed ({} consecutive)",
            st.recovery.consecutive_failures(RecoveryTarget::MouseHook)
        );
    }
    if st.drag.is_tracking() && !st.fallback_poll_active {
        log::warn!("WH_MOUSE_LL unavailable; falling back to 60 Hz GetCursorPos polling for this drag");
        st.fallback_poll_active = true;
        window::set_timer(st.controller, TIMER_FALLBACK_POLL, 16);
    }
}

pub fn handle_pointer_message(st: &mut AppState) {
    let sample = input::take_pointer_sample();
    st.health.ll_event(now_ms());
    st.recovery.record_healthy(RecoveryTarget::MouseHook);
    let left_down = !sample.saw_button_up && input::left_button_down();
    process_pointer(st, sample.point, left_down);
}

pub fn handle_fallback_poll(st: &mut AppState) {
    if !st.drag.is_tracking() {
        window::kill_timer(st.controller, TIMER_FALLBACK_POLL);
        st.fallback_poll_active = false;
        return;
    }
    sample_pointer(st, false);
}

pub fn handle_session_tick(st: &mut AppState) {
    let now = now_ms();
    if st.drag.is_tracking() {
        if let Some(pt) = input::cursor_pos() {
            if let Some(HealthAction::ReinstallMouseHook) = st.health.check_mouse_hook(now, pt) {
                match st.recovery.decide(RecoveryTarget::MouseHook, RecoveryTrigger::Watchdog, now) {
                    RecoveryDecision::Allow => {
                        log::warn!("recovery: WH_MOUSE_LL went silent during drag; reinstalling");
                        // Posting the request is not success: WM_NB_LL_STATUS(1) (or a pointer
                        // event) confirms it, status 0 or no answer fails it.
                        let posted = st.input_thread.as_ref().is_some_and(|it| it.begin_pointer_tracking());
                        if !posted {
                            st.recovery.attempt_failed(RecoveryTarget::MouseHook, now);
                        }
                    }
                    RecoveryDecision::Verifying { .. } => {}
                    RecoveryDecision::RateLimited => {
                        log::warn!("recovery: WH_MOUSE_LL reinstall rate-limited");
                    }
                    RecoveryDecision::BackingOff { until_ms } => {
                        log::warn!(
                            "recovery: WH_MOUSE_LL reinstall backing off for {} ms",
                            until_ms.saturating_sub(now)
                        );
                    }
                }
            }
        }
    }
    let left_down = input::left_button_down();
    let modifier = input::modifier_down(st.modifier_key());
    let outputs = st.drag.handle(DragInput::Tick { now, left_down, modifier });
    apply_outputs(st, outputs);
    if st.drag.overlay_visible() {
        if let Some(pt) = input::cursor_pos() {
            update_selection_and_overlay(st, pt);
        }
    }
}

fn sample_pointer(st: &mut AppState, is_tick: bool) {
    let Some(pt) = input::cursor_pos() else { return };
    let left_down = input::left_button_down();
    if is_tick {
        let modifier = input::modifier_down(st.modifier_key());
        let outputs = st.drag.handle(DragInput::Tick { now: now_ms(), left_down, modifier });
        apply_outputs(st, outputs);
    } else {
        process_pointer(st, pt, left_down);
    }
}

fn process_pointer(st: &mut AppState, pt: newborg_core::geometry::PixelPoint, left_down: bool) {
    let modifier = input::modifier_down(st.modifier_key());
    let outputs = st.drag.handle(DragInput::Pointer { now: now_ms(), left_down, modifier });
    apply_outputs(st, outputs);
    if st.drag.overlay_visible() {
        update_selection_and_overlay(st, pt);
    }
}

fn update_selection_and_overlay(st: &mut AppState, pt: newborg_core::geometry::PixelPoint) {
    let Some(mon) = monitor_at(&st.monitors, pt).cloned() else { return };
    let Some(layout) = st.ensure_layout_for(&mon) else {
        st.drag.handle(DragInput::Selection { target: None });
        st.overlays.hide_all();
        return;
    };
    let band = scale_px(st.settings.value.snap.clamped_band(), mon.scale_percent).max(2);
    let hyst = scale_px(3, mon.scale_percent).max(1);
    st.selector.band = band;
    st.selector.hysteresis = hyst;
    let local_pt = mon.to_local_point(pt);
    let sel = st.selector.select(local_pt, &layout.zones);
    let target = sel.as_ref().map(|s| SnapTarget { rect: mon.to_global(&s.rect) });
    st.drag.handle(DragInput::Selection { target });

    if st.settings.value.snap.show_overlay {
        st.overlays.show_for(
            &mon,
            &layout.zones,
            sel.as_ref(),
            st.accent,
            st.settings.value.snap.show_zone_numbers,
        );
    }
}

pub fn reset(st: &mut AppState, reason: ResetReason) {
    let outputs = st.drag.handle(DragInput::Reset { reason });
    apply_outputs(st, outputs);
    st.selector.reset();
    st.pending_placement = None;
    window::kill_timer(st.controller, TIMER_PLACEMENT_VERIFY);
}

fn apply_outputs(st: &mut AppState, outputs: newborg_core::drag::Outputs) {
    for out in outputs.iter() {
        match out {
            DragOutput::BeginTracking => {
                st.selector.reset();
                if let Some(it) = st.input_thread.as_ref() {
                    let _ = it.begin_pointer_tracking();
                }
                window::set_timer(st.controller, TIMER_SESSION, 32);
            }
            DragOutput::EndTracking => {
                if let Some(it) = st.input_thread.as_ref() {
                    let _ = it.end_pointer_tracking();
                }
                st.health.ll_removed();
                // A reinstall still awaiting its status no longer matters for this drag.
                st.recovery.cancel_pending(RecoveryTarget::MouseHook);
                window::kill_timer(st.controller, TIMER_SESSION);
                if st.fallback_poll_active {
                    window::kill_timer(st.controller, TIMER_FALLBACK_POLL);
                    st.fallback_poll_active = false;
                }
            }
            DragOutput::ShowOverlay => {
                if let Some(pt) = input::cursor_pos() {
                    update_selection_and_overlay(st, pt);
                }
            }
            DragOutput::HideOverlay => {
                st.overlays.hide_all();
                st.selector.reset();
            }
            DragOutput::Place { window: wid, target } => {
                let ptr = input::cursor_pos();
                start_placement_with_feedback(
                    st,
                    Hwnd::from_u64(wid.0),
                    target.rect,
                    PlacementFeedback::SnapDrag,
                    ptr,
                );
            }
            DragOutput::Recovered { reason } => {
                log::warn!("recovery: drag session reset ({reason:?})");
            }
        }
    }
}

/// Applies placement with DWM border compensation and schedules 50 ms verification retries
/// (silent; used for Move to display, Center, Snap to zone from the Window menu).
pub fn start_placement(st: &mut AppState, hwnd: Hwnd, target: PixelRect) {
    start_placement_with_feedback(st, hwnd, target, PlacementFeedback::Silent, None);
}

/// Applies placement with DWM border compensation, verification retries, and user feedback
/// (Snap drag failure toasts near the pointer, or resize status toast + sound + optional capture).
pub fn start_placement_with_feedback(
    st: &mut AppState,
    hwnd: Hwnd,
    target: PixelRect,
    feedback: PlacementFeedback,
    pointer: Option<PixelPoint>,
) {
    if let Some(why) = winpos::unsnappable_reason(hwnd) {
        log::info!("skipping placement of {:?}: {why}", hwnd);
        match feedback {
            PlacementFeedback::Silent => {}
            PlacementFeedback::SnapDrag => {
                let anchor = pointer.or_else(input::cursor_pos);
                st.show_toast(SNAP_CANNOT_MOVE, anchor);
            }
            PlacementFeedback::Resize { .. } => {
                st.report_flyout_or_toast(SNAP_CANNOT_MOVE, true);
            }
        }
        st.drag.handle(DragInput::PlacementDone { window: WindowId(hwnd.as_u64()) });
        return;
    }
    if let Err(e) = winpos::place_visible(hwnd, &target) {
        log::warn!("place_visible failed for {:?}: {e}", hwnd);
        match feedback {
            PlacementFeedback::Silent => {}
            PlacementFeedback::SnapDrag => {
                let anchor = pointer.or_else(input::cursor_pos);
                st.show_toast(SNAP_CANNOT_MOVE, anchor);
            }
            PlacementFeedback::Resize { .. } => {
                st.report_flyout_or_toast(SNAP_CANNOT_MOVE, true);
            }
        }
        st.drag.handle(DragInput::PlacementDone { window: WindowId(hwnd.as_u64()) });
        return;
    }
    st.pending_placement = Some(PendingPlacement { hwnd, job: PlacementJob::new(target), feedback, pointer });
    window::set_timer(st.controller, TIMER_PLACEMENT_VERIFY, PlacementJob::VERIFY_DELAY_MS);
}

fn finish_placement(st: &mut AppState, pending: &PendingPlacement, actual: &PixelRect) {
    let (msg, snd) = placement_feedback(pending.feedback, &pending.job.target, actual);
    if let Some(s) = snd {
        st.play_sound(s);
    }
    if let Some(text) = msg {
        match pending.feedback {
            PlacementFeedback::SnapDrag => {
                let anchor = pending.pointer.or_else(input::cursor_pos);
                st.show_toast(&text, anchor);
            }
            PlacementFeedback::Resize { .. } => {
                st.report_flyout_or_toast(&text, true);
            }
            PlacementFeedback::Silent => {}
        }
    }
    if matches!(pending.feedback, PlacementFeedback::Resize { capture_after: true }) {
        crate::screenshot::capture_window(st, pending.hwnd);
    }
}

pub fn handle_placement_verify(st: &mut AppState) {
    window::kill_timer(st.controller, TIMER_PLACEMENT_VERIFY);
    let Some(mut pending) = st.pending_placement.take() else { return };
    let actual = match winpos::visible_frame(pending.hwnd) {
        Some(r) => r,
        None => {
            st.drag.handle(DragInput::PlacementDone { window: WindowId(pending.hwnd.as_u64()) });
            return;
        }
    };
    match pending.job.verify(&actual) {
        PlacementVerdict::Done => {
            st.drag.handle(DragInput::PlacementDone { window: WindowId(pending.hwnd.as_u64()) });
            finish_placement(st, &pending, &actual);
        }
        PlacementVerdict::Retry => {
            if let Err(e) = winpos::reapply_visible(pending.hwnd, &pending.job.target) {
                log::debug!("placement retry failed: {e}");
                st.drag.handle(DragInput::PlacementDone { window: WindowId(pending.hwnd.as_u64()) });
                finish_placement(st, &pending, &actual);
            } else {
                st.pending_placement = Some(pending);
                window::set_timer(st.controller, TIMER_PLACEMENT_VERIFY, PlacementJob::VERIFY_DELAY_MS);
            }
        }
        PlacementVerdict::Clamped => {
            log::info!("window {:?} clamped to {} (target {})", pending.hwnd, actual, pending.job.target);
            keep_clamped_window_on_work_area(st, pending.hwnd, &actual, &pending.job.target);
            st.drag.handle(DragInput::PlacementDone { window: WindowId(pending.hwnd.as_u64()) });
            finish_placement(st, &pending, &actual);
        }
    }
}

/// The app kept a larger (minimum) size than the zone: move it so it ends at the taskbar instead
/// of hanging under it or off the bottom of the screen (same rule as the Mac's Dock).
fn keep_clamped_window_on_work_area(st: &AppState, hwnd: Hwnd, actual: &PixelRect, target: &PixelRect) {
    let c = target.center();
    let Some(m) = monitor_at(&st.monitors, c) else { return };
    if let Some(p) = newborg_core::placement::keep_inside_origin(actual, target, &m.work) {
        let moved = PixelRect::new(p.x, p.y, actual.width, actual.height);
        if let Err(e) = winpos::reapply_visible(hwnd, &moved) {
            log::debug!("keep-inside move failed: {e}");
        }
    }
}
