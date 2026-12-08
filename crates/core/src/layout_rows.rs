//! Settings › Snap › Layouts: the wording of each screen row (Mac `SnapLayoutRows.swift` and
//! `SnapModule.swift`), the paste confirmation, Undo, Import… / Export All… (Mac
//! `LayoutStore.swift`) and the 120 × 70 layout thumbnails. Pure; the settings process renders it.

use crate::display::DisplayLayoutKey;
use crate::geometry::PixelRect;
use crate::layout::{LayoutDocument, LayoutDocumentError, ZoneLayout};
use crate::library::LayoutLibrary;
use crate::raster::{Canvas, Color};

/// "1 zone" / "N zones".
pub fn zones_label(n: usize) -> String {
    if n == 1 {
        "1 zone".into()
    } else {
        format!("{n} zones")
    }
}

/// "“Name” · N zones".
pub fn layout_line(layout: &ZoneLayout) -> String {
    format!("“{}” · {}", layout.name, zones_label(layout.zones.len()))
}

/// Status under a connected screen's name. Windows says "taskbar" where the Mac says
/// "menu bar or Dock".
pub fn layout_status(layout: Option<&ZoneLayout>, usable: &PixelRect) -> String {
    match layout {
        None => "No layout yet".into(),
        Some(l) if !l.fits(usable) => format!("“{}” needs adjusting — the taskbar changed", l.name),
        Some(l) => layout_line(l),
    }
}

/// "Shared with A, B — same model and size." for connected screens with the same layout key.
pub fn shared_with_note(names: &[String]) -> Option<String> {
    (!names.is_empty()).then(|| format!("Shared with {} — same model and size.", names.join(", ")))
}

/// "Can’t copy to X: Different pixel size: … px." (one line per incompatible connected screen).
pub fn cant_copy_line(target_name: &str, from: &DisplayLayoutKey, to: &DisplayLayoutKey) -> Option<String> {
    from.copy_incompatibility_reason(to).map(|why| format!("Can’t copy to {target_name}: {why}."))
}

/// Why an inactive grid has no "Copy to" targets (Mac `copyUnavailableReason`).
pub fn inactive_unavailable_reason(has_targets: bool, connected: usize, pixel_label: &str) -> Option<String> {
    if has_targets {
        return None;
    }
    if connected == 0 {
        return Some("Connect a screen to copy this grid to it.".into());
    }
    Some(format!(
        "No connected screen is {pixel_label}. A grid can only be copied to a screen with the same pixel size — or use Copy Grid and paste it on another Mac or PC."
    ))
}

/// After Undo (Mac `undoLastGridChange`).
pub fn undo_message(target_name: &str, previous: Option<&str>) -> String {
    match previous {
        Some(name) => format!("Undone. {target_name} uses “{name}” again."),
        None => format!("Undone. {target_name} has no grid again."),
    }
}

/// Labels for a "Copy to ▾" menu: screen names, made unique (the menu reports the label).
pub fn unique_menu_labels(names: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(names.len());
    for name in names {
        let base = if name.trim().is_empty() { "Screen".to_string() } else { name.clone() };
        let mut label = base.clone();
        let mut n = 2;
        while out.contains(&label) {
            label = format!("{base} ({n})");
            n += 1;
        }
        out.push(label);
    }
    out
}

// MARK: Paste confirmation (Mac `PasteGridSheet`)

pub const PASTE_SUBTITLE: &str = "Check the preview, then apply it.";

pub fn paste_title(target_name: &str) -> String {
    format!("Paste grid on {target_name}?")
}

/// The "From" row: "Name · Windows PC" / "Name · Mac".
pub fn paste_source_line(source_name: &str, platform: Option<&str>) -> String {
    match platform {
        Some("Windows") => format!("{source_name} · Windows PC"),
        Some("macOS") => format!("{source_name} · Mac"),
        _ => source_name.to_string(),
    }
}

pub fn paste_replace_line(replaces: Option<&str>) -> String {
    match replaces {
        Some(old) => format!("Replaces “{old}” as this screen’s grid. You can undo right after."),
        None => "This screen has no grid yet; this becomes its grid.".into(),
    }
}

// MARK: Import… / Export All… (Mac `LayoutStore`)

pub const EXPORT_FILE_NAME: &str = "Newborg Layouts.json";
pub const IMPORT_ERROR_TITLE: &str = "Couldn’t import layouts";
pub const IMPORT_CONFLICT_TITLE: &str = "Some layouts already exist";
pub const IMPORT_KEEP_BOTH: &str = "Keep Both";
pub const IMPORT_REPLACE: &str = "Replace";
pub const IMPORT_CANCEL: &str = "Cancel";

pub fn import_conflict_message(conflicts: usize, total: usize) -> String {
    format!("{conflicts} of {total} layouts in this file are already in Newborg. Replace them, or keep both?")
}

/// Decodes a file chosen with Import…: 5 MB limit (checked before parsing), a UTF-8 BOM is
/// tolerated, then the shared v1 `LayoutDocument` rules.
pub fn decode_import(bytes: &[u8]) -> Result<LayoutDocument, LayoutDocumentError> {
    if bytes.len() > LayoutDocument::MAX_BYTES {
        return Err(LayoutDocumentError::TooLarge);
    }
    LayoutDocument::decode(bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes))
}

/// How many layouts of `doc` already exist (same id) in `lib`.
pub fn import_conflicts(lib: &LayoutLibrary, doc: &LayoutDocument) -> usize {
    doc.layouts.iter().filter(|l| lib.layout(l.id).is_some()).count()
}

/// Export All…: every layout and its assignments.
pub fn export_all(lib: &LayoutLibrary) -> LayoutDocument {
    let ids: Vec<_> = lib.document.layouts.iter().map(|l| l.id).collect();
    lib.export_document(&ids)
}

/// Short status after an import.
pub fn imported_message(count: usize) -> String {
    if count == 1 {
        "Imported 1 layout.".into()
    } else {
        format!("Imported {count} layouts.")
    }
}

pub fn exported_message(count: usize, file_name: &str) -> String {
    let what = if count == 1 { "1 layout".to_string() } else { format!("{count} layouts") };
    format!("Exported {what} to “{file_name}”.")
}

/// Plain-English summary + optional technical detail (shown behind an expandable "Details" section)
/// for a layout import error.
pub fn import_error_summary(err: &LayoutDocumentError) -> (String, Option<String>) {
    match err {
        LayoutDocumentError::TooLarge => {
            ("This file is too large to be a Newborg layouts export (limit is 5 MB).".into(), None)
        }
        LayoutDocumentError::UnsupportedSchema(v) => (
            format!("This file was made by a newer or unsupported version of Newborg (format version {v})."),
            None,
        ),
        LayoutDocumentError::UnsupportedCoordinateSpace(_) => {
            ("This file isn’t a compatible Newborg layouts export.".into(), Some(err.to_string()))
        }
        LayoutDocumentError::TooManyLayouts => (err.to_string(), None),
        LayoutDocumentError::InvalidLayout(..) => {
            ("One of the layouts in this file isn’t valid.".into(), Some(err.to_string()))
        }
        LayoutDocumentError::DuplicateLayoutId | LayoutDocumentError::DanglingAssignment => {
            ("This file isn’t a valid Newborg layouts export.".into(), Some(err.to_string()))
        }
        LayoutDocumentError::Malformed(detail) => {
            ("This file isn’t a Newborg layouts export.".into(), Some(detail.clone()))
        }
    }
}

/// UI Automation name for a row's "Copy Grid" button (includes the screen name so multiple rows
/// are distinguishable by assistive tech and UIA).
pub fn copy_grid_automation_name(screen_name: &str) -> String {
    format!("Copy Grid of {screen_name} to clipboard")
}

/// UI Automation name for a connected row's "Paste Grid…" button.
pub fn paste_grid_automation_name(screen_name: &str) -> String {
    format!("Paste Grid… onto {screen_name}")
}

/// UI Automation name for a row's "Copy to" dropdown button.
pub fn copy_to_automation_name(screen_name: &str) -> String {
    format!("Copy Grid of {screen_name} to another screen")
}

// MARK: Thumbnails (Mac `LayoutThumbnail`)

/// Colours of a thumbnail. `inactive` thumbnails are drawn grey (the UI also dims them).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThumbStyle {
    pub accent: Color,
    pub dark_theme: bool,
    pub inactive: bool,
}

/// Renders a layout of a `pixel_w × pixel_h` screen into an `out_w × out_h` canvas (the screen
/// keeps its aspect ratio and is centred horizontally, top-aligned like the Mac).
pub fn render_thumbnail(
    layout: Option<&ZoneLayout>,
    pixel_w: i32,
    pixel_h: i32,
    out_w: i32,
    out_h: i32,
    style: ThumbStyle,
) -> Canvas {
    let mut c = Canvas::new(out_w.max(1), out_h.max(1));
    let (pw, ph) = (f64::from(pixel_w.max(1)), f64::from(pixel_h.max(1)));
    let s = (f64::from(out_w) / pw).min(f64::from(out_h) / ph);
    let sw = (pw * s).round() as i32;
    let sh = (ph * s).round() as i32;
    let ox = (out_w - sw) / 2;
    let ink = if style.dark_theme { Color::WHITE } else { Color::BLACK };
    let (bg_alpha, border_alpha) = if style.dark_theme { (28, 64) } else { (18, 48) };
    let frame = PixelRect::new(ox, 0, sw, sh);
    c.fill_rounded_rect(&frame, 4.0, ink.with_alpha(bg_alpha));
    c.stroke_rounded_rect(&frame, 4.0, 1.0, ink.with_alpha(border_alpha));
    let (zone, zone_fill_alpha, zone_stroke_alpha) = if style.inactive {
        if style.dark_theme {
            (Color::rgba(185, 185, 185, 255), 72, 190)
        } else {
            (Color::rgba(128, 128, 128, 255), 64, 180)
        }
    } else {
        (style.accent, 64, 180)
    };
    if let Some(l) = layout {
        for z in &l.zones {
            let x0 = ox + (f64::from(z.rect.x) * s).round() as i32 + 1;
            let y0 = (f64::from(z.rect.y) * s).round() as i32 + 1;
            let x1 = ox + (f64::from(z.rect.max_x()) * s).round() as i32 - 1;
            let y1 = (f64::from(z.rect.max_y()) * s).round() as i32 - 1;
            let r = PixelRect::new(x0, y0, (x1 - x0).max(1), (y1 - y0).max(1));
            c.fill_rounded_rect(&r, 3.0, zone.with_alpha(zone_fill_alpha));
            c.stroke_rounded_rect(&r, 3.0, 1.0, zone.with_alpha(zone_stroke_alpha));
        }
    }
    c
}

/// Straight-alpha BGRA bytes (for a PNG encoder) from the canvas's premultiplied pixels.
pub fn canvas_to_bgra(c: &Canvas) -> Vec<u8> {
    let mut out = Vec::with_capacity(c.pixels().len() * 4);
    for &p in c.pixels() {
        let a = (p >> 24) & 0xff;
        let un = |v: u32| (v * 255 + a / 2).checked_div(a).map_or(0, |q| q.min(255) as u8);
        out.extend_from_slice(&[un(p & 0xff), un((p >> 8) & 0xff), un((p >> 16) & 0xff), a as u8]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{LayoutId, Zone};

    fn key(w: i32, h: i32) -> DisplayLayoutKey {
        DisplayLayoutKey::for_monitor(1, 2, w, h, 100, 0, "")
    }

    fn layout(name: &str) -> ZoneLayout {
        let mut l = ZoneLayout::new(
            name,
            key(1920, 1080),
            PixelRect::new(0, 0, 1920, 1032),
            vec![
                Zone::new("a", PixelRect::new(0, 0, 960, 1032)),
                Zone::new("b", PixelRect::new(960, 0, 960, 1032)),
            ],
        );
        l.id = LayoutId::new_random();
        l
    }

    #[test]
    fn row_wording() {
        let l = layout("Work");
        assert_eq!(layout_status(None, &PixelRect::new(0, 0, 1920, 1032)), "No layout yet");
        assert_eq!(layout_status(Some(&l), &PixelRect::new(0, 0, 1920, 1032)), "“Work” · 2 zones");
        assert_eq!(
            layout_status(Some(&l), &PixelRect::new(0, 48, 1920, 1032)),
            "“Work” needs adjusting — the taskbar changed"
        );
        assert_eq!(shared_with_note(&[]), None);
        assert_eq!(
            shared_with_note(&["DELL U2720Q".into(), "DELL U2720Q (2)".into()]).as_deref(),
            Some("Shared with DELL U2720Q, DELL U2720Q (2) — same model and size.")
        );
        assert_eq!(
            cant_copy_line("LG", &key(3840, 2160), &key(2560, 1440)).as_deref(),
            Some("Can’t copy to LG: Different pixel size: 3840 × 2160 vs 2560 × 1440 px.")
        );
        assert_eq!(cant_copy_line("LG", &key(3840, 2160), &key(3840, 2160)), None);
        assert_eq!(undo_message("LG", Some("Old")), "Undone. LG uses “Old” again.");
        assert_eq!(undo_message("LG", None), "Undone. LG has no grid again.");
        assert_eq!(zones_label(1), "1 zone");
        let scaled = DisplayLayoutKey::for_monitor(1, 2, 3840, 2160, 150, 0, "");
        assert_eq!(scaled.looks_like_label(), "3840 × 2160 px · looks like 2560 × 1440");
        assert_eq!(key(1920, 1080).looks_like_label(), "1920 × 1080 px");
    }

    #[test]
    fn inactive_reason() {
        assert_eq!(inactive_unavailable_reason(true, 1, "x"), None);
        assert_eq!(
            inactive_unavailable_reason(false, 0, "3840 × 2160 px").as_deref(),
            Some("Connect a screen to copy this grid to it.")
        );
        assert!(inactive_unavailable_reason(false, 2, "3840 × 2160 px")
            .unwrap()
            .starts_with("No connected screen is 3840 × 2160 px. A grid can only be copied"));
    }

    #[test]
    fn paste_wording() {
        assert_eq!(paste_title("LG"), "Paste grid on LG?");
        assert_eq!(paste_source_line("Studio Display", Some("macOS")), "Studio Display · Mac");
        assert_eq!(paste_source_line("DELL", Some("Windows")), "DELL · Windows PC");
        assert_eq!(paste_source_line("X", None), "X");
        assert_eq!(
            paste_replace_line(Some("Old")),
            "Replaces “Old” as this screen’s grid. You can undo right after."
        );
        assert_eq!(paste_replace_line(None), "This screen has no grid yet; this becomes its grid.");
    }

    #[test]
    fn menu_labels_are_unique() {
        let names = vec!["DELL".to_string(), "DELL".into(), "".into(), "DELL".into()];
        assert_eq!(unique_menu_labels(&names), ["DELL", "DELL (2)", "Screen", "DELL (3)"]);
    }

    #[test]
    fn import_rules() {
        let mut lib = LayoutLibrary::default();
        let l = layout("Work");
        lib.upsert(l.clone());
        let doc = export_all(&lib);
        let bytes = doc.encode().unwrap();
        assert_eq!(decode_import(&bytes), Ok(doc.clone()));
        let mut bom = b"\xEF\xBB\xBF".to_vec();
        bom.extend_from_slice(&bytes);
        assert_eq!(decode_import(&bom), Ok(doc.clone()));
        assert_eq!(
            decode_import(&vec![b' '; LayoutDocument::MAX_BYTES + 1]),
            Err(LayoutDocumentError::TooLarge)
        );
        assert_eq!(import_conflicts(&lib, &doc), 1);
        assert_eq!(import_conflicts(&LayoutLibrary::default(), &doc), 0);
        assert_eq!(
            import_conflict_message(1, 3),
            "1 of 3 layouts in this file are already in Newborg. Replace them, or keep both?"
        );
        assert_eq!(imported_message(1), "Imported 1 layout.");
        assert_eq!(exported_message(3, EXPORT_FILE_NAME), "Exported 3 layouts to “Newborg Layouts.json”.");
    }

    #[test]
    fn thumbnail_draws_zones_and_converts_alpha() {
        let l = layout("Work");
        let style = ThumbStyle { accent: Color::rgba(0, 120, 212, 255), dark_theme: false, inactive: false };
        let c = render_thumbnail(Some(&l), 1920, 1080, 240, 140, style);
        assert_eq!((c.width(), c.height()), (240, 140));
        // 240 / 1920 = 0.125 < 140 / 1080: full width, 135 high; below that is transparent.
        assert_eq!(c.pixel(120, 138), Some(0));
        assert!(c.pixel(60, 60).is_some_and(|p| p >> 24 > 18));
        let bgra = canvas_to_bgra(&c);
        assert_eq!(bgra.len(), 240 * 140 * 4);
        let empty = render_thumbnail(None, 1920, 1080, 240, 140, style);
        assert!(empty.pixel(60, 60).is_some_and(|p| p >> 24 == 18));
        // Dark-mode empty placeholder has a stronger fill and a visible frame.
        let dark_style =
            ThumbStyle { accent: Color::rgba(0, 120, 212, 255), dark_theme: true, inactive: false };
        let dark_empty = render_thumbnail(None, 1920, 1080, 240, 140, dark_style);
        assert!(dark_empty.pixel(60, 60).is_some_and(|p| p >> 24 == 28));
        // Straight alpha: premultiplied 50 % white becomes (255, 255, 255, 128).
        let mut one = Canvas::new(1, 1);
        one.fill_rect(&PixelRect::new(0, 0, 1, 1), Color::rgba(255, 255, 255, 128));
        assert_eq!(canvas_to_bgra(&one), [255, 255, 255, 128]);
    }

    #[test]
    fn import_error_summary_and_uia_names() {
        let (msg, detail) = import_error_summary(&LayoutDocumentError::Malformed(
            "key must be a string at line 1 column 3".into(),
        ));
        assert_eq!(msg, "This file isn’t a Newborg layouts export.");
        assert_eq!(detail.as_deref(), Some("key must be a string at line 1 column 3"));

        let (msg, detail) = import_error_summary(&LayoutDocumentError::TooLarge);
        assert!(msg.contains("5 MB"));
        assert_eq!(detail, None);

        assert_eq!(
            copy_grid_automation_name("Built-in display"),
            "Copy Grid of Built-in display to clipboard"
        );
        assert_eq!(paste_grid_automation_name("Built-in display"), "Paste Grid… onto Built-in display");
        assert_eq!(
            copy_to_automation_name("Built-in display"),
            "Copy Grid of Built-in display to another screen"
        );
    }
}
