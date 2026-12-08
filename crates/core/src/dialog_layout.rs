//! DPI-aware layout of the native Win32 dialogs (Keep/Go Back, custom size, discard
//! confirmation, zone rectangle).
//!
//! Metrics are defined in device-independent pixels (DIP, 96 dpi) and scaled to the dialog's
//! current DPI. Text sizes are measured by the platform with the per-DPI dialog font and passed
//! in, so the client area always grows to fit the text (long text wraps, nothing clips) at any
//! scale from 100 % to 200 %+ and with "Make text bigger".

use crate::geometry::PixelRect;

/// The DPI at which one DIP equals one physical pixel.
pub const BASE_DPI: u32 = 96;

/// Outer margin around the dialog content.
pub const MARGIN_DIP: i32 = 16;
/// Vertical gap between rows (message, fields, status line).
pub const ROW_GAP_DIP: i32 = 8;
/// Gap between the last content row and the button row.
pub const BUTTON_ROW_GAP_DIP: i32 = 16;
/// Horizontal gap between a field label and its edit box.
pub const LABEL_GAP_DIP: i32 = 8;
/// Horizontal gap between adjacent buttons.
pub const BUTTON_GAP_DIP: i32 = 8;
/// Minimum horizontal gap between the left and right button groups ([`ButtonAlign::FirstLeft`]).
pub const BUTTON_GROUP_GAP_DIP: i32 = 24;
/// Minimum width of an edit box.
pub const MIN_EDIT_WIDTH_DIP: i32 = 120;
/// Minimum push-button size (Windows dialog guidelines: 75×23 DLU-ish; we use 80×28 DIP).
pub const MIN_BUTTON_WIDTH_DIP: i32 = 80;
pub const MIN_BUTTON_HEIGHT_DIP: i32 = 28;
/// Horizontal padding added to a button's text width (both sides together).
pub const BUTTON_TEXT_PAD_DIP: i32 = 24;
/// Vertical padding added to the font line height for buttons and edit boxes.
pub const BUTTON_VPAD_DIP: i32 = 12;
pub const EDIT_VPAD_DIP: i32 = 10;
/// Horizontal text padding inside edit boxes (each side, DIP).
pub const EDIT_HPAD_DIP: i32 = 4;

/// Scales `dip` to physical pixels at `dpi` (MulDiv rounding: half away from zero).
pub fn scale(dip: i32, dpi: u32) -> i32 {
    let num = i64::from(dip) * i64::from(dpi.max(1));
    let den = i64::from(BASE_DPI);
    let v = if num >= 0 { (num + den / 2) / den } else { (num - den / 2) / den };
    v.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

/// Horizontal placement of the button row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonAlign {
    /// All buttons right-aligned (Windows convention).
    Right,
    /// The first button on the left edge, the rest right-aligned (the Mac Keep/Go Back order:
    /// "Go Back" left / Esc, "Keep Arrangement" right / Return).
    FirstLeft,
}

/// Structure of a dialog: which control ids go where. Rows are stacked top to bottom:
/// message, fields, status line, buttons.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormSpec {
    /// Minimum content width (client width minus both margins) in DIP.
    pub min_content_width_dip: i32,
    /// Multi-line wrapping text at the top.
    pub message: Option<usize>,
    /// `(label id, edit id)` rows.
    pub fields: Vec<(usize, usize)>,
    /// Wrapping status/error text below the fields (space is always reserved).
    pub status: Option<usize>,
    /// Buttons, left to right.
    pub buttons: Vec<usize>,
    pub align: ButtonAlign,
}

/// Text measurements at the layout DPI (physical pixels), supplied by the platform.
pub struct FormMeasure<'a> {
    pub dpi: u32,
    /// Height of one line of the dialog font.
    pub line_height: i32,
    /// Widest field label text.
    pub label_width: i32,
    /// Text width of each button in [`FormSpec::buttons`] order.
    pub button_text_widths: &'a [i32],
    /// Height of the wrapped message text at a given width.
    pub message_height: &'a dyn Fn(i32) -> i32,
    /// Height of the wrapped status text at a given width (its longest possible content).
    pub status_height: &'a dyn Fn(i32) -> i32,
}

/// Computed client-area layout in physical pixels.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormLayout {
    pub client_width: i32,
    pub client_height: i32,
    pub items: Vec<(usize, PixelRect)>,
}

impl FormLayout {
    pub fn rect(&self, id: usize) -> Option<PixelRect> {
        self.items.iter().find(|(i, _)| *i == id).map(|(_, r)| *r)
    }
}

/// Lays out `spec` at `m.dpi`.
pub fn layout_form(spec: &FormSpec, m: &FormMeasure<'_>) -> FormLayout {
    let s = |dip: i32| scale(dip, m.dpi);
    let line = m.line_height.max(1);
    let margin = s(MARGIN_DIP);
    let row_gap = s(ROW_GAP_DIP);
    let edit_h = (line + s(EDIT_VPAD_DIP)).max(s(24));
    let button_h = (line + s(BUTTON_VPAD_DIP)).max(s(MIN_BUTTON_HEIGHT_DIP));
    let button_ws: Vec<i32> = spec
        .buttons
        .iter()
        .enumerate()
        .map(|(i, _)| {
            let text = m.button_text_widths.get(i).copied().unwrap_or(0).max(0);
            (text + s(BUTTON_TEXT_PAD_DIP)).max(s(MIN_BUTTON_WIDTH_DIP))
        })
        .collect();
    let n = button_ws.len() as i32;
    let mut buttons_w: i32 = button_ws.iter().sum::<i32>() + (n - 1).max(0) * s(BUTTON_GAP_DIP);
    if spec.align == ButtonAlign::FirstLeft && n > 1 {
        buttons_w += s(BUTTON_GROUP_GAP_DIP) - s(BUTTON_GAP_DIP);
    }
    let label_w = if spec.fields.is_empty() { 0 } else { m.label_width.max(0) };
    let fields_w =
        if spec.fields.is_empty() { 0 } else { label_w + s(LABEL_GAP_DIP) + s(MIN_EDIT_WIDTH_DIP) };
    let content_w = s(spec.min_content_width_dip).max(fields_w).max(buttons_w).max(1);

    let mut items = Vec::new();
    let mut y = margin;
    let mut rows = 0;
    let mut next_row = |y: &mut i32, h: i32| {
        if rows > 0 {
            *y += row_gap;
        }
        rows += 1;
        let top = *y;
        *y += h;
        top
    };
    if let Some(id) = spec.message {
        let h = (m.message_height)(content_w).max(line);
        let top = next_row(&mut y, h);
        items.push((id, PixelRect::new(margin, top, content_w, h)));
    }
    for &(label_id, edit_id) in &spec.fields {
        let top = next_row(&mut y, edit_h);
        let edit_x = margin + label_w + s(LABEL_GAP_DIP);
        items.push((label_id, PixelRect::new(margin, top + (edit_h - line) / 2, label_w, line)));
        items.push((edit_id, PixelRect::new(edit_x, top, margin + content_w - edit_x, edit_h)));
    }
    if let Some(id) = spec.status {
        let h = (m.status_height)(content_w).max(line);
        let top = next_row(&mut y, h);
        items.push((id, PixelRect::new(margin, top, content_w, h)));
    }
    if !spec.buttons.is_empty() {
        if rows > 0 {
            y += s(BUTTON_ROW_GAP_DIP);
        }
        let right = margin + content_w;
        let mut x = right;
        for (i, &id) in spec.buttons.iter().enumerate().rev() {
            let w = button_ws[i];
            let bx = if i == 0 && spec.align == ButtonAlign::FirstLeft && n > 1 { margin } else { x - w };
            items.push((id, PixelRect::new(bx, y, w, button_h)));
            x = bx - s(BUTTON_GAP_DIP);
        }
        y += button_h;
    }
    FormLayout { client_width: content_w + 2 * margin, client_height: y + margin, items }
}

/// Centres a `width × height` window in `work` (a monitor work area). A window larger than the
/// work area is pinned to its top-left so the caption stays reachable.
pub fn center_in(work: PixelRect, width: i32, height: i32) -> PixelRect {
    let x = work.x + ((work.width - width) / 2).max(0);
    let y = work.y + ((work.height - height) / 2).max(0);
    PixelRect::new(x, y, width, height)
}

/// Control id that should receive initial keyboard focus when a dialog opens: the first edit box
/// for forms with fields (Custom size, Zone rect), else the default push button (Keep Arrangement,
/// Keep Editing), else the first button.
pub fn initial_focus_control(spec: &FormSpec, default_button: Option<usize>) -> Option<usize> {
    if let Some(&(_, edit_id)) = spec.fields.first() {
        return Some(edit_id);
    }
    if let Some(id) = default_button {
        if spec.buttons.contains(&id) {
            return Some(id);
        }
    }
    spec.buttons.first().copied()
}

/// Formatting rectangle (`EM_SETRECT`) that vertically centres a `line_height`-pixel line inside
/// an edit control's `client_width × client_height` client area, with `h_pad` horizontal padding
/// on each side.
pub fn edit_text_rect(client_width: i32, client_height: i32, line_height: i32, h_pad: i32) -> PixelRect {
    let cw = client_width.max(1);
    let ch = client_height.max(1);
    let pad = h_pad.max(0).min(cw / 4);
    let top = ((ch - line_height.max(1)) / 2).max(0);
    PixelRect::new(pad, top, (cw - 2 * pad).max(1), (ch - top).max(1))
}

/// Dialogs that `newborg-win-utils.exe --show-dialog <kind>` opens standalone (dev only).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DevDialog {
    Keep,
    Custom,
    Discard,
    ZoneRect,
}

impl DevDialog {
    pub const ALL: [DevDialog; 4] =
        [DevDialog::Keep, DevDialog::Custom, DevDialog::Discard, DevDialog::ZoneRect];

    pub fn name(self) -> &'static str {
        match self {
            DevDialog::Keep => "keep",
            DevDialog::Custom => "custom",
            DevDialog::Discard => "discard",
            DevDialog::ZoneRect => "zonerect",
        }
    }

    pub fn parse(s: &str) -> Option<DevDialog> {
        DevDialog::ALL.into_iter().find(|d| d.name().eq_ignore_ascii_case(s.trim()))
    }
}

/// Parses `--show-dialog <keep|custom|discard|zonerect>`: `None` when the flag is absent,
/// `Some(Err(usage))` when the kind is missing or unknown.
pub fn parse_show_dialog_arg(args: &[String]) -> Option<Result<DevDialog, String>> {
    let pos = args.iter().position(|a| a == "--show-dialog")?;
    let usage = || {
        let names: Vec<&str> = DevDialog::ALL.iter().map(|d| d.name()).collect();
        format!("usage: --show-dialog <{}>", names.join("|"))
    };
    Some(args.get(pos + 1).and_then(|k| DevDialog::parse(k)).ok_or_else(usage))
}

/// Dev-only environment variable read by `--show-dialog`: lays the dialog out at this DPI (e.g.
/// 96, 144, 192) instead of the monitor's, for screenshots of every scale on one screen.
pub const DIALOG_DPI_ENV: &str = "NEWBORG_DIALOG_DPI";

/// Accepted `NEWBORG_DIALOG_DPI` range (75 %–500 %).
pub const DIALOG_DPI_OVERRIDE_RANGE: std::ops::RangeInclusive<u32> = 72..=480;

/// Parses the value of [`DIALOG_DPI_ENV`]: unset or blank → `Ok(None)`; a whole number in
/// [`DIALOG_DPI_OVERRIDE_RANGE`] → `Ok(Some(dpi))`; anything else → `Err(message)`.
pub fn parse_dialog_dpi_override(raw: Option<&str>) -> Result<Option<u32>, String> {
    let Some(v) = raw.map(str::trim).filter(|v| !v.is_empty()) else {
        return Ok(None);
    };
    match v.parse::<u32>() {
        Ok(dpi) if DIALOG_DPI_OVERRIDE_RANGE.contains(&dpi) => Ok(Some(dpi)),
        _ => Err(format!(
            "{DIALOG_DPI_ENV}={v} is not a DPI between {} and {} (e.g. 96, 144, 192)",
            DIALOG_DPI_OVERRIDE_RANGE.start(),
            DIALOG_DPI_OVERRIDE_RANGE.end()
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn no_overlap(l: &FormLayout) {
        for (i, (ia, a)) in l.items.iter().enumerate() {
            assert!(a.width > 0 && a.height > 0, "{ia} empty: {a:?}");
            assert!(a.x >= 0 && a.y >= 0, "{ia} outside: {a:?}");
            assert!(a.x + a.width <= l.client_width, "{ia} clipped right: {a:?} in {}", l.client_width);
            assert!(a.y + a.height <= l.client_height, "{ia} clipped bottom: {a:?} in {}", l.client_height);
            for (ib, b) in l.items.iter().skip(i + 1) {
                let overlap = a.x < b.x + b.width
                    && b.x < a.x + a.width
                    && a.y < b.y + b.height
                    && b.y < a.y + a.height;
                assert!(!overlap, "{ia} {a:?} overlaps {ib} {b:?}");
            }
        }
    }

    fn keep_spec() -> FormSpec {
        FormSpec {
            min_content_width_dip: 368,
            message: Some(100),
            fields: vec![],
            status: None,
            buttons: vec![2, 1],
            align: ButtonAlign::FirstLeft,
        }
    }

    fn fields_spec() -> FormSpec {
        FormSpec {
            min_content_width_dip: 288,
            message: None,
            fields: vec![(200, 300), (201, 301)],
            status: Some(250),
            buttons: vec![1, 2],
            align: ButtonAlign::Right,
        }
    }

    /// Text that scales linearly with DPI like a real font (12 px line, ~6.5 px/char at 96 dpi).
    fn measure_at(dpi: u32, chars: &[usize]) -> (i32, Vec<i32>) {
        let line = scale(16, dpi);
        let widths = chars.iter().map(|&c| scale((c as i32 * 13) / 2, dpi)).collect();
        (line, widths)
    }

    #[test]
    fn scale_rounds_like_muldiv() {
        assert_eq!(scale(16, 96), 16);
        assert_eq!(scale(16, 144), 24);
        assert_eq!(scale(16, 192), 32);
        assert_eq!(scale(15, 120), 19); // 18.75 -> 19
        assert_eq!(scale(1, 144), 2); // 1.5 -> 2 (half away from zero)
        assert_eq!(scale(-1, 144), -2);
        assert_eq!(scale(10, 0), 0); // dpi 0 treated as 1
    }

    #[test]
    fn keep_dialog_fits_text_and_buttons_at_all_scales() {
        for dpi in [96, 120, 144, 168, 192, 288] {
            let (line, bw) = measure_at(dpi, &[7, 16]);
            let msg_text_w = scale(500, dpi); // long heading: must wrap
            let msg = move |w: i32| line * 2 * ((msg_text_w + w - 1) / w).max(1);
            let status = |_w: i32| 0;
            let m = FormMeasure {
                dpi,
                line_height: line,
                label_width: 0,
                button_text_widths: &bw,
                message_height: &msg,
                status_height: &status,
            };
            let l = layout_form(&keep_spec(), &m);
            no_overlap(&l);
            let go_back = l.rect(2).unwrap();
            let keep = l.rect(1).unwrap();
            let margin = scale(MARGIN_DIP, dpi);
            assert_eq!(go_back.x, margin, "Go Back on the left edge");
            assert_eq!(keep.x + keep.width, l.client_width - margin, "Keep on the right edge");
            assert!(keep.width >= bw[1] + scale(BUTTON_TEXT_PAD_DIP, dpi));
            let msg_rect = l.rect(100).unwrap();
            assert!(msg_rect.height >= msg(msg_rect.width), "message clipped at {dpi}");
            assert!(go_back.y >= msg_rect.y + msg_rect.height);
        }
    }

    #[test]
    fn layout_scales_proportionally_with_dpi() {
        let at = |dpi: u32| {
            let (line, bw) = measure_at(dpi, &[5, 6]);
            let lw = scale(70, dpi);
            let msg = |_w: i32| 0;
            let status = move |_w: i32| line;
            let m = FormMeasure {
                dpi,
                line_height: line,
                label_width: lw,
                button_text_widths: &bw,
                message_height: &msg,
                status_height: &status,
            };
            layout_form(&fields_spec(), &m)
        };
        let l100 = at(96);
        let l200 = at(192);
        no_overlap(&l100);
        no_overlap(&l200);
        assert_eq!(l200.client_width, l100.client_width * 2);
        assert_eq!(l200.client_height, l100.client_height * 2);
        let l150 = at(144);
        no_overlap(&l150);
        assert!((l150.client_width - l100.client_width * 3 / 2).abs() <= 2);
    }

    #[test]
    fn fields_dialog_rows_and_right_aligned_buttons() {
        let dpi = 96;
        let (line, bw) = measure_at(dpi, &[5, 6]);
        let msg = |_w: i32| 0;
        // Status text wraps to two lines in the minimum width.
        let status = move |w: i32| if w < 400 { line * 2 } else { line };
        let m = FormMeasure {
            dpi,
            line_height: line,
            label_width: 72,
            button_text_widths: &bw,
            message_height: &msg,
            status_height: &status,
        };
        let l = layout_form(&fields_spec(), &m);
        no_overlap(&l);
        let (e0, e1) = (l.rect(300).unwrap(), l.rect(301).unwrap());
        assert_eq!(e0.x, e1.x);
        assert_eq!(e0.x, MARGIN_DIP + 72 + LABEL_GAP_DIP);
        assert!(e0.width >= MIN_EDIT_WIDTH_DIP);
        assert_eq!(e0.x + e0.width, l.client_width - MARGIN_DIP);
        // Labels are vertically centred on their edit box.
        let l0 = l.rect(200).unwrap();
        assert_eq!(l0.y + l0.height / 2, e0.y + e0.height / 2);
        assert_eq!(l.rect(250).unwrap().height, line * 2);
        let (apply, cancel) = (l.rect(1).unwrap(), l.rect(2).unwrap());
        assert!(apply.x + apply.width < cancel.x, "Apply left of Cancel");
        assert_eq!(cancel.x + cancel.width, l.client_width - MARGIN_DIP);
        assert_eq!(apply.width, MIN_BUTTON_WIDTH_DIP);
    }

    #[test]
    fn wide_content_grows_the_dialog() {
        let dpi = 96;
        let line = 16;
        let bw = [300, 280];
        let msg = |_w: i32| line;
        let status = |_w: i32| 0;
        let m = FormMeasure {
            dpi,
            line_height: line,
            label_width: 0,
            button_text_widths: &bw,
            message_height: &msg,
            status_height: &status,
        };
        let l = layout_form(&keep_spec(), &m);
        no_overlap(&l);
        let expected = (300 + BUTTON_TEXT_PAD_DIP) + (280 + BUTTON_TEXT_PAD_DIP) + BUTTON_GROUP_GAP_DIP;
        assert_eq!(l.client_width, expected + 2 * MARGIN_DIP);
    }

    #[test]
    fn center_in_work_area() {
        let work = PixelRect::new(1920, 40, 2560, 1400);
        assert_eq!(center_in(work, 400, 200), PixelRect::new(1920 + 1080, 40 + 600, 400, 200));
        assert_eq!(center_in(work, 3000, 2000), PixelRect::new(1920, 40, 3000, 2000));
    }

    #[test]
    fn show_dialog_arg() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(parse_show_dialog_arg(&a(&["--perf-probe"])), None);
        assert_eq!(parse_show_dialog_arg(&a(&["--show-dialog", "keep"])), Some(Ok(DevDialog::Keep)));
        assert_eq!(parse_show_dialog_arg(&a(&["--show-dialog", "Custom"])), Some(Ok(DevDialog::Custom)));
        assert_eq!(parse_show_dialog_arg(&a(&["--show-dialog", "discard"])), Some(Ok(DevDialog::Discard)));
        assert_eq!(parse_show_dialog_arg(&a(&["--show-dialog", "zonerect"])), Some(Ok(DevDialog::ZoneRect)));
        let err = parse_show_dialog_arg(&a(&["--show-dialog"])).unwrap().unwrap_err();
        assert!(err.contains("keep|custom|discard|zonerect"), "{err}");
        assert!(parse_show_dialog_arg(&a(&["--show-dialog", "nope"])).unwrap().is_err());
    }

    #[test]
    fn initial_focus_and_centered_edit_rect() {
        // Button-only dialog (Keep/Go Back, Discard): default button gets focus.
        assert_eq!(initial_focus_control(&keep_spec(), Some(1)), Some(1));
        // Unknown default falls back to the first button.
        assert_eq!(initial_focus_control(&keep_spec(), Some(99)), Some(2));
        // Form with fields (Custom size, Zone rect): first edit box gets focus over default button.
        assert_eq!(initial_focus_control(&fields_spec(), Some(1)), Some(300));
        let empty = FormSpec {
            min_content_width_dip: 100,
            message: None,
            fields: vec![],
            status: None,
            buttons: vec![],
            align: ButtonAlign::Right,
        };
        assert_eq!(initial_focus_control(&empty, None), None);

        // 100 % DPI: 21 px client height, 15 px font -> top = 3 px (3 px top, 3 px bottom).
        assert_eq!(edit_text_rect(120, 21, 15, 4), PixelRect::new(4, 3, 112, 18));
        // 200 % DPI: 46 px client height, 30 px font -> top = 8 px (8 px top, 8 px bottom).
        assert_eq!(edit_text_rect(240, 46, 30, 8), PixelRect::new(8, 8, 224, 38));
        // Font taller than client area never produces negative offsets or zero sizes.
        assert_eq!(edit_text_rect(10, 12, 20, 4), PixelRect::new(2, 0, 6, 12));
        assert_eq!(edit_text_rect(0, 0, 0, -5), PixelRect::new(0, 0, 1, 1));
    }

    #[test]
    fn dialog_dpi_override_env() {
        assert_eq!(parse_dialog_dpi_override(None), Ok(None));
        assert_eq!(parse_dialog_dpi_override(Some("  ")), Ok(None));
        assert_eq!(parse_dialog_dpi_override(Some("96")), Ok(Some(96)));
        assert_eq!(parse_dialog_dpi_override(Some(" 144 ")), Ok(Some(144)));
        assert_eq!(parse_dialog_dpi_override(Some("192")), Ok(Some(192)));
        assert_eq!(parse_dialog_dpi_override(Some("72")), Ok(Some(72)));
        assert_eq!(parse_dialog_dpi_override(Some("480")), Ok(Some(480)));
        for bad in ["0", "71", "481", "150%", "1.5", "-96", "abc"] {
            let err = parse_dialog_dpi_override(Some(bad)).unwrap_err();
            assert!(err.starts_with("NEWBORG_DIALOG_DPI="), "{err}");
        }
    }
}
