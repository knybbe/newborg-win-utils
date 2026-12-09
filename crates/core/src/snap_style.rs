//! Look of the Snap layout editor and drag preview, taken from the Mac app (0.1.16) so both
//! platforms draw the same translucent zones: `EditorCanvasView.draw` and `ZonePreviewView.draw`
//! in Newborg Mac Utils. Alphas are the Mac's `withAlphaComponent` values × 255 (rounded); sizes
//! are in effective pixels (Mac points), scaled with [`crate::geometry::scale_px`].
//! The fixed black/white tints read the same on light and dark desktops (as on the Mac); only
//! the accent follows the system.

use crate::raster::Color;

/// Alpha given in thousandths (Mac `0.35` = `350`) → u8, rounded.
pub const fn alpha(a_permille: u32) -> u8 {
    ((a_permille * 255 + 500) / 1000) as u8
}

/// Layout editor (full-screen, interactive).
pub mod editor {
    use super::{alpha, Color};

    /// Whole-screen dim: black 0.35. Never fully transparent, so the layered editor window still
    /// receives every click (alpha-0 pixels of a layered window are click-through).
    pub const BACKDROP: Color = Color::rgba(0, 0, 0, alpha(350));
    /// Usable-area outline: white 0.25, 1 px.
    pub const USABLE_BORDER: Color = Color::rgba(255, 255, 255, alpha(250));
    /// Zone fill: white 0.10 (selected: accent 0.35).
    pub const ZONE_FILL: Color = Color::rgba(255, 255, 255, alpha(100));
    pub const SELECTED_FILL_ALPHA: u8 = alpha(350);
    /// Zone border: white 0.7, 1.5 px (selected: accent, 3 px).
    pub const ZONE_BORDER: Color = Color::rgba(255, 255, 255, alpha(700));
    pub const ZONE_STROKE: f32 = 1.5;
    pub const SELECTED_STROKE: f32 = 3.0;
    pub const ZONE_INSET: i32 = 3;
    pub const ZONE_RADIUS: i32 = 10;
    /// Big label "W × H" (white, semibold), small label "px · x, y" (white 0.75, 12).
    pub const LABEL: Color = Color::WHITE;
    pub const SUB_LABEL: Color = Color::rgba(255, 255, 255, alpha(750));
    pub const SUB_LABEL_SIZE: i32 = 12;

    /// Big label size: `min(28, max(13, zone width / 14))` (all in effective px).
    pub fn label_size(zone_width_epx: i32) -> i32 {
        (zone_width_epx / 14).clamp(13, 28)
    }

    /// "1280 × 1056" and "px · 0, 50" (Mac wording).
    pub fn labels(r: &crate::geometry::PixelRect) -> (String, String) {
        (format!("{} × {}", r.width, r.height), format!("px · {}, {}", r.x, r.y))
    }
}

/// Drag-to-snap preview (click-through overlay).
pub mod preview {
    use super::{alpha, Color};

    /// Zone fill: black 0.18; border white 0.55, 1.5 px.
    pub const ZONE_FILL: Color = Color::rgba(0, 0, 0, alpha(180));
    pub const ZONE_BORDER: Color = Color::rgba(255, 255, 255, alpha(550));
    pub const ZONE_STROKE: f32 = 1.5;
    /// Target: accent 0.32 fill, accent border 3 px.
    pub const SELECTED_FILL_ALPHA: u8 = alpha(320);
    pub const SELECTED_STROKE: f32 = 3.0;
    pub const ZONE_INSET: i32 = 4;
    pub const ZONE_RADIUS: i32 = 12;
    /// Size pill: black 0.55, white semibold 15, padding 12 × 6.
    pub const PILL: Color = Color::rgba(0, 0, 0, alpha(550));
    pub const PILL_TEXT_SIZE: i32 = 15;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::PixelRect;

    #[test]
    fn alphas_match_the_mac() {
        assert_eq!(alpha(350), 89);
        assert_eq!(alpha(100), 26);
        assert_eq!(alpha(180), 46);
        assert_eq!(alpha(550), 140);
        assert_eq!(alpha(1000), 255);
        assert_eq!(alpha(0), 0);
    }

    #[test]
    fn zones_are_translucent_and_editor_stays_clickable() {
        for c in [editor::ZONE_FILL, editor::BACKDROP, preview::ZONE_FILL, preview::PILL] {
            assert!(c.a > 0 && c.a < 160, "{c:?} must let the desktop show through");
        }
        for a in [editor::SELECTED_FILL_ALPHA, preview::SELECTED_FILL_ALPHA] {
            assert!(a > 0 && a < 128, "selected fill alpha {a}");
        }
    }

    // Every editor pixel gets at least the backdrop's alpha: no click-through holes.
    const _: () = assert!(editor::BACKDROP.a > 0);

    #[test]
    fn editor_labels_use_mac_wording_and_size() {
        let (big, small) = editor::labels(&PixelRect::new(0, 50, 1280, 1056));
        assert_eq!(big, "1280 × 1056");
        assert_eq!(small, "px · 0, 50");
        assert_eq!(editor::label_size(100), 13);
        assert_eq!(editor::label_size(280), 20);
        assert_eq!(editor::label_size(5000), 28);
    }
}
