//! The Window menu (Windows equivalent of the Mac "Title-bar Menus"): a pure menu model that the
//! platform renders with `TrackPopupMenuEx`. Command ids encode the action so the result of the
//! popup maps back without any state.

use crate::display::MonitorInfo;
use crate::geometry::PixelRect;
use crate::layout::Zone;
use crate::screenshot::{AspectRatio, DimensionPreservation, WindowSizePreset};
use crate::selection::ZoneSelector;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum MenuItem {
    Command { id: u32, label: String, checked: bool, enabled: bool },
    Submenu { label: String, items: Vec<MenuItem>, enabled: bool },
    Separator,
}

impl MenuItem {
    fn cmd(id: u32, label: impl Into<String>) -> Self {
        MenuItem::Command { id, label: label.into(), checked: false, enabled: true }
    }
}

/// What a chosen command does to the captured target window.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum WindowCommand {
    ToggleTopmost,
    /// Index into the monitor list passed to `build`.
    MoveToMonitor {
        index: usize,
    },
    /// Visible-frame target in virtual-screen pixels.
    SnapTo {
        rect: PixelRect,
    },
    ResizePreset {
        id: String,
    },
    /// Aspect ratio (`AspectRatio::id`) with the remembered keep-width/height choice.
    ResizeAspect {
        id: String,
    },
    /// Remember Keep width / Keep height for aspect-ratio resizes (no resize).
    SetKeep {
        keep: DimensionPreservation,
    },
    /// Ask for a width and height, then resize.
    CustomSize,
    Center,
    Capture,
}

const BASE_TOPMOST: u32 = 100;
const BASE_CENTER: u32 = 101;
const BASE_CAPTURE: u32 = 102;
const BASE_CUSTOM: u32 = 103;
const BASE_KEEP: u32 = 110;
const BASE_ASPECT: u32 = 4_000;
const BASE_MOVE: u32 = 1_000;
const BASE_SNAP: u32 = 2_000;
const BASE_RESIZE: u32 = 3_000;
/// Title of the exact-size presets (Mac "Exact size (points)"; Windows sizes are physical px).
pub const EXACT_SIZE_TITLE: &str = "Exact size (pixels)";

/// Keeps the menu usable: at most this many combined-pair entries.
pub const MAX_COMBINED: usize = 12;

/// A built menu plus the table mapping command ids back to commands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowMenu {
    pub items: Vec<MenuItem>,
    commands: Vec<(u32, WindowCommand)>,
}

impl WindowMenu {
    pub fn command(&self, id: u32) -> Option<&WindowCommand> {
        self.commands.iter().find(|(i, _)| *i == id).map(|(_, c)| c)
    }

    /// Builds the menu for a window on `current` (index into `monitors`), whose layout zones
    /// (monitor-local) are `zones`.
    pub fn build(
        topmost: bool,
        keep: DimensionPreservation,
        monitors: &[MonitorInfo],
        current: Option<usize>,
        zones: &[Zone],
    ) -> WindowMenu {
        let mut items = Vec::new();
        let mut commands = Vec::new();

        items.push(MenuItem::Command {
            id: BASE_TOPMOST,
            label: "Always on top".into(),
            checked: topmost,
            enabled: true,
        });
        commands.push((BASE_TOPMOST, WindowCommand::ToggleTopmost));
        items.push(MenuItem::Separator);

        // Move to display ▸
        let mut moves = Vec::new();
        for (i, m) in monitors.iter().enumerate() {
            if Some(i) == current {
                continue;
            }
            let id = BASE_MOVE + i as u32;
            moves.push(MenuItem::cmd(id, format!("{} ({} × {})", m.name, m.bounds.width, m.bounds.height)));
            commands.push((id, WindowCommand::MoveToMonitor { index: i }));
        }
        items.push(MenuItem::Submenu {
            label: "Move to display".into(),
            enabled: !moves.is_empty(),
            items: moves,
        });

        // Snap to zone ▸
        let mut snaps = Vec::new();
        if let Some(m) = current.and_then(|i| monitors.get(i)) {
            let mut n = 0;
            for (i, z) in zones.iter().enumerate() {
                let id = BASE_SNAP + n;
                n += 1;
                snaps.push(MenuItem::cmd(
                    id,
                    format!("Zone {} ({} × {})", i + 1, z.rect.width, z.rect.height),
                ));
                commands.push((id, WindowCommand::SnapTo { rect: m.to_global(&z.rect) }));
            }
            let pairs = combined_pairs(zones);
            if !pairs.is_empty() {
                snaps.push(MenuItem::Separator);
            }
            for (a, b, rect) in pairs {
                let id = BASE_SNAP + n;
                n += 1;
                snaps.push(MenuItem::cmd(
                    id,
                    format!("Zones {} + {} ({} × {})", a + 1, b + 1, rect.width, rect.height),
                ));
                commands.push((id, WindowCommand::SnapTo { rect: m.to_global(&rect) }));
            }
        }
        items.push(MenuItem::Submenu {
            label: "Snap to zone".into(),
            enabled: !snaps.is_empty(),
            items: snaps,
        });

        // Aspect ratio ▸ (Mac chip order), then Keep width / Keep height.
        let mut ratios = Vec::new();
        for (i, a) in AspectRatio::standard_presets().into_iter().enumerate() {
            let id = BASE_ASPECT + i as u32;
            ratios.push(MenuItem::cmd(id, a.display_label()));
            commands.push((id, WindowCommand::ResizeAspect { id: a.id }));
        }
        ratios.push(MenuItem::Separator);
        for (i, k) in DimensionPreservation::ALL.into_iter().enumerate() {
            let id = BASE_KEEP + i as u32;
            ratios.push(MenuItem::Command {
                id,
                label: k.menu_label().into(),
                checked: k == keep,
                enabled: true,
            });
            commands.push((id, WindowCommand::SetKeep { keep: k }));
        }
        items.push(MenuItem::Submenu { label: "Aspect ratio".into(), enabled: true, items: ratios });

        // Exact size (pixels) ▸
        let mut sizes = Vec::new();
        for (i, p) in WindowSizePreset::standard_presets().into_iter().enumerate() {
            let id = BASE_RESIZE + i as u32;
            sizes.push(MenuItem::cmd(id, format!("{} — {}", p.size_description(), p.name)));
            commands.push((id, WindowCommand::ResizePreset { id: p.id }));
        }
        sizes.push(MenuItem::Separator);
        sizes.push(MenuItem::cmd(BASE_CUSTOM, "Custom size…"));
        commands.push((BASE_CUSTOM, WindowCommand::CustomSize));
        items.push(MenuItem::Submenu { label: EXACT_SIZE_TITLE.into(), enabled: true, items: sizes });

        items.push(MenuItem::cmd(BASE_CENTER, "Center on display"));
        commands.push((BASE_CENTER, WindowCommand::Center));
        items.push(MenuItem::Separator);
        items.push(MenuItem::cmd(BASE_CAPTURE, "Capture this window"));
        commands.push((BASE_CAPTURE, WindowCommand::Capture));

        WindowMenu { items, commands }
    }
}

/// Adjacent zone pairs whose union is an exact rectangle ("combined halves"), in layout order,
/// at most `MAX_COMBINED`.
pub fn combined_pairs(zones: &[Zone]) -> Vec<(usize, usize, PixelRect)> {
    let mut out = Vec::new();
    for i in 0..zones.len() {
        for j in i + 1..zones.len() {
            let (a, b) = (&zones[i].rect, &zones[j].rect);
            let touching = (a.max_x() == b.min_x() || b.max_x() == a.min_x())
                && a.min_y() == b.min_y()
                && a.height == b.height
                || (a.max_y() == b.min_y() || b.max_y() == a.min_y())
                    && a.min_x() == b.min_x()
                    && a.width == b.width;
            if !touching {
                continue;
            }
            if let Some(u) = ZoneSelector::rectangular_union(&[&zones[i], &zones[j]]) {
                out.push((i, j, u));
                if out.len() == MAX_COMBINED {
                    return out;
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::display::DisplayLayoutKey;

    fn mon(device: &str, x: i32) -> MonitorInfo {
        MonitorInfo {
            device: device.into(),
            name: device.into(),
            key: DisplayLayoutKey::for_monitor(1, 2, 1920, 1080, 100, 0, ""),
            bounds: PixelRect::new(x, 0, 1920, 1080),
            work: PixelRect::new(x, 0, 1920, 1032),
            scale_percent: 100,
            is_primary: x == 0,
        }
    }

    #[test]
    fn builds_and_maps_commands() {
        let zones = vec![
            Zone::new("a", PixelRect::new(0, 0, 640, 1032)),
            Zone::new("b", PixelRect::new(640, 0, 640, 1032)),
            Zone::new("c", PixelRect::new(1280, 0, 640, 1032)),
        ];
        let mons = [mon("A", 0), mon("B", 1920)];
        let m = WindowMenu::build(true, DimensionPreservation::PreserveHeight, &mons, Some(1), &zones);
        assert!(matches!(&m.items[0], MenuItem::Command { checked: true, .. }));
        assert_eq!(m.command(BASE_MOVE), Some(&WindowCommand::MoveToMonitor { index: 0 }));
        assert_eq!(m.command(BASE_MOVE + 1), None);
        // Zones are converted to the window's monitor (B at x=1920).
        assert_eq!(
            m.command(BASE_SNAP),
            Some(&WindowCommand::SnapTo { rect: PixelRect::new(1920, 0, 640, 1032) })
        );
        // a+b and b+c combine; a+c are not adjacent.
        assert_eq!(
            m.command(BASE_SNAP + 3),
            Some(&WindowCommand::SnapTo { rect: PixelRect::new(1920, 0, 1280, 1032) })
        );
        assert_eq!(
            m.command(BASE_SNAP + 4),
            Some(&WindowCommand::SnapTo { rect: PixelRect::new(2560, 0, 1280, 1032) })
        );
        assert_eq!(m.command(BASE_SNAP + 5), None);
        assert_eq!(m.command(BASE_CAPTURE), Some(&WindowCommand::Capture));
        assert_eq!(m.command(BASE_RESIZE), Some(&WindowCommand::ResizePreset { id: "1080p".into() }));
        assert_eq!(m.command(BASE_CUSTOM), Some(&WindowCommand::CustomSize));
        assert_eq!(m.command(BASE_ASPECT), Some(&WindowCommand::ResizeAspect { id: "4:9".into() }));
        assert_eq!(m.command(BASE_ASPECT + 12), Some(&WindowCommand::ResizeAspect { id: "3:2".into() }));
        assert_eq!(m.command(BASE_ASPECT + 13), None);
        assert_eq!(
            m.command(BASE_KEEP + 1),
            Some(&WindowCommand::SetKeep { keep: DimensionPreservation::PreserveHeight })
        );
    }

    #[test]
    fn aspect_and_exact_size_submenus() {
        let m = WindowMenu::build(false, DimensionPreservation::PreserveWidth, &[mon("A", 0)], Some(0), &[]);
        let sub = |title: &str| {
            m.items.iter().find_map(|i| match i {
                MenuItem::Submenu { label, items, .. } if label == title => Some(items.clone()),
                _ => None,
            })
        };
        let ratios = sub("Aspect ratio").unwrap();
        let labels: Vec<String> = ratios
            .iter()
            .filter_map(|i| match i {
                MenuItem::Command { label, .. } => Some(label.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(
            labels,
            [
                "4:9",
                "8:9",
                "12:9",
                "16:9",
                "24:9",
                "32:9",
                "40:9",
                "21:9",
                "16:10",
                "4:3",
                "1:1",
                "9:16",
                "3:2",
                "Keep width, adjust height",
                "Keep height, adjust width"
            ]
        );
        assert!(ratios.iter().any(
            |i| matches!(i, MenuItem::Command { label, checked: true, .. } if label.starts_with("Keep width"))
        ));
        let sizes = sub("Exact size (pixels)").unwrap();
        assert!(matches!(sizes.last(), Some(MenuItem::Command { label, .. }) if label == "Custom size…"));
        assert!(sub("Resize").is_none());
    }
}
