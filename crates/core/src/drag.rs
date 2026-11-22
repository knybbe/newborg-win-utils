//! The snap drag session as a pure state machine.
//!
//! ```text
//!            MoveSizeStart(snappable)                modifier down
//!   Idle ───────────────────────────────► Dragging ◄──────────────► DraggingWithModifier
//!    ▲  ▲                                    │        modifier up          │
//!    │  │ MoveSizeEnd / stuck / Reset        │                             │ button up or MoveSizeEnd
//!    │  └────────────────────────────────────┘                             │ (modifier held, zone selected)
//!    │                                                                     ▼
//!    └──────────── PlacementDone / timeout / Reset ─────────────────── Placing
//! ```
//!
//! Lessons from Mac 0.1.6–0.1.11 baked in:
//! * listen-only: the machine never asks to block input; it only starts/stops *tracking*;
//! * every exit path clears the session (no flag can outlive a drag): `Reset` from any state,
//!   and the time-based stuck rules on `Tick` (button up > 400 ms, no MOVESIZEEND after 30 s,
//!   placement not finished after 3 s);
//! * pointer tracking (the low-level mouse hook) is requested exactly while a session is open
//!   (`BeginTracking`/`EndTracking` are balanced), and the overlay is shown exactly while the
//!   modifier is held during a session.
//!
//! Times are monotonic milliseconds supplied by the caller.

use crate::geometry::PixelRect;
use serde::{Deserialize, Serialize};

pub type Millis = u64;

/// Opaque window handle value (HWND as integer).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WindowId(pub u64);

/// Where a window would go: a virtual-screen physical-pixel rectangle (visible frame).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapTarget {
    pub rect: PixelRect,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Phase {
    Idle,
    Dragging,
    DraggingWithModifier,
    Placing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StuckReason {
    /// The left button has been up for longer than `BUTTON_UP_GRACE_MS` without MOVESIZEEND.
    ButtonUp,
    /// No MOVESIZEEND within `MAX_SESSION_MS`.
    Timeout,
    /// Placement did not report completion within `PLACEMENT_TIMEOUT_MS`.
    PlacementTimeout,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ResetReason {
    Watchdog,
    Resume,
    Unlock,
    DisplayChange,
    SettingsChanged,
    Shutdown,
    Escape,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum DragInput {
    /// EVENT_SYSTEM_MOVESIZESTART for a window; `snappable` = passes the window filter.
    MoveSizeStart { window: WindowId, now: Millis, snappable: bool },
    /// EVENT_SYSTEM_MOVESIZEEND.
    MoveSizeEnd { window: WindowId, now: Millis },
    /// A pointer sample (LL hook or fallback poll) with live button and modifier state.
    Pointer { now: Millis, left_down: bool, modifier: bool },
    /// The zone selection under the pointer changed (computed by the caller from layouts).
    Selection { target: Option<SnapTarget> },
    /// Periodic check (session timer and the 5 s watchdog) with live button/modifier state.
    Tick { now: Millis, left_down: bool, modifier: bool },
    /// The placement job finished (successfully or not).
    PlacementDone { window: WindowId },
    /// Unconditional reset from any state.
    Reset { reason: ResetReason },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum DragOutput {
    /// Install the listen-only pointer hook (or start the fallback poll) and the session timer.
    BeginTracking,
    /// Remove the pointer hook / stop polling and the session timer.
    EndTracking,
    ShowOverlay,
    HideOverlay,
    /// Move the window so its visible frame equals `target.rect`.
    Place {
        window: WindowId,
        target: SnapTarget,
    },
    /// A stuck session was reset (log it).
    Recovered {
        reason: StuckReason,
    },
}

/// Up to four outputs per input; no allocation on the hot path.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Outputs {
    items: [Option<DragOutput>; 4],
    len: usize,
}

impl Outputs {
    fn push(&mut self, o: DragOutput) {
        if let Some(slot) = self.items.get_mut(self.len) {
            *slot = Some(o);
            self.len += 1;
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn iter(&self) -> impl Iterator<Item = DragOutput> + '_ {
        self.items[..self.len].iter().filter_map(|o| *o)
    }

    pub fn contains(&self, o: &DragOutput) -> bool {
        self.iter().any(|x| &x == o)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Idle,
    Dragging(Session),
    DraggingWithModifier(Session, Option<SnapTarget>),
    Placing { window: WindowId, target: SnapTarget, since: Millis, awaiting_end: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Session {
    window: WindowId,
    started: Millis,
    button_up_since: Option<Millis>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DragMachine {
    state: State,
}

impl Default for DragMachine {
    fn default() -> Self {
        Self::new()
    }
}

impl DragMachine {
    /// The left button may be reported up this long before the session counts as stuck.
    pub const BUTTON_UP_GRACE_MS: Millis = 400;
    /// No real drag lasts this long without MOVESIZEEND.
    pub const MAX_SESSION_MS: Millis = 30_000;
    /// After button-up the OS normally sends MOVESIZEEND at once; place anyway after this.
    pub const END_WAIT_MS: Millis = 250;
    /// Placement (move, size, verify, up to 3 retries) must report back within this.
    pub const PLACEMENT_TIMEOUT_MS: Millis = 3_000;

    pub fn new() -> Self {
        DragMachine { state: State::Idle }
    }

    pub fn phase(&self) -> Phase {
        match self.state {
            State::Idle => Phase::Idle,
            State::Dragging(_) => Phase::Dragging,
            State::DraggingWithModifier(..) => Phase::DraggingWithModifier,
            State::Placing { .. } => Phase::Placing,
        }
    }

    /// The window of the open session (dragging or being placed).
    pub fn window(&self) -> Option<WindowId> {
        match self.state {
            State::Idle => None,
            State::Dragging(s) | State::DraggingWithModifier(s, _) => Some(s.window),
            State::Placing { window, .. } => Some(window),
        }
    }

    pub fn selection(&self) -> Option<SnapTarget> {
        match self.state {
            State::DraggingWithModifier(_, t) => t,
            _ => None,
        }
    }

    /// True while pointer tracking should be active.
    pub fn is_tracking(&self) -> bool {
        matches!(self.state, State::Dragging(_) | State::DraggingWithModifier(..))
    }

    /// True while the overlay should be visible.
    pub fn overlay_visible(&self) -> bool {
        matches!(self.state, State::DraggingWithModifier(..))
    }

    /// Feeds one input and returns the side effects to perform, in order.
    pub fn handle(&mut self, input: DragInput) -> Outputs {
        let mut out = Outputs::default();
        let next = self.step(input, &mut out);
        self.state = next;
        out
    }

    fn close_session(&self, out: &mut Outputs) {
        if self.overlay_visible() {
            out.push(DragOutput::HideOverlay);
        }
        if self.is_tracking() {
            out.push(DragOutput::EndTracking);
        }
    }

    fn step(&self, input: DragInput, out: &mut Outputs) -> State {
        match input {
            DragInput::Reset { .. } => {
                self.close_session(out);
                State::Idle
            }
            DragInput::MoveSizeStart { window, now, snappable } => {
                // A new move/size loop always supersedes whatever was open.
                self.close_session(out);
                if !snappable {
                    return State::Idle;
                }
                out.push(DragOutput::BeginTracking);
                State::Dragging(Session { window, started: now, button_up_since: None })
            }
            DragInput::MoveSizeEnd { now, .. } => match self.state {
                State::Idle => State::Idle,
                State::Dragging(_) => {
                    self.close_session(out);
                    State::Idle
                }
                State::DraggingWithModifier(s, Some(target)) => {
                    self.close_session(out);
                    out.push(DragOutput::Place { window: s.window, target });
                    State::Placing { window: s.window, target, since: now, awaiting_end: false }
                }
                State::DraggingWithModifier(_, None) => {
                    self.close_session(out);
                    State::Idle
                }
                State::Placing { window, target, since, awaiting_end: true } => {
                    out.push(DragOutput::Place { window, target });
                    State::Placing { window, target, since, awaiting_end: false }
                }
                s @ State::Placing { awaiting_end: false, .. } => s,
            },
            DragInput::Selection { target } => match self.state {
                State::DraggingWithModifier(s, _) => State::DraggingWithModifier(s, target),
                s => s,
            },
            DragInput::Pointer { now, left_down, modifier } => {
                self.sample(now, left_down, modifier, false, out)
            }
            DragInput::Tick { now, left_down, modifier } => self.sample(now, left_down, modifier, true, out),
            DragInput::PlacementDone { window } => match self.state {
                State::Placing { window: w, .. } if w == window => State::Idle,
                s => s,
            },
        }
    }

    fn sample(
        &self,
        now: Millis,
        left_down: bool,
        modifier: bool,
        is_tick: bool,
        out: &mut Outputs,
    ) -> State {
        match self.state {
            State::Idle => State::Idle,
            State::Placing { window, target, since, awaiting_end } => {
                if !is_tick {
                    return self.state;
                }
                let age = now.saturating_sub(since);
                if age > Self::PLACEMENT_TIMEOUT_MS {
                    out.push(DragOutput::Recovered { reason: StuckReason::PlacementTimeout });
                    return State::Idle;
                }
                if awaiting_end && age >= Self::END_WAIT_MS {
                    out.push(DragOutput::Place { window, target });
                    return State::Placing { window, target, since, awaiting_end: false };
                }
                self.state
            }
            State::Dragging(mut s) | State::DraggingWithModifier(mut s, _) => {
                let selection = self.selection();
                if now.saturating_sub(s.started) > Self::MAX_SESSION_MS {
                    self.close_session(out);
                    out.push(DragOutput::Recovered { reason: StuckReason::Timeout });
                    return State::Idle;
                }
                if left_down {
                    s.button_up_since = None;
                } else {
                    let up_since = *s.button_up_since.get_or_insert(now);
                    // Button released with the modifier held over a zone: commit (placement
                    // waits for MOVESIZEEND, or END_WAIT_MS at most).
                    if modifier {
                        if let Some(target) = selection {
                            self.close_session(out);
                            return State::Placing {
                                window: s.window,
                                target,
                                since: now,
                                awaiting_end: true,
                            };
                        }
                    }
                    if now.saturating_sub(up_since) > Self::BUTTON_UP_GRACE_MS {
                        self.close_session(out);
                        out.push(DragOutput::Recovered { reason: StuckReason::ButtonUp });
                        return State::Idle;
                    }
                }
                match (self.overlay_visible(), modifier && left_down) {
                    (false, true) => {
                        out.push(DragOutput::ShowOverlay);
                        State::DraggingWithModifier(s, None)
                    }
                    (true, false) if !modifier => {
                        out.push(DragOutput::HideOverlay);
                        State::Dragging(s)
                    }
                    (true, _) => State::DraggingWithModifier(s, selection),
                    (false, false) => State::Dragging(s),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: WindowId = WindowId(42);
    const T: SnapTarget = SnapTarget { rect: PixelRect::new(0, 0, 960, 1032) };

    fn start(m: &mut DragMachine, now: Millis) -> Outputs {
        m.handle(DragInput::MoveSizeStart { window: W, now, snappable: true })
    }

    #[test]
    fn plain_drag_without_modifier_never_places() {
        let mut m = DragMachine::new();
        assert!(start(&mut m, 0).contains(&DragOutput::BeginTracking));
        m.handle(DragInput::Pointer { now: 10, left_down: true, modifier: false });
        m.handle(DragInput::Selection { target: Some(T) }); // ignored without modifier
        let o = m.handle(DragInput::MoveSizeEnd { window: W, now: 20 });
        assert!(o.contains(&DragOutput::EndTracking));
        assert!(!o.iter().any(|x| matches!(x, DragOutput::Place { .. })));
        assert_eq!(m.phase(), Phase::Idle);
    }

    #[test]
    fn shift_drag_places_on_end() {
        let mut m = DragMachine::new();
        start(&mut m, 0);
        let o = m.handle(DragInput::Pointer { now: 10, left_down: true, modifier: true });
        assert!(o.contains(&DragOutput::ShowOverlay));
        m.handle(DragInput::Selection { target: Some(T) });
        let o = m.handle(DragInput::Pointer { now: 30, left_down: false, modifier: true });
        assert!(o.contains(&DragOutput::HideOverlay) && o.contains(&DragOutput::EndTracking));
        assert_eq!(m.phase(), Phase::Placing);
        let o = m.handle(DragInput::MoveSizeEnd { window: W, now: 35 });
        assert!(o.contains(&DragOutput::Place { window: W, target: T }));
        m.handle(DragInput::PlacementDone { window: W });
        assert_eq!(m.phase(), Phase::Idle);
    }

    #[test]
    fn release_shift_before_button_cancels_snap() {
        let mut m = DragMachine::new();
        start(&mut m, 0);
        m.handle(DragInput::Pointer { now: 10, left_down: true, modifier: true });
        m.handle(DragInput::Selection { target: Some(T) });
        let o = m.handle(DragInput::Tick { now: 20, left_down: true, modifier: false });
        assert!(o.contains(&DragOutput::HideOverlay));
        assert_eq!(m.selection(), None);
        let o = m.handle(DragInput::MoveSizeEnd { window: W, now: 30 });
        assert!(!o.iter().any(|x| matches!(x, DragOutput::Place { .. })));
    }

    #[test]
    fn missing_end_places_after_wait_then_times_out() {
        let mut m = DragMachine::new();
        start(&mut m, 0);
        m.handle(DragInput::Pointer { now: 10, left_down: true, modifier: true });
        m.handle(DragInput::Selection { target: Some(T) });
        m.handle(DragInput::Pointer { now: 100, left_down: false, modifier: true });
        assert!(m.handle(DragInput::Tick { now: 200, left_down: false, modifier: true }).is_empty());
        let o = m.handle(DragInput::Tick { now: 360, left_down: false, modifier: true });
        assert!(o.contains(&DragOutput::Place { window: W, target: T }));
        // MOVESIZEEND arriving late must not place twice.
        assert!(m.handle(DragInput::MoveSizeEnd { window: W, now: 400 }).is_empty());
        let o = m.handle(DragInput::Tick { now: 100 + 3_001, left_down: false, modifier: false });
        assert!(o.contains(&DragOutput::Recovered { reason: StuckReason::PlacementTimeout }));
        assert_eq!(m.phase(), Phase::Idle);
    }

    #[test]
    fn stuck_button_up_resets_after_grace() {
        let mut m = DragMachine::new();
        start(&mut m, 0);
        assert!(m.handle(DragInput::Tick { now: 100, left_down: false, modifier: false }).is_empty());
        assert!(m.handle(DragInput::Tick { now: 500, left_down: false, modifier: false }).is_empty());
        let o = m.handle(DragInput::Tick { now: 501, left_down: false, modifier: false });
        assert!(o.contains(&DragOutput::Recovered { reason: StuckReason::ButtonUp }));
        assert!(o.contains(&DragOutput::EndTracking));
        assert_eq!(m.phase(), Phase::Idle);
    }

    #[test]
    fn button_down_again_clears_grace() {
        let mut m = DragMachine::new();
        start(&mut m, 0);
        m.handle(DragInput::Tick { now: 100, left_down: false, modifier: false });
        m.handle(DragInput::Pointer { now: 300, left_down: true, modifier: false });
        assert!(m.handle(DragInput::Tick { now: 600, left_down: false, modifier: false }).is_empty());
        assert_eq!(m.phase(), Phase::Dragging);
    }

    #[test]
    fn session_timeout() {
        let mut m = DragMachine::new();
        start(&mut m, 0);
        let o = m.handle(DragInput::Tick { now: 30_001, left_down: true, modifier: true });
        assert!(o.contains(&DragOutput::Recovered { reason: StuckReason::Timeout }));
        assert_eq!(m.phase(), Phase::Idle);
    }

    #[test]
    fn unsnappable_window_is_ignored() {
        let mut m = DragMachine::new();
        let o = m.handle(DragInput::MoveSizeStart { window: W, now: 0, snappable: false });
        assert!(o.is_empty());
        assert_eq!(m.phase(), Phase::Idle);
    }

    #[test]
    fn new_start_supersedes_open_session_balanced() {
        let mut m = DragMachine::new();
        start(&mut m, 0);
        m.handle(DragInput::Pointer { now: 10, left_down: true, modifier: true });
        let o = start(&mut m, 20);
        let v: Vec<_> = o.iter().collect();
        assert_eq!(v, [DragOutput::HideOverlay, DragOutput::EndTracking, DragOutput::BeginTracking]);
    }

    #[test]
    fn reset_from_anywhere() {
        let mut m = DragMachine::new();
        start(&mut m, 0);
        m.handle(DragInput::Pointer { now: 10, left_down: true, modifier: true });
        let o = m.handle(DragInput::Reset { reason: ResetReason::Resume });
        assert!(o.contains(&DragOutput::HideOverlay) && o.contains(&DragOutput::EndTracking));
        assert_eq!(m.phase(), Phase::Idle);
        assert!(m.handle(DragInput::Reset { reason: ResetReason::Resume }).is_empty());
    }
}
