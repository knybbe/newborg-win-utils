//! Settings structure and wording shared with the Mac app: the General › Features card (module
//! order, titles, summaries), the navigation order, and the file load-error banners.

use crate::settings::{AppSettings, SnapModifier};

/// The four modules in the Mac Features order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Module {
    Screenshot,
    WindowMenu,
    Snap,
    Displays,
}

impl Module {
    pub const ALL: [Module; 4] = [Module::Screenshot, Module::WindowMenu, Module::Snap, Module::Displays];

    pub fn title(self) -> &'static str {
        match self {
            Self::Screenshot => "Screenshot",
            Self::WindowMenu => "Window Menu",
            Self::Snap => "Snap",
            Self::Displays => "Displays",
        }
    }

    /// Mac summaries, adapted to Windows where the Mac one does not apply (Window Menu,
    /// Displays) and to the chosen Snap key.
    pub fn summary(self, modifier: SnapModifier) -> String {
        match self {
            Self::Screenshot => {
                "Resize windows to exact sizes and ratios, then copy a crisp, shadow-free capture.".into()
            }
            Self::WindowMenu => "Puts window actions right at the window’s title bar: always on top, move, snap, resize and capture.".into(),
            Self::Snap => format!(
                "Hold {} while dragging a window to drop it into pixel-exact zones. Drag between zones to fill both.",
                modifier.label()
            ),
            Self::Displays => {
                "One click puts your Zenbook Duo screens left, right, in tent mode or as a strip above your PC’s screen."
                    .into()
            }
        }
    }

    pub fn is_enabled(self, s: &AppSettings) -> bool {
        match self {
            Self::Screenshot => s.screenshot.enabled,
            Self::WindowMenu => s.window_menu.enabled,
            Self::Snap => s.snap.enabled,
            Self::Displays => s.displays.enabled,
        }
    }

    pub fn set_enabled(self, s: &mut AppSettings, on: bool) {
        match self {
            Self::Screenshot => s.screenshot.enabled = on,
            Self::WindowMenu => s.window_menu.enabled = on,
            Self::Snap => s.snap.enabled = on,
            Self::Displays => s.displays.enabled = on,
        }
    }
}

/// Settings navigation labels in order (Screenshot is a Windows page, placed where the Mac
/// Features order puts it).
pub const NAV_LABELS: [&str; 6] =
    ["General", "Screenshot", "Window Menu", "Snap", "Displays", "About & Updates"];

pub const SETTINGS_LOAD_ERROR: &str =
    "Your settings file couldn’t be read, so Newborg is using the last good copy. The original file was left as it is.";
pub const USE_THESE_SETTINGS: &str = "Use These Settings";
pub const LAYOUTS_LOAD_ERROR: &str =
    "Your layouts file couldn’t be read. Newborg is showing the last good copy and left the original file untouched.";
pub const PROFILES_LOAD_ERROR: &str =
    "Your display profiles file couldn’t be read, so Newborg is using the last good copy. The original file was left as it is.";

/// Feedback toggle (General › Feedback).
pub const PLAY_SOUNDS_LABEL: &str = "Play sounds after resizing and capturing";
pub const DIAGNOSTICS_NOTE: &str = "Crash and hang reports stay on this PC.";
pub const LICENCE_LINE: &str = "MIT licence · by Kim Nyberg";

pub fn version_line(version: &str) -> String {
    format!("Version {version}")
}

pub fn build_line(commit: &str) -> String {
    format!("Build {commit}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn features_order_and_wording() {
        let titles: Vec<&str> = Module::ALL.iter().map(|m| m.title()).collect();
        assert_eq!(titles, ["Screenshot", "Window Menu", "Snap", "Displays"]);
        assert_eq!(
            Module::Screenshot.summary(SnapModifier::Shift),
            "Resize windows to exact sizes and ratios, then copy a crisp, shadow-free capture."
        );
        assert!(Module::Snap.summary(SnapModifier::Ctrl).starts_with("Hold Ctrl while dragging"));
        assert!(Module::Displays.summary(SnapModifier::Shift).contains("above your PC’s screen"));
        assert_eq!(NAV_LABELS[0], "General");
        assert_eq!(NAV_LABELS[5], "About & Updates");
        assert_eq!(version_line("0.1.15"), "Version 0.1.15");
        assert_eq!(build_line("1a2b3c4"), "Build 1a2b3c4");
        assert!(!crate::BUILD_COMMIT.is_empty());
    }

    #[test]
    fn toggles_share_settings_keys() {
        let mut s = AppSettings::default();
        for m in Module::ALL {
            assert!(m.is_enabled(&s));
            m.set_enabled(&mut s, false);
            assert!(!m.is_enabled(&s));
        }
        assert!(!s.screenshot.enabled && !s.window_menu.enabled && !s.snap.enabled && !s.displays.enabled);
    }
}
