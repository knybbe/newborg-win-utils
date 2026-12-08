//! Global hotkeys via `RegisterHotKey` / `UnregisterHotKey` (no keyboard hook).

use crate::util::Hwnd;
use newborg_core::hotkeys::{HotkeyAction, HotkeyStatus, HotkeyStatusEntry, HotkeyStatusFile};
use newborg_core::settings::AppSettings;
use windows::Win32::UI::Input::KeyboardAndMouse::{RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS};

pub fn register(hwnd: Hwnd, id: i32, modifiers: u32, vk: u32) -> bool {
    // SAFETY: registering a hotkey for our own message window; failure means another app owns it.
    unsafe { RegisterHotKey(hwnd.opt(), id, HOT_KEY_MODIFIERS(modifiers), vk) }.is_ok()
}

pub fn unregister(hwnd: Hwnd, id: i32) {
    // SAFETY: unregistering an unregistered id fails harmlessly.
    let _ = unsafe { UnregisterHotKey(hwnd.opt(), id) };
}

/// Tracks the currently registered application hotkeys and synchronizes them with [`AppSettings`].
pub struct HotkeySet {
    owner: Hwnd,
    registered: Vec<HotkeyAction>,
    statuses: Vec<(HotkeyAction, HotkeyStatus)>,
    entries: Vec<HotkeyStatusEntry>,
}

impl HotkeySet {
    pub fn new(owner: Hwnd) -> Self {
        HotkeySet {
            owner,
            registered: Vec::new(),
            statuses: HotkeyAction::ALL.into_iter().map(|a| (a, HotkeyStatus::Disabled)).collect(),
            entries: Vec::new(),
        }
    }

    /// Reconciles registrations with `settings` and returns the current status of every hotkey.
    pub fn sync(&mut self, settings: &AppSettings) -> &[(HotkeyAction, HotkeyStatus)] {
        self.unregister_all();
        self.statuses.clear();
        self.entries.clear();
        for action in HotkeyAction::ALL {
            let combo = settings.hotkey_combo(action);
            let label = combo.label();
            if !settings.hotkey_enabled(action) {
                self.statuses.push((action, HotkeyStatus::Disabled));
                self.entries.push(HotkeyStatusEntry { action, label, status: HotkeyStatus::Disabled });
                continue;
            }
            if register(self.owner, action.id(), combo.win32_modifiers(), combo.virtual_key()) {
                self.registered.push(action);
                self.statuses.push((action, HotkeyStatus::Registered));
                self.entries.push(HotkeyStatusEntry { action, label, status: HotkeyStatus::Registered });
            } else {
                log::warn!("hotkey {} ({label}) is unavailable (owned by another app)", action.title());
                self.statuses.push((action, HotkeyStatus::Unavailable));
                self.entries.push(HotkeyStatusEntry { action, label, status: HotkeyStatus::Unavailable });
            }
        }
        &self.statuses
    }

    pub fn statuses(&self) -> &[(HotkeyAction, HotkeyStatus)] {
        &self.statuses
    }

    pub fn status_of(&self, action: HotkeyAction) -> Option<HotkeyStatus> {
        self.statuses.iter().find(|(a, _)| *a == action).map(|(_, s)| *s)
    }

    /// Current registration snapshot in the `hotkeys-status.json` format read by Settings.
    pub fn status_file(&self) -> HotkeyStatusFile {
        HotkeyStatusFile { entries: self.entries.clone() }
    }

    pub fn unregister_all(&mut self) {
        for action in self.registered.drain(..) {
            unregister(self.owner, action.id());
        }
    }
}

impl Drop for HotkeySet {
    fn drop(&mut self) {
        self.unregister_all();
    }
}
