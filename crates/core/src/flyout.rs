//! Pure logic for the tray flyout (`newborg-settings.exe --flyout`): tab persistence, anchor
//! positioning relative to the tray icon / taskbar edge / work area, CLI argument parsing,
//! target-window state serialization, Mac-worded status helpers, and 2×2 Duo arrangement diagrams.

use crate::duo::{Arrangement, DuoConnection};
use crate::features::Module;
use crate::geometry::{scale_px, PixelPoint, PixelRect};
use crate::raster::{Canvas, Color};
use serde::{Deserialize, Serialize};

/// Logical width of the flyout in DIPs (matches Mac popover 380 pt).
pub const FLYOUT_WIDTH_DIP: f64 = 380.0;
/// Preferred logical height of the flyout in DIPs (clamped to screen work area; includes space
/// for the reserved custom-size validation hint row so it never clips).
pub const FLYOUT_PREFERRED_HEIGHT_DIP: f64 = 688.0;
/// Minimum logical height of the flyout in DIPs.
pub const FLYOUT_MIN_HEIGHT_DIP: f64 = 320.0;
/// Preferred logical client size of the Settings window in DIPs.
pub const SETTINGS_PREFERRED_SIZE_DIP: (f64, f64) = (920.0, 660.0);
/// Minimum logical client size of the Settings window in DIPs.
pub const SETTINGS_MIN_SIZE_DIP: (f64, f64) = (680.0, 500.0);
/// Margin from the taskbar / screen edge in logical DIPs.
pub const FLYOUT_MARGIN_DIP: i32 = 12;

/// Target window card empty state (Mac `ScreenshotPanel.swift`).
pub const NO_WINDOW_TITLE: &str = "No window selected";
pub const NO_WINDOW_SUBTITLE: &str = "Click a window, then come back here";
pub const COPY_SCREENSHOT_LABEL: &str = "Copy Window Screenshot";
pub const CAPTURING_LABEL: &str = "Capturing…";

/// State file written by the tray on flyout open and after flyout-triggered actions. It holds
/// only a sequence number and the action status text; the target window's title, app name and
/// icon are never written to disk (the flyout reads them live from `--target-hwnd`).
pub const FLYOUT_STATE_FILE: &str = "flyout-state.json";
/// Target window icon file written by earlier builds; the tray deletes it if it still exists.
pub const LEGACY_FLYOUT_ICON_FILE: &str = "flyout-target-icon.png";

/// The three tabs of the tray flyout (Mac `PopoverTab`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FlyoutTab {
    #[default]
    Screenshot,
    Snap,
    Displays,
}

impl FlyoutTab {
    pub const ALL: [FlyoutTab; 3] = [Self::Screenshot, Self::Snap, Self::Displays];

    pub fn title(self) -> &'static str {
        match self {
            Self::Screenshot => "Screenshot",
            Self::Snap => "Snap",
            Self::Displays => "Displays",
        }
    }

    pub fn module(self) -> Module {
        match self {
            Self::Screenshot => Module::Screenshot,
            Self::Snap => Module::Snap,
            Self::Displays => Module::Displays,
        }
    }

    pub fn disabled_heading(self) -> String {
        format!("{} is off", self.title())
    }
}

/// Which edge of the monitor hosts the Windows taskbar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskbarEdge {
    Bottom,
    Top,
    Left,
    Right,
}

/// Detects the taskbar edge on a monitor from its full `bounds` and `work` area (and optional
/// `icon_rect` when auto-hide taskbar leaves `work == bounds`).
pub fn detect_taskbar_edge(
    bounds: &PixelRect,
    work: &PixelRect,
    icon_rect: Option<&PixelRect>,
) -> TaskbarEdge {
    let bottom = (bounds.max_y() - work.max_y()).max(0);
    let top = (work.y - bounds.y).max(0);
    let left = (work.x - bounds.x).max(0);
    let right = (bounds.max_x() - work.max_x()).max(0);
    let max_gap = bottom.max(top).max(left).max(right);
    if max_gap > 0 {
        if bottom == max_gap {
            return TaskbarEdge::Bottom;
        }
        if top == max_gap {
            return TaskbarEdge::Top;
        }
        if right == max_gap {
            return TaskbarEdge::Right;
        }
        return TaskbarEdge::Left;
    }
    // Auto-hide taskbar: infer from icon_rect proximity to monitor edges, else default Bottom.
    if let Some(ir) = icon_rect {
        let cx = ir.x + ir.width / 2;
        let cy = ir.y + ir.height / 2;
        let d_bottom = (bounds.max_y() - cy).abs();
        let d_top = (cy - bounds.y).abs();
        let d_left = (cx - bounds.x).abs();
        let d_right = (bounds.max_x() - cx).abs();
        let best = d_bottom.min(d_top).min(d_left).min(d_right);
        if best == d_bottom {
            return TaskbarEdge::Bottom;
        }
        if best == d_top {
            return TaskbarEdge::Top;
        }
        if best == d_right {
            return TaskbarEdge::Right;
        }
        return TaskbarEdge::Left;
    }
    TaskbarEdge::Bottom
}

/// Computes the physical-pixel flyout rectangle anchored near `icon_rect` (or the taskbar corner
/// when `icon_rect` is absent), respecting `work` area and `TaskbarEdge`.
pub fn anchor_flyout(
    icon_rect: Option<PixelRect>,
    monitor_bounds: PixelRect,
    work: PixelRect,
    flyout_size_px: (i32, i32),
    margin_px: i32,
) -> PixelRect {
    let margin = margin_px.max(0);
    let w = flyout_size_px.0.max(1).min(work.width.max(1));
    let h = flyout_size_px.1.max(1).min(work.height.max(1));
    let edge = detect_taskbar_edge(&monitor_bounds, &work, icon_rect.as_ref());

    let raw_x = match edge {
        TaskbarEdge::Bottom | TaskbarEdge::Top => match icon_rect {
            Some(ir) if ir.is_positive() => ir.x + ir.width / 2 - w / 2,
            _ => work.max_x() - w - margin,
        },
        TaskbarEdge::Right => work.max_x() - w - margin,
        TaskbarEdge::Left => work.x + margin,
    };

    let raw_y = match edge {
        TaskbarEdge::Bottom => work.max_y() - h - margin,
        TaskbarEdge::Top => work.y + margin,
        TaskbarEdge::Left | TaskbarEdge::Right => match icon_rect {
            Some(ir) if ir.is_positive() => ir.y + ir.height / 2 - h / 2,
            _ => work.max_y() - h - margin,
        },
    };

    let min_x = work.x + margin;
    let max_x = work.max_x() - w - margin;
    let x = if min_x <= max_x { raw_x.clamp(min_x, max_x) } else { work.x + (work.width - w) / 2 };

    let min_y = work.y + margin;
    let max_y = work.max_y() - h - margin;
    let y = if min_y <= max_y { raw_y.clamp(min_y, max_y) } else { work.y + (work.height - h) / 2 };

    PixelRect::new(x, y, w, h)
}

/// Computes the logical flyout height in DIPs that fits inside the monitor's work area.
pub fn flyout_height_dip(work_height_px: i32, scale_percent: u32) -> f64 {
    let scale = f64::from(scale_percent.max(100)) / 100.0;
    let avail_dip = (f64::from(work_height_px.max(1)) / scale - f64::from(FLYOUT_MARGIN_DIP * 2)).max(240.0);
    FLYOUT_PREFERRED_HEIGHT_DIP.min(avail_dip).max(FLYOUT_MIN_HEIGHT_DIP.min(avail_dip))
}

/// Computes the physical-pixel flyout size for a given monitor scale and work-area height.
pub fn flyout_size_px(work_height_px: i32, scale_percent: u32) -> (i32, i32) {
    let h_dip = flyout_height_dip(work_height_px, scale_percent);
    (scale_px(FLYOUT_WIDTH_DIP.round() as i32, scale_percent), scale_px(h_dip.round() as i32, scale_percent))
}

/// Clamps a window's outer physical-pixel rectangle so it fits completely inside `work` (preventing
/// cascaded windows from extending below the taskbar or off-screen at high DPI scales).
pub fn clamp_window_to_work_area(rect: PixelRect, work: PixelRect) -> PixelRect {
    let w = rect.width.min(work.width).max(1);
    let h = rect.height.min(work.height).max(1);
    let max_x = work.max_x() - w;
    let max_y = work.max_y() - h;
    let x = if work.x <= max_x { rect.x.clamp(work.x, max_x) } else { work.x };
    let y = if work.y <= max_y { rect.y.clamp(work.y, max_y) } else { work.y };
    PixelRect::new(x, y, w, h)
}

/// Computes the initial Settings window client size in DIPs that fits inside `work_px` at
/// `scale_percent` (leaving room for titlebar/frame chrome so the window never overflows at 200%).
pub fn settings_initial_client_dip(work_px: PixelRect, scale_percent: u32) -> (f64, f64) {
    let scale = f64::from(scale_percent.max(100)) / 100.0;
    let max_w = (f64::from(work_px.width.max(1)) / scale - 24.0).max(320.0);
    let max_h = (f64::from(work_px.height.max(1)) / scale - 48.0).max(320.0);
    let w = SETTINGS_PREFERRED_SIZE_DIP.0.min(max_w);
    let h = SETTINGS_PREFERRED_SIZE_DIP.1.min(max_h);
    (w, h)
}

/// Label shown in Settings › General › Theme, reflecting any `--theme` dev override.
pub fn theme_row_label(system_light: bool, override_theme: Option<ThemeOverride>) -> &'static str {
    match override_theme {
        Some(ThemeOverride::Light) => "Light (override)",
        Some(ThemeOverride::Dark) => "Dark (override)",
        None if system_light => "Light (follows Windows)",
        None => "Dark (follows Windows)",
    }
}

/// Picks which monitor should anchor the flyout: the one containing `icon_rect` (if valid),
/// else the one containing `cursor` (if provided), else primary, else first.
pub fn pick_flyout_monitor_index(
    monitors: &[(PixelRect, bool)],
    icon_rect: Option<PixelRect>,
    cursor: Option<PixelPoint>,
) -> Option<usize> {
    if let Some(ir) = icon_rect.filter(PixelRect::is_positive) {
        let center = PixelPoint::new(ir.x + ir.width / 2, ir.y + ir.height / 2);
        if let Some(idx) = monitors.iter().position(|(b, _)| b.contains_point(center)) {
            return Some(idx);
        }
    }
    if let Some(pt) = cursor {
        if let Some(idx) = monitors.iter().position(|(b, _)| b.contains_point(pt)) {
            return Some(idx);
        }
    }
    monitors.iter().position(|(_, primary)| *primary).or_else(|| (!monitors.is_empty()).then_some(0))
}

/// Metadata for the tracked target window displayed in the flyout Screenshot tab.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetWindowInfo {
    pub hwnd: u64,
    pub app_name: String,
    pub title: String,
    pub width: i32,
    pub height: i32,
    #[serde(default)]
    pub has_icon: bool,
}

impl TargetWindowInfo {
    pub fn size_label(&self) -> String {
        format!("{} × {} px", self.width, self.height)
    }

    pub fn display_title(&self) -> &str {
        if self.title.trim().is_empty() {
            &self.app_name
        } else {
            &self.title
        }
    }
}

/// Shared state file written by the tray for the flyout (`flyout-state.json`): a sequence number
/// the flyout uses to notice action results, and the status text of the last action. Window
/// metadata is deliberately not part of it (older files with a `target` entry still parse; the
/// entry is ignored and dropped on the next write).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct FlyoutStateFile {
    pub seq: u64,
    pub last_message: Option<String>,
}

impl FlyoutStateFile {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        serde_json::from_slice(bytes).ok()
    }
}

/// Snap popover tab: "How to snap" instruction text (Mac `SnapPanel`).
pub fn how_to_snap_text(modifier_label: &str) -> String {
    format!("Drag a window and hold {modifier_label}. Drop it on a zone — or on the line between zones to fill both.")
}

/// Snap popover tab: inactive screens footer text (Mac `SnapPanel`).
pub fn inactive_screens_note(count: usize) -> Option<String> {
    match count {
        0 => None,
        1 => Some("1 saved screen isn’t connected — see Settings › Snap.".into()),
        n => Some(format!("{n} saved screens aren’t connected — see Settings › Snap.")),
    }
}

/// Duo connection badge kind & text (gap row #40, Mac `DisplaysPanel.connectionBadge`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DuoBadgeKind {
    Connected,
    OneScreen,
    Unsure,
    NotConnected,
}

impl DuoBadgeKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Connected => "Connected",
            Self::OneScreen => "One screen",
            Self::Unsure => "Unsure",
            Self::NotConnected => "Not connected",
        }
    }
}

pub fn duo_badge(conn: &DuoConnection) -> DuoBadgeKind {
    match conn {
        DuoConnection::Both(_, _) => DuoBadgeKind::Connected,
        DuoConnection::UpperOnly(_) | DuoConnection::LowerOnly(_) => DuoBadgeKind::OneScreen,
        DuoConnection::Ambiguous => DuoBadgeKind::Unsure,
        DuoConnection::NotEnrolled | DuoConnection::Absent => DuoBadgeKind::NotConnected,
    }
}

/// Duo connection status text (gap row #40, Mac `DisplaysPanel.connectionText`).
pub fn duo_connection_text(conn: &DuoConnection, remembered: Option<Arrangement>) -> String {
    match conn {
        DuoConnection::NotEnrolled => {
            "Tell Newborg which screen is the upper one once, then switch arrangements with one click.".into()
        }
        DuoConnection::Absent => "Duo isn’t connected.".into(),
        DuoConnection::UpperOnly(_) => "Upper screen connected.".into(),
        DuoConnection::LowerOnly(_) => "Lower screen connected.".into(),
        DuoConnection::Both(_, _) => match remembered {
            Some(arr) => format!("Both screens connected · last used {}", arr.title()),
            None => "Both screens connected.".into(),
        },
        DuoConnection::Ambiguous => {
            "The two screens report the same identity. Choose an arrangement yourself; Newborg won’t guess."
                .into()
        }
    }
}

/// Availability of one arrangement tile given the current `DuoConnection` (gap row #39).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ArrangementTileState {
    pub enabled: bool,
    /// Optional short reason when disabled because the mode isn't supported for the current state.
    pub disabled_reason: Option<&'static str>,
}

pub fn arrangement_tile_state(conn: &DuoConnection, arr: Arrangement) -> ArrangementTileState {
    match conn {
        DuoConnection::Both(_, _) => ArrangementTileState { enabled: true, disabled_reason: None },
        DuoConnection::UpperOnly(_) => match arr {
            Arrangement::Left | Arrangement::Right | Arrangement::TopStrip => {
                ArrangementTileState { enabled: true, disabled_reason: None }
            }
            Arrangement::Tent => {
                ArrangementTileState { enabled: false, disabled_reason: Some("Needs both screens") }
            }
        },
        DuoConnection::LowerOnly(_) => match arr {
            Arrangement::Left | Arrangement::Right => {
                ArrangementTileState { enabled: true, disabled_reason: None }
            }
            Arrangement::Tent => {
                ArrangementTileState { enabled: false, disabled_reason: Some("Needs both screens") }
            }
            Arrangement::TopStrip => {
                ArrangementTileState { enabled: false, disabled_reason: Some("Needs the upper screen") }
            }
        },
        DuoConnection::NotEnrolled | DuoConnection::Absent | DuoConnection::Ambiguous => {
            ArrangementTileState { enabled: false, disabled_reason: None }
        }
    }
}

/// Renders a crisp schematic diagram for a Duo arrangement tile (Mac `ArrangementDiagram`):
/// main PC screen in neutral ink and Duo screens in accent colour.
pub fn render_arrangement_diagram(
    arr: Arrangement,
    accent: Color,
    dark_theme: bool,
    out_w: i32,
    out_h: i32,
) -> Canvas {
    let mut c = Canvas::new(out_w.max(1), out_h.max(1));
    let scale = (f64::from(out_w) / 80.0).min(f64::from(out_h) / 44.0).max(0.5);
    let px = |v: f64| (v * scale).round() as i32;
    let r = (2.5 * scale) as f32;
    let ink = if dark_theme { Color::WHITE } else { Color::BLACK };
    let main_color = ink.with_alpha(145);
    let duo_color = accent.with_alpha(235);
    let duo_back = accent.with_alpha(140);

    let (mw, mh) = (px(30.0), px(20.0));
    let (dw, dh) = (px(24.0), px(15.0));
    let gap = px(3.0).max(1);
    let vgap = px(2.0).max(1);

    match arr {
        Arrangement::Left => {
            let total_w = dw + gap + mw;
            let total_h = dh * 2 + vgap;
            let ox = (out_w - total_w) / 2;
            let oy = (out_h - total_h) / 2;
            c.fill_rounded_rect(&PixelRect::new(ox, oy, dw, dh), r, duo_color);
            c.fill_rounded_rect(&PixelRect::new(ox, oy + dh + vgap, dw, dh), r, duo_color);
            c.fill_rounded_rect(&PixelRect::new(ox + dw + gap, oy + total_h - mh, mw, mh), r, main_color);
        }
        Arrangement::Right => {
            let total_w = mw + gap + dw;
            let total_h = dh * 2 + vgap;
            let ox = (out_w - total_w) / 2;
            let oy = (out_h - total_h) / 2;
            c.fill_rounded_rect(&PixelRect::new(ox, oy + total_h - mh, mw, mh), r, main_color);
            c.fill_rounded_rect(&PixelRect::new(ox + mw + gap, oy, dw, dh), r, duo_color);
            c.fill_rounded_rect(&PixelRect::new(ox + mw + gap, oy + dh + vgap, dw, dh), r, duo_color);
        }
        Arrangement::Tent => {
            let off = px(4.0).max(2);
            let stack_w = dw + off;
            let stack_h = dh + off;
            let total_w = mw + px(6.0) + stack_w;
            let ox = (out_w - total_w) / 2;
            let my = (out_h - mh) / 2;
            let dy = (out_h - stack_h) / 2;
            c.fill_rounded_rect(&PixelRect::new(ox, my, mw, mh), r, main_color);
            c.fill_rounded_rect(&PixelRect::new(ox + mw + px(6.0), dy, dw, dh), r, duo_back);
            c.fill_rounded_rect(&PixelRect::new(ox + mw + px(6.0) + off, dy + off, dw, dh), r, duo_color);
        }
        Arrangement::TopStrip => {
            let sw = px(30.0);
            let sh = px(10.0);
            let total_h = sh + vgap + mh;
            let ox = (out_w - sw) / 2;
            let oy = (out_h - total_h) / 2;
            c.fill_rounded_rect(&PixelRect::new(ox, oy, sw, sh), r, duo_color);
            c.fill_rounded_rect(&PixelRect::new(ox, oy + sh + vgap, mw, mh), r, main_color);
        }
    }
    c
}

/// The five pages of the Settings window (navigation order), identified by the tags used for the
/// `--page <tag>` argument and `TrayCommand::OpenSettingsPage`. This is the single list of valid
/// tags: anything else is rejected before it reaches a command line.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SettingsPage {
    General,
    Screenshot,
    Snap,
    Displays,
    About,
}

impl SettingsPage {
    pub const ALL: [SettingsPage; 5] = [
        SettingsPage::General,
        SettingsPage::Screenshot,
        SettingsPage::Snap,
        SettingsPage::Displays,
        SettingsPage::About,
    ];

    pub fn tag(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Screenshot => "screenshot",
            Self::Snap => "snap",
            Self::Displays => "displays",
            Self::About => "about",
        }
    }

    /// The page with exactly this tag (case-sensitive), or `None`.
    pub fn from_tag(tag: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.tag() == tag)
    }
}

/// Optional CLI theme override for `newborg-settings.exe`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemeOverride {
    Light,
    Dark,
}

/// Parsed command-line options for `newborg-settings.exe`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SettingsLaunchArgs {
    pub flyout: bool,
    pub icon_rect: Option<PixelRect>,
    pub target_hwnd: Option<u64>,
    /// `--page <tag>`; unknown tags are ignored (`None`).
    pub page: Option<SettingsPage>,
    pub theme: Option<ThemeOverride>,
}

impl SettingsLaunchArgs {
    pub fn parse<S: AsRef<str>>(args: &[S]) -> Self {
        let mut out = Self::default();
        let mut i = 0;
        while i < args.len() {
            let a = args[i].as_ref();
            match a {
                "--flyout" => out.flyout = true,
                "--icon-rect" => {
                    if let Some(val) = args.get(i + 1) {
                        out.icon_rect = parse_icon_rect(val.as_ref());
                        i += 1;
                    }
                }
                "--target-hwnd" => {
                    if let Some(val) = args.get(i + 1) {
                        out.target_hwnd = val.as_ref().trim().parse::<u64>().ok().filter(|&v| v != 0);
                        i += 1;
                    }
                }
                "--page" => {
                    if let Some(val) = args.get(i + 1) {
                        out.page = SettingsPage::from_tag(val.as_ref());
                        i += 1;
                    }
                }
                "--theme" => {
                    if let Some(val) = args.get(i + 1) {
                        out.theme = match val.as_ref().to_ascii_lowercase().as_str() {
                            "light" => Some(ThemeOverride::Light),
                            "dark" => Some(ThemeOverride::Dark),
                            _ => None,
                        };
                        i += 1;
                    }
                }
                _ => {}
            }
            i += 1;
        }
        out
    }

    /// Formats the `--flyout` CLI arguments for spawning from the tray process.
    pub fn format_flyout_args(icon_rect: Option<PixelRect>, target_hwnd: Option<u64>) -> String {
        let mut parts = vec!["--flyout".to_string()];
        if let Some(r) = icon_rect.filter(PixelRect::is_positive) {
            parts.push(format!("--icon-rect {},{},{},{}", r.x, r.y, r.max_x(), r.max_y()));
        }
        if let Some(h) = target_hwnd.filter(|&v| v != 0) {
            parts.push(format!("--target-hwnd {h}"));
        }
        parts.join(" ")
    }
}

/// Parses `"left,top,right,bottom"` into a positive `PixelRect`.
pub fn parse_icon_rect(s: &str) -> Option<PixelRect> {
    let mut parts = s.split(',').map(|p| p.trim().parse::<i32>().ok());
    let l = parts.next()??;
    let t = parts.next()??;
    let r = parts.next()??;
    let b = parts.next()??;
    if parts.next().is_some() {
        return None;
    }
    let rect = PixelRect::new(l, t, r - l, b - t);
    rect.is_positive().then_some(rect)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::duo::{Endpoint, EndpointIdentity};

    fn ep(id: u32, name: &str) -> Endpoint {
        Endpoint {
            id,
            identity: EndpointIdentity { uuid: name.into(), vendor_id: 1, product_id: 2, serial: id },
            name: name.into(),
            is_reference: false,
            bounds: PixelRect::new(0, 0, 1920, 1080),
            mirror_of: None,
        }
    }

    #[test]
    fn taskbar_edge_detection() {
        let mon = PixelRect::new(0, 0, 1920, 1080);
        assert_eq!(detect_taskbar_edge(&mon, &PixelRect::new(0, 0, 1920, 1032), None), TaskbarEdge::Bottom);
        assert_eq!(detect_taskbar_edge(&mon, &PixelRect::new(0, 48, 1920, 1032), None), TaskbarEdge::Top);
        assert_eq!(detect_taskbar_edge(&mon, &PixelRect::new(64, 0, 1856, 1080), None), TaskbarEdge::Left);
        assert_eq!(detect_taskbar_edge(&mon, &PixelRect::new(0, 0, 1856, 1080), None), TaskbarEdge::Right);
        // Auto-hide taskbar (work == bounds): uses icon_rect proximity.
        let top_icon = PixelRect::new(1800, 4, 24, 24);
        assert_eq!(detect_taskbar_edge(&mon, &mon, Some(&top_icon)), TaskbarEdge::Top);
        assert_eq!(detect_taskbar_edge(&mon, &mon, None), TaskbarEdge::Bottom);
    }

    #[test]
    fn anchor_bottom_taskbar_centered_and_clamped() {
        let mon = PixelRect::new(0, 0, 1920, 1080);
        let work = PixelRect::new(0, 0, 1920, 1032);
        // Icon near right corner -> clamped to work.max_x() - w - margin.
        let icon = PixelRect::new(1820, 1040, 24, 32);
        let r = anchor_flyout(Some(icon), mon, work, (380, 560), 12);
        assert_eq!(r, PixelRect::new(1920 - 380 - 12, 1032 - 560 - 12, 380, 560));

        // Icon in middle -> centered horizontally over icon.
        let mid_icon = PixelRect::new(1000, 1040, 24, 32);
        let r = anchor_flyout(Some(mid_icon), mon, work, (380, 560), 12);
        assert_eq!(r, PixelRect::new(1012 - 190, 1032 - 560 - 12, 380, 560));

        // No icon rect -> right corner above taskbar.
        let r = anchor_flyout(None, mon, work, (380, 560), 12);
        assert_eq!(r, PixelRect::new(1920 - 380 - 12, 1032 - 560 - 12, 380, 560));
    }

    #[test]
    fn anchor_top_left_right_taskbars_and_negative_monitor() {
        // Top taskbar
        let mon = PixelRect::new(0, 0, 1920, 1080);
        let top_work = PixelRect::new(0, 48, 1920, 1032);
        let r = anchor_flyout(Some(PixelRect::new(1000, 8, 24, 32)), mon, top_work, (380, 500), 12);
        assert_eq!(r, PixelRect::new(1012 - 190, 48 + 12, 380, 500));

        // Left taskbar on secondary monitor at negative x
        let neg_mon = PixelRect::new(-1920, 0, 1920, 1080);
        let left_work = PixelRect::new(-1860, 0, 1860, 1080);
        let r = anchor_flyout(None, neg_mon, left_work, (380, 500), 12);
        assert_eq!(r, PixelRect::new(-1860 + 12, 1080 - 500 - 12, 380, 500));

        // Right taskbar
        let right_work = PixelRect::new(0, 0, 1860, 1080);
        let r = anchor_flyout(Some(PixelRect::new(1870, 500, 24, 24)), mon, right_work, (380, 500), 12);
        assert_eq!(r, PixelRect::new(1860 - 380 - 12, 512 - 250, 380, 500));

        // Small screen: flyout shrinks to work area and stays inside
        let tiny = PixelRect::new(0, 0, 300, 400);
        let r = anchor_flyout(None, tiny, tiny, (380, 560), 12);
        assert_eq!(r, PixelRect::new(0, 0, 300, 400));
    }

    #[test]
    fn flyout_sizing_respects_high_dpi_work_area() {
        // 1080p @ 200% -> 540 DIP tall, minus 24 = 516 DIP (fits without clipping).
        assert!((flyout_height_dip(1032, 200) - 492.0).abs() < 0.5);
        // 4K @ 150% -> plenty of room, caps at preferred height.
        assert_eq!(flyout_height_dip(2100, 150), FLYOUT_PREFERRED_HEIGHT_DIP);
        let (w, h) = flyout_size_px(1032, 150);
        assert_eq!(w, 570);
        assert!(h <= 1032);
    }

    #[test]
    fn monitor_selection_prefers_icon_then_cursor_then_primary() {
        let mons = [(PixelRect::new(0, 0, 1920, 1080), true), (PixelRect::new(1920, 0, 1920, 1080), false)];
        assert_eq!(pick_flyout_monitor_index(&mons, Some(PixelRect::new(3700, 1040, 24, 32)), None), Some(1));
        assert_eq!(pick_flyout_monitor_index(&mons, None, Some(PixelPoint::new(2000, 500))), Some(1));
        assert_eq!(pick_flyout_monitor_index(&mons, None, None), Some(0));
    }

    #[test]
    fn cli_args_and_icon_rect_round_trip() {
        let formatted =
            SettingsLaunchArgs::format_flyout_args(Some(PixelRect::new(1800, 1040, 24, 32)), Some(12345));
        let tokens: Vec<&str> = formatted.split_whitespace().collect();
        let parsed = SettingsLaunchArgs::parse(&tokens);
        assert!(parsed.flyout);
        assert_eq!(parsed.icon_rect, Some(PixelRect::new(1800, 1040, 24, 32)));
        assert_eq!(parsed.target_hwnd, Some(12345));

        let settings_args = SettingsLaunchArgs::parse(&["--page", "snap", "--theme", "dark"]);
        assert!(!settings_args.flyout);
        assert_eq!(settings_args.page, Some(SettingsPage::Snap));
        assert_eq!(SettingsLaunchArgs::parse(&["--page", "snap --flyout"]).page, None);
        assert_eq!(settings_args.theme, Some(ThemeOverride::Dark));

        assert_eq!(parse_icon_rect("10,20,10,20"), None); // zero size
        assert_eq!(parse_icon_rect("1,2,3"), None);
    }

    #[test]
    fn settings_page_tags_are_the_six_pages() {
        let tags: Vec<&str> = SettingsPage::ALL.iter().map(|p| p.tag()).collect();
        assert_eq!(tags, ["general", "screenshot", "snap", "displays", "about"]);
        // The removed Window Menu page (0.1.16): its old tag opens Settings on the default page.
        assert_eq!(SettingsPage::from_tag("window_menu"), None);
        for p in SettingsPage::ALL {
            assert_eq!(SettingsPage::from_tag(p.tag()), Some(p));
        }
        for bad in ["", "Snap", " snap", "snap ", "snap --flyout", "snap\"x", "../about", "window-menu"] {
            assert_eq!(SettingsPage::from_tag(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn tab_wording_and_duo_status_texts() {
        assert_eq!(FlyoutTab::Screenshot.disabled_heading(), "Screenshot is off");
        assert_eq!(FlyoutTab::Snap.disabled_heading(), "Snap is off");
        assert_eq!(FlyoutTab::Displays.disabled_heading(), "Displays is off");
        assert_eq!(
            how_to_snap_text("Shift"),
            "Drag a window and hold Shift. Drop it on a zone — or on the line between zones to fill both."
        );
        assert_eq!(inactive_screens_note(0), None);
        assert_eq!(
            inactive_screens_note(1).as_deref(),
            Some("1 saved screen isn’t connected — see Settings › Snap.")
        );
        assert_eq!(
            inactive_screens_note(3).as_deref(),
            Some("3 saved screens aren’t connected — see Settings › Snap.")
        );

        let u = ep(1, "Upper");
        let l = ep(2, "Lower");
        assert_eq!(duo_badge(&DuoConnection::NotEnrolled).label(), "Not connected");
        assert_eq!(duo_badge(&DuoConnection::Absent).label(), "Not connected");
        assert_eq!(duo_badge(&DuoConnection::UpperOnly(u.clone())).label(), "One screen");
        assert_eq!(duo_badge(&DuoConnection::LowerOnly(l.clone())).label(), "One screen");
        assert_eq!(duo_badge(&DuoConnection::Ambiguous).label(), "Unsure");
        assert_eq!(duo_badge(&DuoConnection::Both(u.clone(), l.clone())).label(), "Connected");

        assert_eq!(
            duo_connection_text(&DuoConnection::Both(u.clone(), l.clone()), Some(Arrangement::Left)),
            "Both screens connected · last used Left"
        );
        assert_eq!(
            duo_connection_text(&DuoConnection::Both(u.clone(), l.clone()), None),
            "Both screens connected."
        );
        assert_eq!(
            duo_connection_text(&DuoConnection::UpperOnly(u.clone()), None),
            "Upper screen connected."
        );
        assert_eq!(
            duo_connection_text(&DuoConnection::LowerOnly(l.clone()), None),
            "Lower screen connected."
        );
        assert_eq!(duo_connection_text(&DuoConnection::Absent, None), "Duo isn’t connected.");
        assert!(duo_connection_text(&DuoConnection::NotEnrolled, None).starts_with("Tell Newborg"));
        assert!(duo_connection_text(&DuoConnection::Ambiguous, None).contains("same identity"));

        // Tile availability: UpperOnly allows Left, Right, TopStrip (not Tent).
        let one_u = DuoConnection::UpperOnly(u.clone());
        assert!(arrangement_tile_state(&one_u, Arrangement::Left).enabled);
        assert!(arrangement_tile_state(&one_u, Arrangement::Right).enabled);
        assert!(!arrangement_tile_state(&one_u, Arrangement::Tent).enabled);
        assert!(arrangement_tile_state(&one_u, Arrangement::Tent).disabled_reason.is_some());
        assert!(arrangement_tile_state(&one_u, Arrangement::TopStrip).enabled);
        assert_eq!(arrangement_tile_state(&one_u, Arrangement::TopStrip).disabled_reason, None);

        // LowerOnly allows Left, Right (not Tent or TopStrip).
        let one_l = DuoConnection::LowerOnly(l.clone());
        assert!(arrangement_tile_state(&one_l, Arrangement::Left).enabled);
        assert!(arrangement_tile_state(&one_l, Arrangement::Right).enabled);
        assert!(!arrangement_tile_state(&one_l, Arrangement::Tent).enabled);
        assert!(!arrangement_tile_state(&one_l, Arrangement::TopStrip).enabled);
        assert_eq!(
            arrangement_tile_state(&one_l, Arrangement::TopStrip).disabled_reason,
            Some("Needs the upper screen")
        );

        let both = DuoConnection::Both(u, l);
        for arr in Arrangement::ALL {
            assert!(arrangement_tile_state(&both, arr).enabled);
        }
    }

    #[test]
    fn arrangement_diagrams_render_non_empty() {
        let accent = Color::rgba(0, 120, 212, 255);
        for arr in Arrangement::ALL {
            let c = render_arrangement_diagram(arr, accent, false, 160, 88);
            assert_eq!((c.width(), c.height()), (160, 88));
            assert!(c.pixels().iter().any(|&p| (p >> 24) > 0));
        }
    }

    #[test]
    fn target_info_and_state_file_round_trip() {
        let target = TargetWindowInfo {
            hwnd: 0x1234,
            app_name: "Notepad".into(),
            title: "notes.txt - Notepad".into(),
            width: 1280,
            height: 720,
            has_icon: true,
        };
        assert_eq!(target.size_label(), "1280 × 720 px");
        let state = FlyoutStateFile { seq: 4, last_message: Some("Resized to 1280 × 720 px.".into()) };
        let bytes = serde_json::to_vec(&state).unwrap();
        assert_eq!(FlyoutStateFile::parse(&bytes), Some(state));
    }

    #[test]
    fn state_file_never_carries_window_metadata() {
        // A file from an older build with the window title and app name still parses...
        let legacy = br#"{"seq":9,"target":{"hwnd":4660,"appName":"Notepad","title":"secret.txt - Notepad","width":10,"height":20,"hasIcon":true},"lastMessage":null}"#;
        let parsed = FlyoutStateFile::parse(legacy).unwrap();
        assert_eq!(parsed, FlyoutStateFile { seq: 9, last_message: None });
        // ...and what is written back has no trace of it.
        let json = String::from_utf8(serde_json::to_vec(&parsed).unwrap()).unwrap();
        assert_eq!(json, r#"{"seq":9,"lastMessage":null}"#);
        assert!(!json.contains("secret") && !json.contains("Notepad") && !json.contains("hwnd"));
    }

    #[test]
    fn settings_window_clamps_to_work_area_and_scale() {
        // Exact QA repro at 200% on 2560x1600 (work height 1528): cascaded bottom 1625 > 1528.
        let work = PixelRect::new(0, 0, 2560, 1528);
        let cascaded = PixelRect::new(256, 245, 1844, 1380);
        let clamped = clamp_window_to_work_area(cascaded, work);
        assert_eq!(clamped, PixelRect::new(256, 148, 1844, 1380));
        assert!(work.contains_rect(&clamped));

        // Oversized window shrinks to fit work area.
        let small_work = PixelRect::new(0, 0, 1920, 1032);
        let huge = PixelRect::new(200, 200, 2000, 1400);
        let clamped_huge = clamp_window_to_work_area(huge, small_work);
        assert_eq!(clamped_huge, PixelRect::new(0, 0, 1920, 1032));

        // Negative-coordinate secondary monitor.
        let left_work = PixelRect::new(-1920, 0, 1920, 1032);
        let off = PixelRect::new(-2000, 500, 1200, 800);
        let clamped_left = clamp_window_to_work_area(off, left_work);
        assert_eq!(clamped_left, PixelRect::new(-1920, 232, 1200, 800));

        // Initial client DIP sizing shrinks cleanly on 1080p @ 200% (960x516 DIP work area).
        let (w, h) = settings_initial_client_dip(PixelRect::new(0, 0, 1920, 1032), 200);
        assert!(w <= 960.0 - 24.0 + 0.1);
        assert!(h <= 516.0 - 48.0 + 0.1);
        // Plenty of space at 150% on 2560x1600 -> preferred size.
        assert_eq!(
            settings_initial_client_dip(PixelRect::new(0, 0, 2560, 1528), 150),
            SETTINGS_PREFERRED_SIZE_DIP
        );
    }

    #[test]
    fn theme_row_label_reflects_override() {
        assert_eq!(theme_row_label(true, None), "Light (follows Windows)");
        assert_eq!(theme_row_label(false, None), "Dark (follows Windows)");
        assert_eq!(theme_row_label(true, Some(ThemeOverride::Dark)), "Dark (override)");
        assert_eq!(theme_row_label(false, Some(ThemeOverride::Light)), "Light (override)");
    }
}
