//! `settings.json`. Every field has a default so older/newer files load (unknown keys are
//! ignored; missing keys take defaults).

use crate::hotkeys::HotkeyAction;
use crate::screenshot::DimensionPreservation;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SnapModifier {
    #[default]
    Shift,
    Ctrl,
    Alt,
}

impl SnapModifier {
    pub const ALL: [SnapModifier; 3] = [SnapModifier::Shift, SnapModifier::Ctrl, SnapModifier::Alt];

    pub fn label(self) -> &'static str {
        match self {
            Self::Shift => "Shift",
            Self::Ctrl => "Ctrl",
            Self::Alt => "Alt",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SnapSettings {
    pub enabled: bool,
    pub modifier: SnapModifier,
    pub show_overlay: bool,
    pub show_zone_numbers: bool,
    /// Boundary band in effective pixels at 100 % (scaled by each monitor's DPI).
    pub band: i32,
}

impl Default for SnapSettings {
    fn default() -> Self {
        SnapSettings {
            enabled: true,
            modifier: SnapModifier::Shift,
            show_overlay: true,
            show_zone_numbers: true,
            band: 12,
        }
    }
}

impl SnapSettings {
    pub const BAND_RANGE: (i32, i32) = (4, 48);

    pub fn clamped_band(&self) -> i32 {
        self.band.clamp(Self::BAND_RANGE.0, Self::BAND_RANGE.1)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ScreenshotSettings {
    pub enabled: bool,
    /// Also save to Pictures\Newborg Screenshots (the clipboard always gets a copy).
    pub save_to_pictures: bool,
    /// Capture the window right after resizing it to a preset.
    pub capture_after_resize: bool,
    /// Aspect lock for region capture (`AspectRatio::id`), `None` = free.
    pub region_aspect: Option<String>,
    pub preservation: DimensionPreservation,
    pub show_confirmation: bool,
}

impl Default for ScreenshotSettings {
    fn default() -> Self {
        ScreenshotSettings {
            enabled: true,
            save_to_pictures: false,
            capture_after_resize: false,
            region_aspect: None,
            preservation: DimensionPreservation::PreserveWidth,
            show_confirmation: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WindowMenuSettings {
    pub enabled: bool,
}

impl Default for WindowMenuSettings {
    fn default() -> Self {
        WindowMenuSettings { enabled: true }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DisplaysSettings {
    pub enabled: bool,
}

impl Default for DisplaysSettings {
    fn default() -> Self {
        DisplaysSettings { enabled: true }
    }
}

/// Keyboard options. Caps2Ctrl itself lives in the Windows registry (the source of truth); only
/// the Caps Lock mapping it replaced is remembered here so turning it off can bring it back.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct KeyboardSettings {
    /// `Scancode Map` entry (physical key Caps Lock) that turning Caps2Ctrl on replaced.
    pub caps2ctrl_previous_caps: Option<u32>,
}

/// Saved settings-window placement (physical pixels).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowPlacement {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AppSettings {
    pub schema_version: i64,
    pub snap: SnapSettings,
    pub screenshot: ScreenshotSettings,
    pub window_menu: WindowMenuSettings,
    pub displays: DisplaysSettings,
    pub keyboard: KeyboardSettings,
    /// Hotkey enable toggles (v0.1 combos are fixed; see `hotkeys`).
    pub hotkeys: BTreeMap<HotkeyAction, bool>,
    pub settings_window: Option<WindowPlacement>,
}

impl Default for AppSettings {
    fn default() -> Self {
        AppSettings {
            schema_version: 1,
            snap: SnapSettings::default(),
            screenshot: ScreenshotSettings::default(),
            window_menu: WindowMenuSettings::default(),
            displays: DisplaysSettings::default(),
            keyboard: KeyboardSettings::default(),
            hotkeys: HotkeyAction::ALL.iter().map(|a| (*a, true)).collect(),
            settings_window: None,
        }
    }
}

impl AppSettings {
    pub fn hotkey_enabled(&self, a: HotkeyAction) -> bool {
        let module_on = match a {
            HotkeyAction::WindowCapture | HotkeyAction::RegionCapture => self.screenshot.enabled,
            HotkeyAction::WindowMenu => self.window_menu.enabled,
            HotkeyAction::LayoutEditor => self.snap.enabled,
        };
        module_on && self.hotkeys.get(&a).copied().unwrap_or(true)
    }

    /// Normalises user-supplied values (from the settings UI) into safe ranges.
    pub fn sanitized(mut self) -> Self {
        self.schema_version = 1;
        self.snap.band = self.snap.clamped_band();
        if let Some(id) = &self.screenshot.region_aspect {
            if crate::screenshot::AspectRatio::by_id(id).is_none() {
                self.screenshot.region_aspect = None;
            }
        }
        if let Some(p) = self.settings_window {
            if p.width < 200 || p.height < 200 || p.width > 20_000 || p.height > 20_000 {
                self.settings_window = None;
            }
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_object_gives_defaults() {
        let s: AppSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(s, AppSettings::default());
        assert!(s.snap.enabled && s.snap.modifier == SnapModifier::Shift && s.snap.band == 12);
    }

    #[test]
    fn partial_and_unknown_fields() {
        let s: AppSettings =
            serde_json::from_str(r#"{"snap":{"modifier":"alt"},"future":1,"hotkeys":{"windowMenu":false}}"#)
                .unwrap();
        assert_eq!(s.snap.modifier, SnapModifier::Alt);
        assert!(s.snap.enabled);
        assert!(!s.hotkey_enabled(HotkeyAction::WindowMenu));
        assert!(s.hotkey_enabled(HotkeyAction::RegionCapture));
    }

    #[test]
    fn keyboard_previous_caps_round_trips() {
        let s: AppSettings =
            serde_json::from_str(r#"{"keyboard":{"caps2ctrlPreviousCaps":3801089}}"#).unwrap();
        assert_eq!(s.keyboard.caps2ctrl_previous_caps, Some(0x003A_0001));
        let back: AppSettings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back, s);
        assert_eq!(AppSettings::default().keyboard.caps2ctrl_previous_caps, None);
    }

    #[test]
    fn sanitize() {
        let mut s = AppSettings::default();
        s.snap.band = 500;
        s.screenshot.region_aspect = Some("7:3".into());
        let s = s.sanitized();
        assert_eq!(s.snap.band, 48);
        assert_eq!(s.screenshot.region_aspect, None);
    }

    #[test]
    fn module_off_disables_its_hotkeys() {
        let mut s = AppSettings::default();
        s.screenshot.enabled = false;
        assert!(!s.hotkey_enabled(HotkeyAction::WindowCapture));
        assert!(s.hotkey_enabled(HotkeyAction::LayoutEditor));
    }
}
