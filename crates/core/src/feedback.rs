//! What the user is told (and hears) after resizing, capturing and snapping, in the Mac app's
//! wording with physical pixels ("px") where the Mac says points.

use crate::geometry::PixelRect;

/// No usable target window for resizing (Mac `ScreenshotModule.current()`).
pub const NO_TARGET: &str = "Click the window you want to resize first.";
/// No usable target window for capturing (Mac `CaptureError.noWindow`).
pub const NO_CAPTURE_TARGET: &str = "Click the window you want to capture first.";
/// Generic window capture failure (Mac `CaptureError.failed`).
pub const CAPTURE_FAILED: &str = "The window couldn’t be captured.";
/// Snap toast when the window refused to move at all (or is elevated above us, UIPI).
pub const SNAP_CANNOT_MOVE: &str = "This window can’t be moved";
/// Custom size refused: either field is not a whole number of at least [`MIN_CUSTOM_SIZE`].
pub const CUSTOM_SIZE_INVALID: &str = "Enter a width and height of at least 50 px.";
/// Short inline hint shown when custom size fields are below [`MIN_CUSTOM_SIZE`] or invalid.
pub const CUSTOM_SIZE_HINT: &str = "At least 50 px";
/// Mac `ScreenshotPanel`: the Apply button ignores sizes below 50.
pub const MIN_CUSTOM_SIZE: i32 = 50;
/// Largest custom size accepted (the result is clamped to the screen anyway).
pub const MAX_CUSTOM_SIZE: i32 = 32_768;
/// Default custom size (Mac `customW`/`customH`).
pub const DEFAULT_CUSTOM_SIZE: (i32, i32) = (1920, 1080);
/// How long a toast stays visible (Mac `SnapToast`: 2.2 s).
pub const TOAST_MS: u32 = 2_200;

/// A size differs when either side is off by more than 1 px (Mac tolerance).
pub fn size_differs(target: &PixelRect, actual: &PixelRect) -> bool {
    (actual.width - target.width).abs() > 1 || (actual.height - target.height).abs() > 1
}

/// Result line after a resize from the Window menu (later also the tray flyout).
pub fn resize_message(target: &PixelRect, actual: &PixelRect) -> String {
    if size_differs(target, actual) {
        format!("The app kept the window at {} × {} px.", actual.width, actual.height)
    } else {
        format!("Resized to {} × {} px.", target.width, target.height)
    }
}

/// Toast after a snap whose window kept another size (Mac `SnapDragController.finish`).
pub fn snap_limited_message(actual: &PixelRect) -> String {
    format!("This app limits its size to {} × {} px", actual.width, actual.height)
}

/// Status after copying a capture (Mac `CaptureService`), plus the Windows-only save note.
pub fn capture_message(width: u32, height: u32, saved: bool) -> String {
    if saved {
        format!("Copied {width} × {height} px to the clipboard and saved it to Pictures.")
    } else {
        format!("Copied {width} × {height} px to the clipboard.")
    }
}

/// Parses the two custom size fields (whitespace allowed). `None` when either is not a whole
/// number in `MIN_CUSTOM_SIZE..=MAX_CUSTOM_SIZE`.
pub fn parse_custom_size(width: &str, height: &str) -> Option<(i32, i32)> {
    let parse =
        |s: &str| s.trim().parse::<i32>().ok().filter(|v| (MIN_CUSTOM_SIZE..=MAX_CUSTOM_SIZE).contains(v));
    Some((parse(width)?, parse(height)?))
}

/// True when a custom size may be applied.
pub fn custom_size_ok(width: i32, height: i32) -> bool {
    (MIN_CUSTOM_SIZE..=MAX_CUSTOM_SIZE).contains(&width)
        && (MIN_CUSTOM_SIZE..=MAX_CUSTOM_SIZE).contains(&height)
}

/// Returns `None` when both custom size fields are valid, or a short hint explaining why Apply
/// is disabled (`"At least 50 px"` when either side is below 50 px or non-numeric).
pub fn custom_size_hint(width: &str, height: &str) -> Option<&'static str> {
    if parse_custom_size(width, height).is_some() {
        return None;
    }
    let too_large = |s: &str| s.trim().parse::<i32>().ok().is_some_and(|v| v > MAX_CUSTOM_SIZE);
    if too_large(width) || too_large(height) {
        Some("At most 32768 px")
    } else {
        Some(CUSTOM_SIZE_HINT)
    }
}

/// The two feedback sounds (Mac system sounds 1057 and 1108).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sound {
    Resize,
    Capture,
}

/// What to tell the user once a placement has settled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlacementFeedback {
    /// Moves that need no message (Move to display, Center, Snap to zone from the menu).
    Silent,
    /// A Snap drag: toast near the pointer when the app kept another size.
    SnapDrag,
    /// A resize command: toast with the result, the resize sound on success, and an optional
    /// capture afterwards (Windows-only "Capture after resizing").
    Resize { capture_after: bool },
}

/// The message (if any) and sound (if any) for a settled placement.
pub fn placement_feedback(
    kind: PlacementFeedback,
    target: &PixelRect,
    actual: &PixelRect,
) -> (Option<String>, Option<Sound>) {
    match kind {
        PlacementFeedback::Silent => (None, None),
        PlacementFeedback::SnapDrag => {
            (size_differs(target, actual).then(|| snap_limited_message(actual)), None)
        }
        PlacementFeedback::Resize { .. } => {
            let sound = (!size_differs(target, actual)).then_some(Sound::Resize);
            (Some(resize_message(target, actual)), sound)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resize_wording() {
        let t = PixelRect::new(0, 0, 1920, 1080);
        assert_eq!(resize_message(&t, &PixelRect::new(5, 5, 1921, 1079)), "Resized to 1920 × 1080 px.");
        assert_eq!(
            resize_message(&t, &PixelRect::new(0, 0, 1600, 1080)),
            "The app kept the window at 1600 × 1080 px."
        );
        assert_eq!(
            snap_limited_message(&PixelRect::new(0, 0, 800, 600)),
            "This app limits its size to 800 × 600 px"
        );
        assert_eq!(capture_message(800, 600, false), "Copied 800 × 600 px to the clipboard.");
        assert!(capture_message(800, 600, true).starts_with("Copied 800 × 600 px to the clipboard"));
    }

    #[test]
    fn custom_size_rules() {
        assert_eq!(parse_custom_size("1920", " 1080 "), Some((1920, 1080)));
        assert_eq!(parse_custom_size("50", "50"), Some((50, 50)));
        assert_eq!(parse_custom_size("49", "100"), None);
        assert_eq!(parse_custom_size("100", "abc"), None);
        assert_eq!(parse_custom_size("-100", "100"), None);
        assert_eq!(parse_custom_size("100.5", "100"), None);
        assert_eq!(parse_custom_size("40000", "100"), None);
        assert!(custom_size_ok(50, 32_768));
        assert!(!custom_size_ok(50, 49));
        assert_eq!(custom_size_hint("800", "600"), None);
        assert_eq!(custom_size_hint("50", "50"), None);
        assert_eq!(custom_size_hint("49", "600"), Some("At least 50 px"));
        assert_eq!(custom_size_hint("10", "600"), Some("At least 50 px"));
        assert_eq!(custom_size_hint("", "600"), Some("At least 50 px"));
        assert_eq!(custom_size_hint("abc", "600"), Some("At least 50 px"));
        assert_eq!(custom_size_hint("40000", "600"), Some("At most 32768 px"));
    }

    #[test]
    fn feedback_per_kind() {
        let t = PixelRect::new(0, 0, 1280, 720);
        let same = PixelRect::new(0, 0, 1280, 720);
        let kept = PixelRect::new(0, 0, 1400, 720);
        assert_eq!(placement_feedback(PlacementFeedback::Silent, &t, &kept), (None, None));
        assert_eq!(placement_feedback(PlacementFeedback::SnapDrag, &t, &same), (None, None));
        assert_eq!(
            placement_feedback(PlacementFeedback::SnapDrag, &t, &kept).0.as_deref(),
            Some("This app limits its size to 1400 × 720 px")
        );
        let resize = PlacementFeedback::Resize { capture_after: false };
        assert_eq!(
            placement_feedback(resize, &t, &same),
            (Some("Resized to 1280 × 720 px.".into()), Some(Sound::Resize))
        );
        assert_eq!(
            placement_feedback(resize, &t, &kept),
            (Some("The app kept the window at 1400 × 720 px.".into()), None)
        );
    }
}
