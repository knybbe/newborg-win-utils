//! Integer pixel geometry. Snap layouts are stored only in these units, never as proportions.

use serde::{Deserialize, Serialize};
use std::fmt;

/// An integer point in physical pixels (top-left origin).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PixelPoint {
    pub x: i32,
    pub y: i32,
}

impl PixelPoint {
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }

    pub fn offset(self, dx: i32, dy: i32) -> Self {
        Self::new(self.x.saturating_add(dx), self.y.saturating_add(dy))
    }
}

/// An integer rectangle in physical pixels (top-left origin, y grows downward).
/// `max_x`/`max_y` are exclusive.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PixelRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl PixelRect {
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self { x, y, width, height }
    }

    pub const fn from_edges(min_x: i32, min_y: i32, max_x: i32, max_y: i32) -> Self {
        Self { x: min_x, y: min_y, width: max_x - min_x, height: max_y - min_y }
    }

    pub const fn min_x(&self) -> i32 {
        self.x
    }
    pub const fn min_y(&self) -> i32 {
        self.y
    }
    pub const fn max_x(&self) -> i32 {
        self.x + self.width
    }
    pub const fn max_y(&self) -> i32 {
        self.y + self.height
    }

    pub fn area(&self) -> i64 {
        i64::from(self.width) * i64::from(self.height)
    }

    pub const fn is_positive(&self) -> bool {
        self.width > 0 && self.height > 0
    }

    pub fn center(&self) -> PixelPoint {
        PixelPoint::new(self.x + self.width / 2, self.y + self.height / 2)
    }

    /// Strict interior overlap; rectangles that only touch along an edge do not intersect.
    pub fn intersects(&self, o: &PixelRect) -> bool {
        self.min_x() < o.max_x()
            && o.min_x() < self.max_x()
            && self.min_y() < o.max_y()
            && o.min_y() < self.max_y()
    }

    pub fn contains_point(&self, p: PixelPoint) -> bool {
        p.x >= self.min_x() && p.x < self.max_x() && p.y >= self.min_y() && p.y < self.max_y()
    }

    pub fn contains_rect(&self, r: &PixelRect) -> bool {
        r.min_x() >= self.min_x()
            && r.max_x() <= self.max_x()
            && r.min_y() >= self.min_y()
            && r.max_y() <= self.max_y()
    }

    pub fn union(&self, o: &PixelRect) -> PixelRect {
        PixelRect::from_edges(
            self.min_x().min(o.min_x()),
            self.min_y().min(o.min_y()),
            self.max_x().max(o.max_x()),
            self.max_y().max(o.max_y()),
        )
    }

    /// The overlapping part, or `None` when the rectangles do not overlap.
    pub fn intersection(&self, o: &PixelRect) -> Option<PixelRect> {
        let r = PixelRect::from_edges(
            self.min_x().max(o.min_x()),
            self.min_y().max(o.min_y()),
            self.max_x().min(o.max_x()),
            self.max_y().min(o.max_y()),
        );
        r.is_positive().then_some(r)
    }

    /// Grows (positive `d`) or shrinks (negative `d`) the rectangle on every side.
    /// (Swift: `insetBy(_:)`, which despite its name grows by `d`.)
    pub fn expanded(&self, d: i32) -> PixelRect {
        PixelRect::new(self.x - d, self.y - d, self.width + 2 * d, self.height + 2 * d)
    }

    pub fn translated(&self, dx: i32, dy: i32) -> PixelRect {
        PixelRect::new(self.x + dx, self.y + dy, self.width, self.height)
    }

    /// Squared distance from a point to this rectangle (0 when inside).
    pub fn distance_squared(&self, p: PixelPoint) -> i64 {
        let dx = if p.x < self.min_x() {
            self.min_x() - p.x
        } else if p.x >= self.max_x() {
            p.x - (self.max_x() - 1)
        } else {
            0
        };
        let dy = if p.y < self.min_y() {
            self.min_y() - p.y
        } else if p.y >= self.max_y() {
            p.y - (self.max_y() - 1)
        } else {
            0
        };
        i64::from(dx) * i64::from(dx) + i64::from(dy) * i64::from(dy)
    }

    /// Moves the rectangle (keeping its size where possible) so it lies inside `bounds`;
    /// shrinks it when it is larger than `bounds`.
    pub fn clamped_into(&self, bounds: &PixelRect) -> PixelRect {
        let w = self.width.min(bounds.width).max(0);
        let h = self.height.min(bounds.height).max(0);
        let x = self.x.min(bounds.max_x() - w).max(bounds.min_x());
        let y = self.y.min(bounds.max_y() - h).max(bounds.min_y());
        PixelRect::new(x, y, w, h)
    }
}

impl fmt::Display for PixelRect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} × {} at {}, {}", self.width, self.height, self.x, self.y)
    }
}

pub use crate::editing::Axis;

/// Converts a distance in effective (96-DPI) pixels to physical pixels for a monitor scale
/// percentage (100 = 96 DPI). Rounds half away from zero like the Mac app.
pub fn scale_px(effective: i32, scale_percent: u32) -> i32 {
    let v = f64::from(effective) * f64::from(scale_percent.max(1)) / 100.0;
    v.round() as i32
}

/// Scale percentage from a DPI value (96 DPI = 100 %).
pub fn scale_percent_from_dpi(dpi: u32) -> u32 {
    ((f64::from(dpi) * 100.0 / 96.0).round() as u32).max(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basics() {
        let a = PixelRect::new(0, 0, 10, 10);
        let b = PixelRect::new(10, 0, 10, 10);
        assert!(!a.intersects(&b));
        assert_eq!(a.union(&b), PixelRect::new(0, 0, 20, 10));
        assert!(a.contains_point(PixelPoint::new(0, 0)));
        assert!(!a.contains_point(PixelPoint::new(10, 0)));
        assert!(a.union(&b).contains_rect(&b));
        assert_eq!(a.intersection(&b), None);
        assert_eq!(a.intersection(&PixelRect::new(5, 5, 10, 10)), Some(PixelRect::new(5, 5, 5, 5)));
    }

    #[test]
    fn distance() {
        let r = PixelRect::new(0, 0, 100, 100);
        assert_eq!(r.distance_squared(PixelPoint::new(50, 50)), 0);
        assert_eq!(r.distance_squared(PixelPoint::new(102, 50)), 9);
        assert_eq!(r.distance_squared(PixelPoint::new(-3, -4)), 25);
    }

    #[test]
    fn clamp() {
        let b = PixelRect::new(0, 0, 100, 100);
        assert_eq!(PixelRect::new(90, -5, 20, 20).clamped_into(&b), PixelRect::new(80, 0, 20, 20));
        assert_eq!(PixelRect::new(10, 10, 200, 50).clamped_into(&b), PixelRect::new(0, 10, 100, 50));
    }

    #[test]
    fn scaling() {
        assert_eq!(scale_px(12, 100), 12);
        assert_eq!(scale_px(12, 150), 18);
        assert_eq!(scale_px(12, 125), 15);
        assert_eq!(scale_px(12, 175), 21);
        assert_eq!(scale_percent_from_dpi(144), 150);
        assert_eq!(scale_percent_from_dpi(120), 125);
    }
}
