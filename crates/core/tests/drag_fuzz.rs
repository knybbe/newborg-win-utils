//! Property tests and a long soak of the drag state machine.
//!
//! Invariants:
//! 1. tracking (`BeginTracking`/`EndTracking`) is balanced and active exactly while a session is
//!    open (Dragging / DraggingWithModifier);
//! 2. the overlay is shown exactly in DraggingWithModifier;
//! 3. a placement is only ever requested when the modifier was held at the decisive sample and
//!    a zone was selected — and for exactly that zone;
//! 4. never stuck: after any history, button-up ticks bring it back to Idle within bounded
//!    time; `Reset` returns to Idle immediately.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use newborg_core::drag::{
    DragInput, DragMachine, DragOutput, Millis, Phase, ResetReason, SnapTarget, WindowId,
};
use newborg_core::geometry::PixelRect;
use proptest::prelude::*;

#[derive(Clone, Debug)]
enum Ev {
    Start { window: u8, snappable: bool },
    End { window: u8 },
    Pointer { down: bool, modifier: bool },
    Select(Option<u8>),
    Tick { down: bool, modifier: bool },
    Done { window: u8 },
    Reset,
}

fn ev() -> impl Strategy<Value = (Ev, u16)> {
    let e = prop_oneof![
        3 => (0u8..3, any::<bool>()).prop_map(|(window, snappable)| Ev::Start { window, snappable }),
        2 => (0u8..3).prop_map(|window| Ev::End { window }),
        6 => (any::<bool>(), any::<bool>()).prop_map(|(down, modifier)| Ev::Pointer { down, modifier }),
        3 => proptest::option::of(0u8..4).prop_map(Ev::Select),
        4 => (any::<bool>(), any::<bool>()).prop_map(|(down, modifier)| Ev::Tick { down, modifier }),
        1 => (0u8..3).prop_map(|window| Ev::Done { window }),
        1 => Just(Ev::Reset),
    ];
    // Time advances 0..=700 ms per event (sometimes large jumps to hit timeouts).
    (e, prop_oneof![8 => 0u16..120, 1 => 120u16..700, 1 => Just(31_000)])
}

fn target(i: u8) -> SnapTarget {
    SnapTarget { rect: PixelRect::new(i32::from(i) * 100, 0, 100, 100) }
}

/// Feeds an event; checks invariants 1–3 with an oracle of the last samples.
struct Harness {
    m: DragMachine,
    now: Millis,
    tracking: i32,
    overlay: bool,
    last_modifier: bool,
    last_selection: Option<SnapTarget>,
    places: usize,
}

impl Harness {
    fn new() -> Self {
        Harness {
            m: DragMachine::new(),
            now: 0,
            tracking: 0,
            overlay: false,
            last_modifier: false,
            last_selection: None,
            places: 0,
        }
    }

    fn input(&self, e: &Ev) -> DragInput {
        let now = self.now;
        match *e {
            Ev::Start { window, snappable } => {
                DragInput::MoveSizeStart { window: WindowId(window.into()), now, snappable }
            }
            Ev::End { window } => DragInput::MoveSizeEnd { window: WindowId(window.into()), now },
            Ev::Pointer { down, modifier } => DragInput::Pointer { now, left_down: down, modifier },
            Ev::Select(t) => DragInput::Selection { target: t.map(target) },
            Ev::Tick { down, modifier } => DragInput::Tick { now, left_down: down, modifier },
            Ev::Done { window } => DragInput::PlacementDone { window: WindowId(window.into()) },
            Ev::Reset => DragInput::Reset { reason: ResetReason::Watchdog },
        }
    }

    fn feed(&mut self, input: DragInput) {
        let before = self.m.phase();
        let selection_before = self.m.selection();
        match input {
            DragInput::Pointer { modifier, .. } | DragInput::Tick { modifier, .. } => {
                self.last_modifier = modifier
            }
            DragInput::Selection { target } if before == Phase::DraggingWithModifier => {
                self.last_selection = target
            }
            DragInput::MoveSizeStart { .. } => self.last_selection = None,
            _ => {}
        }
        let out = self.m.handle(input);
        for o in out.iter() {
            match o {
                DragOutput::BeginTracking => self.tracking += 1,
                DragOutput::EndTracking => self.tracking -= 1,
                DragOutput::ShowOverlay => {
                    assert!(!self.overlay, "overlay shown twice");
                    self.overlay = true;
                }
                DragOutput::HideOverlay => {
                    assert!(self.overlay, "overlay hidden while not shown");
                    self.overlay = false;
                }
                DragOutput::Place { target, .. } => {
                    self.places += 1;
                    // Placement requested for the zone that was selected with the modifier held.
                    assert!(
                        before == Phase::Placing || before == Phase::DraggingWithModifier,
                        "place from {before:?}"
                    );
                    if before == Phase::DraggingWithModifier {
                        assert_eq!(Some(target), selection_before);
                        assert!(self.last_modifier, "placed without modifier");
                    }
                    assert_eq!(Some(target), self.last_selection);
                }
                DragOutput::Recovered { .. } => {}
            }
        }
        if self.m.phase() == Phase::Placing && before != Phase::Placing {
            assert!(self.last_modifier, "entered Placing without the modifier");
            assert!(self.last_selection.is_some(), "entered Placing without a zone");
        }
        assert!((0..=1).contains(&self.tracking), "unbalanced tracking {}", self.tracking);
        assert_eq!(
            self.tracking == 1,
            self.m.is_tracking(),
            "tracking flag mismatch in {:?}",
            self.m.phase()
        );
        assert_eq!(self.overlay, self.m.overlay_visible());
        assert_eq!(self.overlay, self.m.phase() == Phase::DraggingWithModifier);
    }

    /// Invariant 4: button up + time always ends in Idle.
    fn assert_recovers(mut self) {
        for dt in [1, 450, 300, 3_100] {
            self.now += dt;
            let now = self.now;
            self.feed(DragInput::Tick { now, left_down: false, modifier: false });
        }
        assert_eq!(self.m.phase(), Phase::Idle, "stuck");
        assert_eq!(self.tracking, 0);
        assert!(!self.overlay);
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 2_000, .. ProptestConfig::default() })]

    #[test]
    fn invariants_hold_for_random_histories(events in proptest::collection::vec(ev(), 0..80)) {
        let mut h = Harness::new();
        for (e, dt) in &events {
            h.now += Millis::from(*dt);
            let input = h.input(e);
            h.feed(input);
        }
        h.assert_recovers();
    }

    #[test]
    fn reset_always_returns_to_idle(events in proptest::collection::vec(ev(), 0..60)) {
        let mut h = Harness::new();
        for (e, dt) in &events {
            h.now += Millis::from(*dt);
            let input = h.input(e);
            h.feed(input);
        }
        h.feed(DragInput::Reset { reason: ResetReason::Resume });
        prop_assert_eq!(h.m.phase(), Phase::Idle);
        prop_assert_eq!(h.tracking, 0);
    }

    #[test]
    fn session_without_end_times_out_even_with_button_held(events in proptest::collection::vec(ev(), 0..40)) {
        let mut h = Harness::new();
        for (e, dt) in &events {
            h.now += Millis::from(*dt);
            let input = h.input(e);
            h.feed(input);
        }
        h.now += DragMachine::MAX_SESSION_MS + DragMachine::PLACEMENT_TIMEOUT_MS + 1;
        let now = h.now;
        h.feed(DragInput::Tick { now, left_down: true, modifier: true });
        prop_assert_ne!(h.m.phase(), Phase::Dragging);
        prop_assert_ne!(h.m.phase(), Phase::DraggingWithModifier);
    }
}

/// Deterministic long soak: 200 000 random events (xorshift), invariants after every event and
/// recovery checked every 1 000 events.
#[test]
fn long_random_soak() {
    let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut rnd = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let mut h = Harness::new();
    for i in 0..200_000u32 {
        let r = rnd();
        let b = |bit: u32| (r >> bit) & 1 == 1;
        let w = ((r >> 8) % 3) as u8;
        let e = match r % 20 {
            0..=2 => Ev::Start { window: w, snappable: !b(12) || b(13) },
            3..=4 => Ev::End { window: w },
            5..=10 => Ev::Pointer { down: !b(14) || b(15), modifier: b(16) },
            11..=13 => Ev::Select(if b(17) { Some(w) } else { None }),
            14..=17 => Ev::Tick { down: b(18), modifier: b(19) },
            18 => Ev::Done { window: w },
            _ => Ev::Reset,
        };
        h.now += (r >> 24) % 150 + if (r >> 40) % 97 == 0 { 31_000 } else { 0 };
        let input = h.input(&e);
        h.feed(input);
        if i % 1_000 == 999 {
            let probe = Harness {
                m: h.m.clone(),
                now: h.now,
                tracking: h.tracking,
                overlay: h.overlay,
                last_modifier: h.last_modifier,
                last_selection: h.last_selection,
                places: 0,
            };
            probe.assert_recovers();
        }
    }
    assert!(h.places > 0, "soak never exercised placement");
}
