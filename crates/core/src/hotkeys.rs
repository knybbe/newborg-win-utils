//! Global hotkeys (registered with `RegisterHotKey`; no keyboard hook). v0.1 combos are fixed.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HotkeyAction {
    WindowCapture,
    RegionCapture,
    WindowMenu,
    LayoutEditor,
}

impl HotkeyAction {
    pub const ALL: [HotkeyAction; 4] = [
        HotkeyAction::WindowCapture,
        HotkeyAction::RegionCapture,
        HotkeyAction::WindowMenu,
        HotkeyAction::LayoutEditor,
    ];

    /// Id passed to `RegisterHotKey` (0x0000–0xBFFF for applications).
    pub fn id(self) -> i32 {
        match self {
            Self::WindowCapture => 0x4E01,
            Self::RegionCapture => 0x4E02,
            Self::WindowMenu => 0x4E03,
            Self::LayoutEditor => 0x4E04,
        }
    }

    pub fn from_id(id: i32) -> Option<HotkeyAction> {
        Self::ALL.into_iter().find(|a| a.id() == id)
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::WindowCapture => "Capture window",
            Self::RegionCapture => "Capture region",
            Self::WindowMenu => "Window Menu",
            Self::LayoutEditor => "Edit layout",
        }
    }

    pub fn combo(self) -> HotkeyCombo {
        let key = match self {
            Self::WindowCapture => 'W',
            Self::RegionCapture => 'R',
            Self::WindowMenu => 'M',
            Self::LayoutEditor => 'E',
        };
        HotkeyCombo { ctrl: true, alt: true, shift: true, win: false, key }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HotkeyCombo {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
    /// Upper-case ASCII letter or digit.
    pub key: char,
}

impl HotkeyCombo {
    /// `MOD_ALT`=1, `MOD_CONTROL`=2, `MOD_SHIFT`=4, `MOD_WIN`=8, `MOD_NOREPEAT`=0x4000.
    pub fn win32_modifiers(&self) -> u32 {
        let mut m = 0x4000;
        if self.alt {
            m |= 1;
        }
        if self.ctrl {
            m |= 2;
        }
        if self.shift {
            m |= 4;
        }
        if self.win {
            m |= 8;
        }
        m
    }

    /// Virtual-key code: for A–Z and 0–9 it equals the ASCII code.
    pub fn virtual_key(&self) -> u32 {
        u32::from(self.key.to_ascii_uppercase())
    }

    /// "Ctrl+Alt+Shift+M", "Win+Alt+M", "Ctrl+Alt+Shift+Space" (Windows order: Win first).
    pub fn label(&self) -> String {
        let mut s = String::new();
        if self.win {
            s.push_str("Win+");
        }
        if self.ctrl {
            s.push_str("Ctrl+");
        }
        if self.alt {
            s.push_str("Alt+");
        }
        if self.shift {
            s.push_str("Shift+");
        }
        if self.key == ' ' {
            s.push_str("Space");
        } else {
            s.push(self.key.to_ascii_uppercase());
        }
        s
    }
}

/// Shortcut choices for the Window Menu (Mac: ⌃⌥M, ⌃⌥Space, ⌃⌥⌘M). Plain Ctrl+Alt+letter is
/// avoided: it is AltGr on Nordic and other European layouts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WindowMenuShortcut {
    #[default]
    CtrlAltShiftM,
    CtrlAltShiftSpace,
    WinAltM,
}

impl WindowMenuShortcut {
    pub const ALL: [WindowMenuShortcut; 3] =
        [Self::CtrlAltShiftM, Self::CtrlAltShiftSpace, Self::WinAltM];

    pub fn combo(self) -> HotkeyCombo {
        match self {
            Self::CtrlAltShiftM => HotkeyCombo { ctrl: true, alt: true, shift: true, win: false, key: 'M' },
            Self::CtrlAltShiftSpace => {
                HotkeyCombo { ctrl: true, alt: true, shift: true, win: false, key: ' ' }
            }
            Self::WinAltM => HotkeyCombo { ctrl: false, alt: true, shift: false, win: true, key: 'M' },
        }
    }

    pub fn label(self) -> String {
        self.combo().label()
    }
}

/// Mac wording under a shortcut that could not be registered.
pub const SHORTCUT_IN_USE: &str = "Shortcut in use — pick another.";

/// One line of `hotkeys-status.json`: what the tray tried to register and how it went.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HotkeyStatusEntry {
    pub action: HotkeyAction,
    pub label: String,
    pub status: HotkeyStatus,
}

/// `hotkeys-status.json` in the state directory: written by the tray after every
/// registration pass (only when it changed), read by Settings. Nothing polls it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HotkeyStatusFile {
    pub entries: Vec<HotkeyStatusEntry>,
}

impl HotkeyStatusFile {
    pub const FILE_NAME: &'static str = "hotkeys-status.json";

    pub fn parse(bytes: &[u8]) -> Option<HotkeyStatusFile> {
        serde_json::from_slice(bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes)).ok()
    }

    pub fn encode(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".into())
    }

    /// True only when the tray tried exactly `label` for `action` and another app owns it. A
    /// stale entry for a different combination never warns.
    pub fn in_use(&self, action: HotkeyAction, label: &str) -> bool {
        self.entries
            .iter()
            .any(|e| e.action == action && e.label == label && e.status == HotkeyStatus::Unavailable)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HotkeyStatus {
    Registered,
    /// Another app owns the combination (RegisterHotKey failed).
    Unavailable,
    Disabled,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults() {
        let c = HotkeyAction::RegionCapture.combo();
        assert_eq!(c.label(), "Ctrl+Alt+Shift+R");
        assert_eq!(c.virtual_key(), 0x52);
        assert_eq!(c.win32_modifiers(), 0x4007);
        for a in HotkeyAction::ALL {
            assert_eq!(HotkeyAction::from_id(a.id()), Some(a));
        }
    }

    #[test]
    fn window_menu_shortcuts() {
        let labels: Vec<String> = WindowMenuShortcut::ALL.iter().map(|s| s.label()).collect();
        assert_eq!(labels, ["Ctrl+Alt+Shift+M", "Ctrl+Alt+Shift+Space", "Win+Alt+M"]);
        assert_eq!(WindowMenuShortcut::default(), WindowMenuShortcut::CtrlAltShiftM);
        assert_eq!(WindowMenuShortcut::CtrlAltShiftSpace.combo().virtual_key(), 0x20);
        assert_eq!(WindowMenuShortcut::WinAltM.combo().win32_modifiers(), 0x4009);
        // No plain Ctrl+Alt+letter (AltGr on Nordic layouts).
        for s in WindowMenuShortcut::ALL {
            let c = s.combo();
            assert!(!(c.ctrl && c.alt && !c.shift && !c.win));
        }
    }

    #[test]
    fn status_file() {
        let f = HotkeyStatusFile {
            entries: vec![HotkeyStatusEntry {
                action: HotkeyAction::WindowMenu,
                label: "Win+Alt+M".into(),
                status: HotkeyStatus::Unavailable,
            }],
        };
        let back = HotkeyStatusFile::parse(f.encode().as_bytes()).unwrap();
        assert_eq!(back, f);
        assert!(back.in_use(HotkeyAction::WindowMenu, "Win+Alt+M"));
        assert!(!back.in_use(HotkeyAction::WindowMenu, "Ctrl+Alt+Shift+M"));
        assert!(!back.in_use(HotkeyAction::RegionCapture, "Win+Alt+M"));
        assert_eq!(HotkeyStatusFile::parse(b"junk"), None);
        assert_eq!(HotkeyStatusFile::parse(b"{}"), Some(HotkeyStatusFile::default()));
    }
}
