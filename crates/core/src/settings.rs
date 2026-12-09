//! `settings.json`. Every field has a default so older/newer files load (unknown keys are
//! ignored; missing keys take defaults). Obsolete keys from older versions — the `windowMenu`
//! section and `windowMenu` hotkey entries (Window Menu removed in 0.1.16) — are ignored and
//! dropped on the next save.

use crate::feedback::{custom_size_ok, DEFAULT_CUSTOM_SIZE};
use crate::flyout::FlyoutTab;
use crate::hotkeys::{lenient_action_map, HotkeyAction, HotkeyCombo};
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
    /// Keep width / Keep height for aspect-ratio resizes (flyout ▸ Aspect ratio).
    pub preservation: DimensionPreservation,
    pub show_confirmation: bool,
    /// Last custom size applied (flyout ▸ Exact size ▸ Custom size…), default 1920 × 1080.
    pub custom_width: i32,
    pub custom_height: i32,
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
            custom_width: DEFAULT_CUSTOM_SIZE.0,
            custom_height: DEFAULT_CUSTOM_SIZE.1,
        }
    }
}

/// General › Feedback (Mac `playSounds`, default on).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct FeedbackSettings {
    pub play_sounds: bool,
}

impl Default for FeedbackSettings {
    fn default() -> Self {
        FeedbackSettings { play_sounds: true }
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
    pub displays: DisplaysSettings,
    pub keyboard: KeyboardSettings,
    pub feedback: FeedbackSettings,
    /// Hotkey enable toggles (unknown/obsolete actions are skipped when reading).
    #[serde(deserialize_with = "lenient_action_map")]
    pub hotkeys: BTreeMap<HotkeyAction, bool>,
    /// User-chosen hotkey combinations (absent = default; unknown/obsolete actions skipped).
    #[serde(default, deserialize_with = "lenient_action_map", skip_serializing_if = "BTreeMap::is_empty")]
    pub hotkey_combos: BTreeMap<HotkeyAction, HotkeyCombo>,
    pub settings_window: Option<WindowPlacement>,
    /// Last active tab in the tray flyout (Mac `@AppStorage("popoverTab")`).
    pub flyout_tab: FlyoutTab,
}

impl Default for AppSettings {
    fn default() -> Self {
        AppSettings {
            schema_version: 1,
            snap: SnapSettings::default(),
            screenshot: ScreenshotSettings::default(),
            displays: DisplaysSettings::default(),
            keyboard: KeyboardSettings::default(),
            feedback: FeedbackSettings::default(),
            hotkeys: HotkeyAction::ALL.iter().map(|a| (*a, true)).collect(),
            hotkey_combos: BTreeMap::new(),
            settings_window: None,
            flyout_tab: FlyoutTab::default(),
        }
    }
}

impl AppSettings {
    pub fn hotkey_enabled(&self, a: HotkeyAction) -> bool {
        let module_on = match a {
            HotkeyAction::WindowCapture | HotkeyAction::RegionCapture => self.screenshot.enabled,
            HotkeyAction::LayoutEditor => self.snap.enabled,
        };
        module_on && self.hotkeys.get(&a).copied().unwrap_or(true)
    }

    /// The key combination registered for `action`.
    pub fn hotkey_combo(&self, action: HotkeyAction) -> HotkeyCombo {
        if let Some(&combo) = self.hotkey_combos.get(&action) {
            if !combo.is_altgr() && action.choices().contains(&combo) {
                return combo;
            }
        }
        action.combo()
    }

    /// Sets the user-chosen shortcut for `action` (ignored unless it is one of `action.choices()`).
    pub fn set_hotkey_combo(&mut self, action: HotkeyAction, combo: HotkeyCombo) {
        if combo.is_altgr() || !action.choices().contains(&combo) {
            return;
        }
        if combo == action.combo() {
            self.hotkey_combos.remove(&action);
        } else {
            self.hotkey_combos.insert(action, combo);
        }
    }

    /// Normalises user-supplied values (from the settings UI) into safe ranges.
    pub fn sanitized(mut self) -> Self {
        self.schema_version = 1;
        self.snap.band = self.snap.clamped_band();
        self.hotkey_combos.retain(|action, combo| !combo.is_altgr() && action.choices().contains(combo));
        if let Some(id) = &self.screenshot.region_aspect {
            if crate::screenshot::AspectRatio::by_id(id).is_none() {
                self.screenshot.region_aspect = None;
            }
        }
        if !custom_size_ok(self.screenshot.custom_width, self.screenshot.custom_height) {
            (self.screenshot.custom_width, self.screenshot.custom_height) = DEFAULT_CUSTOM_SIZE;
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
        let s: AppSettings = serde_json::from_str(
            r#"{"snap":{"modifier":"alt"},"future":1,"hotkeys":{"regionCapture":false}}"#,
        )
        .unwrap();
        assert_eq!(s.snap.modifier, SnapModifier::Alt);
        assert!(s.snap.enabled);
        assert!(!s.hotkey_enabled(HotkeyAction::RegionCapture));
        assert!(s.hotkey_enabled(HotkeyAction::WindowCapture));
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
    fn phase_a_settings_defaults_and_round_trip() {
        let s = AppSettings::default();
        assert!(s.feedback.play_sounds);
        assert_eq!((s.screenshot.custom_width, s.screenshot.custom_height), (1920, 1080));
        let s: AppSettings = serde_json::from_str(
            r#"{"feedback":{"playSounds":false},"windowMenu":{"shortcut":"winAltM"},"screenshot":{"preservation":"preserveHeight","customWidth":10}}"#,
        )
        .unwrap();
        assert!(!s.feedback.play_sounds);
        assert_eq!(s.hotkey_combo(HotkeyAction::RegionCapture).label(), "Ctrl+Alt+Shift+R");
        assert_eq!(s.screenshot.preservation, DimensionPreservation::PreserveHeight);
        let s = s.sanitized();
        assert_eq!((s.screenshot.custom_width, s.screenshot.custom_height), (1920, 1080));
        let json = serde_json::to_string(&s).unwrap();
        assert!(json.contains("\"playSounds\":false"));
        assert!(!json.contains("windowMenu"), "obsolete section is dropped on save: {json}");
    }

    #[test]
    fn module_off_disables_its_hotkeys() {
        let mut s = AppSettings::default();
        s.screenshot.enabled = false;
        assert!(!s.hotkey_enabled(HotkeyAction::WindowCapture));
        assert!(s.hotkey_enabled(HotkeyAction::LayoutEditor));
    }

    #[test]
    fn flyout_tab_persists_in_settings_json() {
        assert_eq!(AppSettings::default().flyout_tab, FlyoutTab::Screenshot);
        let s: AppSettings = serde_json::from_str(r#"{"flyoutTab":"snap"}"#).unwrap();
        assert_eq!(s.flyout_tab, FlyoutTab::Snap);
        let json = serde_json::to_string(&s).unwrap();
        assert!(json.contains(r#""flyoutTab":"snap""#));
        let d: AppSettings = serde_json::from_str(r#"{"flyoutTab":"displays"}"#).unwrap();
        assert_eq!(d.flyout_tab, FlyoutTab::Displays);
    }

    #[test]
    fn hotkey_combos_round_trip_and_sanitize() {
        let mut s = AppSettings::default();
        let alt_w = HotkeyAction::WindowCapture.choices()[1];
        let alt_r = HotkeyAction::RegionCapture.choices()[2];
        let alt_e = HotkeyAction::LayoutEditor.choices()[1];
        s.set_hotkey_combo(HotkeyAction::WindowCapture, alt_w);
        s.set_hotkey_combo(HotkeyAction::RegionCapture, alt_r);
        s.set_hotkey_combo(HotkeyAction::LayoutEditor, alt_e);
        assert_eq!(s.hotkey_combo(HotkeyAction::WindowCapture), alt_w);
        assert_eq!(s.hotkey_combo(HotkeyAction::RegionCapture), alt_r);
        assert_eq!(s.hotkey_combo(HotkeyAction::LayoutEditor), alt_e);

        let json = serde_json::to_string(&s).unwrap();
        let back: AppSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(back, s);

        // AltGr and unknown combos are dropped by sanitize.
        let mut dirty = back;
        dirty.hotkey_combos.insert(
            HotkeyAction::WindowCapture,
            HotkeyCombo { ctrl: true, alt: true, shift: false, win: false, key: 'W' },
        );
        let clean = dirty.sanitized();
        assert_eq!(clean.hotkey_combo(HotkeyAction::WindowCapture), HotkeyAction::WindowCapture.combo());
    }

    /// A settings.json written by 0.1.15 (Window Menu on, its own shortcut and hotkey entries)
    /// loads without error; everything else is kept and the obsolete keys are ignored.
    #[test]
    fn settings_from_before_window_menu_removal_still_load() {
        let old = r#"{
            "schemaVersion": 1,
            "snap": {"enabled": true, "modifier": "ctrl"},
            "screenshot": {"enabled": true, "customWidth": 1280, "customHeight": 720},
            "windowMenu": {"enabled": false, "shortcut": "winAltM"},
            "hotkeys": {"windowCapture": true, "regionCapture": false, "windowMenu": true, "layoutEditor": true},
            "hotkeyCombos": {"windowMenu": {"ctrl": false, "alt": true, "shift": false, "win": true, "key": "M"},
                             "layoutEditor": {"ctrl": true, "alt": true, "shift": true, "win": false, "key": "L"}},
            "flyoutTab": "snap"
        }"#;
        let s: AppSettings = serde_json::from_str(old).unwrap();
        assert_eq!(s.snap.modifier, SnapModifier::Ctrl);
        assert_eq!((s.screenshot.custom_width, s.screenshot.custom_height), (1280, 720));
        assert!(!s.hotkey_enabled(HotkeyAction::RegionCapture));
        assert!(s.hotkey_enabled(HotkeyAction::WindowCapture));
        assert_eq!(s.hotkeys.len(), 3);
        assert_eq!(s.hotkey_combo(HotkeyAction::LayoutEditor).label(), "Ctrl+Alt+Shift+L");
        assert_eq!(s.hotkey_combos.len(), 1);
        assert_eq!(s.flyout_tab, FlyoutTab::Snap);
        let json = serde_json::to_string(&s.sanitized()).unwrap();
        assert!(!json.contains("windowMenu"), "{json}");
        let again: AppSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(again.hotkey_combo(HotkeyAction::LayoutEditor).label(), "Ctrl+Alt+Shift+L");
    }
}
