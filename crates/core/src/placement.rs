//! Window placement math: DWM invisible-border compensation and the verify/retry policy.
//!
//! On Windows 10/11 `GetWindowRect` includes invisible resize borders (typically 7 px at 100 %
//! left/right/bottom). `DWMWA_EXTENDED_FRAME_BOUNDS` is the visible frame. To make the *visible*
//! frame equal a zone we offset the requested window rectangle by the measured insets.

use crate::geometry::PixelRect;
use serde::{Deserialize, Serialize};

/// Window rect minus visible frame, per side (normally ≥ 0).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameInsets {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl FrameInsets {
    /// Largest plausible invisible border; anything else (e.g. a stale or bogus extended frame
    /// from a minimised/cloaked window) is ignored.
    pub const MAX_PLAUSIBLE: i32 = 64;

    /// Measures insets; returns zero insets when the measurement is implausible.
    pub fn measure(window_rect: &PixelRect, visible_frame: &PixelRect) -> FrameInsets {
        let i = FrameInsets {
            left: visible_frame.min_x() - window_rect.min_x(),
            top: visible_frame.min_y() - window_rect.min_y(),
            right: window_rect.max_x() - visible_frame.max_x(),
            bottom: window_rect.max_y() - visible_frame.max_y(),
        };
        let ok = [i.left, i.top, i.right, i.bottom].iter().all(|v| (0..=Self::MAX_PLAUSIBLE).contains(v));
        if ok && visible_frame.is_positive() {
            i
        } else {
            FrameInsets::default()
        }
    }

    /// The window rectangle to request so that the visible frame becomes `visible`.
    pub fn outer_for_visible(&self, visible: &PixelRect) -> PixelRect {
        PixelRect::from_edges(
            visible.min_x() - self.left,
            visible.min_y() - self.top,
            visible.max_x() + self.right,
            visible.max_y() + self.bottom,
        )
    }
}

/// Visible frame equals target within ±`tolerance` px on every edge.
pub fn frame_matches(actual: &PixelRect, target: &PixelRect, tolerance: i32) -> bool {
    (actual.min_x() - target.min_x()).abs() <= tolerance
        && (actual.min_y() - target.min_y()).abs() <= tolerance
        && (actual.max_x() - target.max_x()).abs() <= tolerance
        && (actual.max_y() - target.max_y()).abs() <= tolerance
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PlacementVerdict {
    Done,
    /// Re-measure insets and apply again.
    Retry,
    /// Gave up: the app limits its size (or refuses to move). Report the size it kept.
    Clamped,
}

/// Verify/retry policy: verify ~50 ms after applying; retry up to `MAX_RETRIES` times (apps
/// that clamp/restore size, cross-monitor DPI changes after the move).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlacementJob {
    pub target: PixelRect,
    pub attempts: u32,
}

impl PlacementJob {
    pub const MAX_RETRIES: u32 = 3;
    pub const VERIFY_DELAY_MS: u32 = 50;
    pub const TOLERANCE: i32 = 1;

    pub fn new(target: PixelRect) -> Self {
        PlacementJob { target, attempts: 1 }
    }

    pub fn verify(&mut self, actual_visible: &PixelRect) -> PlacementVerdict {
        if frame_matches(actual_visible, &self.target, Self::TOLERANCE) {
            PlacementVerdict::Done
        } else if self.attempts <= Self::MAX_RETRIES {
            self.attempts += 1;
            PlacementVerdict::Retry
        } else {
            PlacementVerdict::Clamped
        }
    }
}

/// Where to move a window whose app kept a larger size than `target` (minimum size) so it stays
/// on the work area instead of hanging under the taskbar / off the bottom of the screen: the
/// target's top-left, pulled up/left just enough to keep the whole frame inside `work` (never
/// above/left of it). `None` when it is already there (±1 px) or `work` is empty.
pub fn keep_inside_origin(
    actual: &PixelRect,
    target: &PixelRect,
    work: &PixelRect,
) -> Option<crate::PixelPoint> {
    if !work.is_positive() {
        return None;
    }
    let x = target.min_x().min(work.max_x() - actual.width).max(work.min_x());
    let y = target.min_y().min(work.max_y() - actual.height).max(work.min_y());
    if (x - actual.min_x()).abs() <= PlacementJob::TOLERANCE
        && (y - actual.min_y()).abs() <= PlacementJob::TOLERANCE
    {
        return None;
    }
    Some(crate::PixelPoint::new(x, y))
}

/// Keeps a window rectangle's relative position when moving it to another monitor's work
/// area, scaling its size by the work-area ratio, then clamps it inside the target.
pub fn move_to_work_area(frame: &PixelRect, from: &PixelRect, to: &PixelRect) -> PixelRect {
    let sx = f64::from(to.width) / f64::from(from.width.max(1));
    let sy = f64::from(to.height) / f64::from(from.height.max(1));
    let x = to.x + (f64::from(frame.x - from.x) * sx).round() as i32;
    let y = to.y + (f64::from(frame.y - from.y) * sy).round() as i32;
    let w = ((f64::from(frame.width) * sx).round() as i32).max(1);
    let h = ((f64::from(frame.height) * sy).round() as i32).max(1);
    PixelRect::new(x, y, w, h).clamped_into(to)
}

/// Centres a frame in a work area (shrinking it to fit).
pub fn center_in(frame: &PixelRect, work: &PixelRect) -> PixelRect {
    let w = frame.width.min(work.width);
    let h = frame.height.min(work.height);
    PixelRect::new(work.x + (work.width - w) / 2, work.y + (work.height - h) / 2, w, h)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn win11_borders() {
        let window = PixelRect::new(93, 100, 814, 607);
        let visible = PixelRect::new(100, 100, 800, 600);
        let i = FrameInsets::measure(&window, &visible);
        assert_eq!(i, FrameInsets { left: 7, top: 0, right: 7, bottom: 7 });
        let target = PixelRect::new(0, 0, 960, 1032);
        assert_eq!(i.outer_for_visible(&target), PixelRect::new(-7, 0, 974, 1039));
    }

    #[test]
    fn bogus_insets_ignored() {
        let i =
            FrameInsets::measure(&PixelRect::new(0, 0, 100, 100), &PixelRect::new(-32000, -32000, 10, 10));
        assert_eq!(i, FrameInsets::default());
    }

    #[test]
    fn retry_policy() {
        let mut j = PlacementJob::new(PixelRect::new(0, 0, 100, 100));
        assert_eq!(j.verify(&PixelRect::new(1, 0, 100, 100)), PlacementVerdict::Done);
        let bad = PixelRect::new(0, 0, 80, 100);
        assert_eq!(j.verify(&bad), PlacementVerdict::Retry);
        assert_eq!(j.verify(&bad), PlacementVerdict::Retry);
        assert_eq!(j.verify(&bad), PlacementVerdict::Retry);
        assert_eq!(j.verify(&bad), PlacementVerdict::Clamped);
    }

    #[test]
    fn move_between_monitors() {
        let from = PixelRect::new(0, 0, 1920, 1040);
        let to = PixelRect::new(1920, 0, 3840, 2080);
        assert_eq!(
            move_to_work_area(&PixelRect::new(100, 100, 800, 600), &from, &to),
            PixelRect::new(2120, 200, 1600, 1200)
        );
        assert_eq!(center_in(&PixelRect::new(0, 0, 800, 600), &from), PixelRect::new(560, 220, 800, 600));
    }

    #[test]
    fn clamped_tall_window_is_pulled_up_to_the_taskbar() {
        // 1920x1080 at 100 %, taskbar 48 px: bottom zone 516 px tall, app minimum 700 px.
        let work = PixelRect::new(0, 0, 1920, 1032);
        let target = PixelRect::new(0, 516, 960, 516);
        let actual = PixelRect::new(0, 516, 960, 700);
        let p = keep_inside_origin(&actual, &target, &work).unwrap();
        assert_eq!((p.x, p.y), (0, 332));
        assert!(work.contains_rect(&PixelRect::new(p.x, p.y, actual.width, actual.height)));
    }

    #[test]
    fn keep_inside_leaves_fitting_windows_and_never_goes_above_the_work_area() {
        let work = PixelRect::new(-1920, 40, 1920, 1040); // left monitor, taskbar on top
        let target = PixelRect::new(-1920, 40, 960, 1040);
        assert_eq!(keep_inside_origin(&target, &target, &work), None);
        // Wider than the zone but still on screen: stays.
        assert_eq!(keep_inside_origin(&PixelRect::new(-1920, 40, 1200, 1040), &target, &work), None);
        // Taller than the whole work area: top stays at the work area's top.
        assert_eq!(keep_inside_origin(&PixelRect::new(-1920, 40, 960, 1400), &target, &work), None);
        // Right column wider than its zone: pulled left.
        let right = PixelRect::new(-960, 40, 960, 1040);
        let p = keep_inside_origin(&PixelRect::new(-960, 40, 1100, 1040), &right, &work).unwrap();
        assert_eq!((p.x, p.y), (-1100, 40));
        assert_eq!(keep_inside_origin(&target, &target, &PixelRect::default()), None);
    }
}
