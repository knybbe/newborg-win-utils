//! Screenshot math. `AspectRatio`, `WindowSizePreset`, `DimensionPreservation` and
//! `calculate_adjusted_frame` are adapted from MacScreenshot
//! (<https://github.com/knybbe/MacScreenshot>, commit cf35b00, MIT, © 2026 knybbe — see
//! THIRD_PARTY_NOTICES.md) via Newborg Mac Utils. Region-selection math and the PNG header check are new.

use crate::geometry::{PixelPoint, PixelRect};
use serde::{Deserialize, Serialize};

/// A floating-point rectangle (the Mac code works in CGFloat).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct RectF {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl RectF {
    pub fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        RectF { x, y, width, height }
    }
    pub fn max_x(&self) -> f64 {
        self.x + self.width
    }
    pub fn max_y(&self) -> f64 {
        self.y + self.height
    }
    pub fn from_px(r: &PixelRect) -> Self {
        RectF::new(f64::from(r.x), f64::from(r.y), f64::from(r.width), f64::from(r.height))
    }
    /// Rounds to whole pixels (half away from zero).
    pub fn to_px(&self) -> PixelRect {
        PixelRect::new(
            self.x.round() as i32,
            self.y.round() as i32,
            self.width.round() as i32,
            self.height.round() as i32,
        )
    }
}

/// An aspect ratio for proportional resizing (e.g. 16:9, 4:3, 1:1).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AspectRatio {
    pub id: String,
    pub name: String,
    pub width_ratio: f64,
    pub height_ratio: f64,
}

impl AspectRatio {
    pub fn new(id: &str, name: &str, width_ratio: f64, height_ratio: f64) -> Self {
        AspectRatio {
            id: id.to_string(),
            name: name.to_string(),
            width_ratio: width_ratio.max(1.0),
            height_ratio: height_ratio.max(1.0),
        }
    }

    pub fn ratio(&self) -> f64 {
        if self.height_ratio > 0.0 {
            self.width_ratio / self.height_ratio
        } else {
            1.0
        }
    }

    pub fn display_label(&self) -> String {
        format!("{}:{}", self.width_ratio as i64, self.height_ratio as i64)
    }

    /// :9 modular series (columns to super ultrawide).
    pub fn modular_nine_series() -> Vec<AspectRatio> {
        vec![
            Self::new("4:9", "4:9 (Quarter 16:9)", 4.0, 9.0),
            Self::new("8:9", "8:9 (Half 16:9)", 8.0, 9.0),
            Self::new("12:9", "12:9 (4:3)", 12.0, 9.0),
            Self::new("16:9", "16:9 (Widescreen)", 16.0, 9.0),
            Self::new("24:9", "24:9 (Triple 8:9)", 24.0, 9.0),
            Self::new("32:9", "32:9 (Dual 16:9)", 32.0, 9.0),
            Self::new("40:9", "40:9 (Super Ultrawide)", 40.0, 9.0),
        ]
    }

    pub fn other_standard_presets() -> Vec<AspectRatio> {
        vec![
            Self::new("21:9", "21:9 (Ultrawide)", 21.0, 9.0),
            Self::new("16:10", "16:10 (Laptop)", 16.0, 10.0),
            Self::new("4:3", "4:3 (Presentation)", 4.0, 3.0),
            Self::new("1:1", "1:1 (Square)", 1.0, 1.0),
            Self::new("9:16", "9:16 (Vertical / Mobile)", 9.0, 16.0),
            Self::new("3:2", "3:2 (Classic 35mm)", 3.0, 2.0),
        ]
    }

    pub fn standard_presets() -> Vec<AspectRatio> {
        let mut v = Self::modular_nine_series();
        v.extend(Self::other_standard_presets());
        v
    }

    pub fn by_id(id: &str) -> Option<AspectRatio> {
        Self::standard_presets().into_iter().find(|a| a.id == id)
    }
}

/// A fixed dimension preset (e.g. 1920×1080).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowSizePreset {
    pub id: String,
    pub name: String,
    pub width: i32,
    pub height: i32,
    pub category: String,
}

fn gcd(mut a: i64, mut b: i64) -> i64 {
    while b != 0 {
        let t = b;
        b = a % b;
        a = t;
    }
    a.abs().max(1)
}

impl WindowSizePreset {
    fn new(id: &str, name: &str, width: i32, height: i32, category: &str) -> Self {
        WindowSizePreset { id: id.into(), name: name.into(), width, height, category: category.into() }
    }

    pub fn size_description(&self) -> String {
        format!("{} × {}", self.width, self.height)
    }

    pub fn aspect_ratio_description(&self) -> String {
        let g = gcd(i64::from(self.width), i64::from(self.height));
        format!("{}:{}", i64::from(self.width) / g, i64::from(self.height) / g)
    }

    pub fn standard_presets() -> Vec<WindowSizePreset> {
        vec![
            Self::new("1080p", "1080p Full HD", 1920, 1080, "16:9"),
            Self::new("720p", "720p HD", 1280, 720, "16:9"),
            Self::new("1440p", "1440p 2K QHD", 2560, 1440, "16:9"),
            Self::new("4k", "4K UHD", 3840, 2160, "16:9"),
            Self::new("1080x1080", "Square 1:1 HD", 1080, 1080, "1:1"),
            Self::new("1024x768", "XGA Presentation", 1024, 768, "4:3"),
            Self::new("800x600", "SVGA Compact", 800, 600, "4:3"),
            Self::new("1440x900", "WXGA+ 16:10", 1440, 900, "16:10"),
        ]
    }

    pub fn by_id(id: &str) -> Option<WindowSizePreset> {
        Self::standard_presets().into_iter().find(|p| p.id == id)
    }
}

/// Title of the exact-size presets (Mac "Exact size (points)"; Windows sizes are physical px).
pub const EXACT_SIZE_TITLE: &str = "Exact size (pixels)";

/// Which dimension is kept when applying an aspect ratio.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DimensionPreservation {
    PreserveWidth,
    PreserveHeight,
}

impl DimensionPreservation {
    pub const ALL: [DimensionPreservation; 2] = [Self::PreserveWidth, Self::PreserveHeight];

    /// Settings / flyout wording (Mac segmented-control help texts).
    pub fn menu_label(self) -> &'static str {
        match self {
            Self::PreserveWidth => "Keep width, adjust height",
            Self::PreserveHeight => "Keep height, adjust width",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::PreserveWidth => "Keep Width (Adjust Height)",
            Self::PreserveHeight => "Keep Height (Adjust Width)",
        }
    }
}

/// The size a window should get for an aspect ratio, keeping one dimension.
/// The visible-frame target for resizing `current` to `ratio` inside `work` (aspect kept when
/// the screen is too small, like the Mac app).
pub fn aspect_resize_frame(
    current: &PixelRect,
    ratio: &AspectRatio,
    keep: DimensionPreservation,
    work: &PixelRect,
) -> PixelRect {
    let (w, h) = aspect_target_size(f64::from(current.width), f64::from(current.height), ratio, keep);
    calculate_adjusted_frame(&RectF::from_px(current), w, h, Some(ratio), &RectF::from_px(work)).to_px()
}

/// The visible-frame target for an exact size inside `work`.
pub fn exact_resize_frame(current: &PixelRect, width: i32, height: i32, work: &PixelRect) -> PixelRect {
    calculate_adjusted_frame(
        &RectF::from_px(current),
        f64::from(width),
        f64::from(height),
        None,
        &RectF::from_px(work),
    )
    .to_px()
}

pub fn aspect_target_size(
    width: f64,
    height: f64,
    ratio: &AspectRatio,
    keep: DimensionPreservation,
) -> (f64, f64) {
    match keep {
        DimensionPreservation::PreserveWidth => (width, (width / ratio.ratio()).round()),
        DimensionPreservation::PreserveHeight => ((height * ratio.ratio()).round(), height),
    }
}

/// Optimal target frame on a screen (port of `WindowFrameCalculator.calculateAdjustedFrame`):
/// * size is constrained to the screen (proportionally when an aspect ratio is given);
/// * top-left anchored, shifted left/up when overflowing right/bottom.
pub fn calculate_adjusted_frame(
    current: &RectF,
    target_w: f64,
    target_h: f64,
    aspect: Option<&AspectRatio>,
    screen: &RectF,
) -> RectF {
    let (mut w, mut h) = (target_w, target_h);
    match aspect {
        Some(a) => {
            let r = a.ratio();
            if w > screen.width {
                w = screen.width;
                h = (w / r).round();
            }
            if h > screen.height {
                h = screen.height;
                w = (h * r).round();
            }
            if w > screen.width {
                w = screen.width;
                h = (w / r).round();
            }
        }
        None => {
            w = w.min(screen.width);
            h = h.min(screen.height);
        }
    }
    let mut x = current.x;
    let mut y = current.y;
    if x + w > screen.max_x() {
        x = screen.max_x() - w;
    }
    if x < screen.x {
        x = screen.x;
    }
    if y + h > screen.max_y() {
        y = screen.max_y() - h;
    }
    if y < screen.y {
        y = screen.y;
    }
    RectF::new(x, y, w, h)
}

/// The region rectangle while dragging from `anchor` to `current` (both inclusive pixels),
/// optionally locked to an aspect ratio (the larger extent wins, the other follows), clamped to
/// `bounds` (shrinking proportionally from the anchor when locked).
pub fn region_rect(
    anchor: PixelPoint,
    current: PixelPoint,
    aspect: Option<&AspectRatio>,
    bounds: &PixelRect,
) -> PixelRect {
    let dx = current.x - anchor.x;
    let dy = current.y - anchor.y;
    let sx = if dx < 0 { -1 } else { 1 };
    let sy = if dy < 0 { -1 } else { 1 };
    let mut w = f64::from(dx.abs() + 1);
    let mut h = f64::from(dy.abs() + 1);
    // Room available from the anchor in the drag direction.
    let room_w =
        f64::from(if sx > 0 { bounds.max_x() - anchor.x } else { anchor.x - bounds.min_x() + 1 }).max(1.0);
    let room_h =
        f64::from(if sy > 0 { bounds.max_y() - anchor.y } else { anchor.y - bounds.min_y() + 1 }).max(1.0);
    if let Some(a) = aspect {
        let r = a.ratio();
        if w >= h * r {
            h = (w / r).round().max(1.0);
        } else {
            w = (h * r).round().max(1.0);
        }
        if w > room_w {
            w = room_w;
            h = (w / r).round().max(1.0);
        }
        if h > room_h {
            h = room_h;
            w = (h * r).round().max(1.0);
        }
    } else {
        w = w.min(room_w);
        h = h.min(room_h);
    }
    let (w, h) = (w as i32, h as i32);
    let x = if sx > 0 { anchor.x } else { anchor.x - w + 1 };
    let y = if sy > 0 { anchor.y } else { anchor.y - h + 1 };
    PixelRect::new(x, y, w, h)
}

/// Width and height from a PNG's IHDR chunk, if `data` is a PNG.
pub fn png_dimensions(data: &[u8]) -> Option<(u32, u32)> {
    const SIG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    if data.len() < 24 || data[..8] != SIG || &data[12..16] != b"IHDR" {
        return None;
    }
    let w = u32::from_be_bytes([data[16], data[17], data[18], data[19]]);
    let h = u32::from_be_bytes([data[20], data[21], data[22], data[23]]);
    Some((w, h))
}

/// File name for a saved screenshot, e.g. `Newborg 2026-11-22 08.15.03.png`.
pub fn screenshot_file_name(year: u16, month: u16, day: u16, hour: u16, minute: u16, second: u16) -> String {
    format!("Newborg {year:04}-{month:02}-{day:02} {hour:02}.{minute:02}.{second:02}.png")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(id: &str) -> AspectRatio {
        AspectRatio::by_id(id).unwrap()
    }

    #[test]
    fn ratios() {
        assert!((a("16:9").ratio() - 16.0 / 9.0).abs() < 1e-4);
        assert!((a("1:1").ratio() - 1.0).abs() < 1e-4);
        assert_eq!(a("40:9").display_label(), "40:9");
        for (id, w) in [("4:9", 400.0), ("8:9", 800.0), ("12:9", 1200.0), ("16:9", 1600.0), ("24:9", 2400.0)]
        {
            assert_eq!((900.0 * a(id).ratio()).round(), w);
        }
        assert_eq!(AspectRatio::standard_presets().len(), 13);
    }

    #[test]
    fn preservation() {
        assert_eq!(
            aspect_target_size(1920.0, 500.0, &a("16:9"), DimensionPreservation::PreserveWidth),
            (1920.0, 1080.0)
        );
        assert_eq!(
            aspect_target_size(1920.0, 500.0, &a("4:3"), DimensionPreservation::PreserveWidth),
            (1920.0, 1440.0)
        );
        assert_eq!(
            aspect_target_size(10.0, 1080.0, &a("1:1"), DimensionPreservation::PreserveHeight),
            (1080.0, 1080.0)
        );
    }

    #[test]
    fn resize_frames() {
        let work = PixelRect::new(0, 0, 1920, 1032);
        let cur = PixelRect::new(100, 100, 1200, 500);
        assert_eq!(
            aspect_resize_frame(&cur, &a("16:9"), DimensionPreservation::PreserveWidth, &work),
            PixelRect::new(100, 100, 1200, 675)
        );
        assert_eq!(
            aspect_resize_frame(&cur, &a("1:1"), DimensionPreservation::PreserveHeight, &work),
            PixelRect::new(100, 100, 500, 500)
        );
        // 9:16 keeping width 1200 would be 2133 high: shrunk proportionally to the work area.
        let r = aspect_resize_frame(&cur, &a("9:16"), DimensionPreservation::PreserveWidth, &work);
        assert_eq!((r.y, r.height), (0, 1032));
        assert_eq!(r.width, 581);
        assert_eq!(exact_resize_frame(&cur, 1920, 1080, &work), PixelRect::new(0, 0, 1920, 1032));
        assert_eq!(exact_resize_frame(&cur, 800, 600, &work), PixelRect::new(100, 100, 800, 600));
        assert_eq!(DimensionPreservation::PreserveWidth.menu_label(), "Keep width, adjust height");
    }

    #[test]
    fn presets() {
        let p = WindowSizePreset::by_id("1080p").unwrap();
        assert_eq!((p.width, p.height), (1920, 1080));
        assert_eq!(p.aspect_ratio_description(), "16:9");
        assert_eq!(WindowSizePreset::by_id("1440x900").unwrap().aspect_ratio_description(), "8:5");
    }

    #[test]
    fn region_free_and_locked() {
        let b = PixelRect::new(0, 0, 1920, 1080);
        assert_eq!(
            region_rect(PixelPoint::new(10, 10), PixelPoint::new(109, 59), None, &b),
            PixelRect::new(10, 10, 100, 50)
        );
        assert_eq!(
            region_rect(PixelPoint::new(109, 59), PixelPoint::new(10, 10), None, &b),
            PixelRect::new(10, 10, 100, 50)
        );
        assert_eq!(
            region_rect(PixelPoint::new(0, 0), PixelPoint::new(1599, 10), Some(&a("16:9")), &b),
            PixelRect::new(0, 0, 1600, 900)
        );
        // Locked and hitting the bottom: shrinks proportionally.
        assert_eq!(
            region_rect(PixelPoint::new(0, 500), PixelPoint::new(1599, 510), Some(&a("16:9")), &b),
            PixelRect::new(0, 500, 1031, 580)
        );
    }

    #[test]
    fn png_header() {
        let mut d = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13];
        d.extend_from_slice(b"IHDR");
        d.extend_from_slice(&800u32.to_be_bytes());
        d.extend_from_slice(&600u32.to_be_bytes());
        assert_eq!(png_dimensions(&d), Some((800, 600)));
        assert_eq!(png_dimensions(b"nope"), None);
    }
}
