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
            Self::WindowMenu => "Window menu",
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

    pub fn label(&self) -> String {
        let mut s = String::new();
        if self.ctrl {
            s.push_str("Ctrl+");
        }
        if self.alt {
            s.push_str("Alt+");
        }
        if self.shift {
            s.push_str("Shift+");
        }
        if self.win {
            s.push_str("Win+");
        }
        s.push(self.key.to_ascii_uppercase());
        s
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
}
