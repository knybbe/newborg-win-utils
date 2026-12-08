//! System tray icon via `Shell_NotifyIconW` (NOTIFYICON_VERSION_4, `TaskbarCreated` recovery).

use crate::gdi::HiconGuard;
use crate::util::{rect_from, wide, Hwnd};
use newborg_core::geometry::PixelRect;
use windows::core::{GUID, PCWSTR};
use windows::Win32::Foundation::RECT;
use windows::Win32::UI::Shell::{
    Shell_NotifyIconGetRect, Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD,
    NIM_DELETE, NIM_MODIFY, NIM_SETVERSION, NOTIFYICONDATAW, NOTIFYICONIDENTIFIER, NOTIFYICON_VERSION_4,
};
use windows::Win32::UI::WindowsAndMessaging::RegisterWindowMessageW;

const TRAY_ICON_ID: u32 = 1;

/// Registers the `"TaskbarCreated"` broadcast message sent when Explorer restarts.
pub fn taskbar_created_message() -> u32 {
    let name = wide("TaskbarCreated");
    // SAFETY: NUL-terminated UTF-16 message name.
    unsafe { RegisterWindowMessageW(PCWSTR(name.as_ptr())) }
}

fn fill_tip(dst: &mut [u16; 128], tip: &str) {
    dst.fill(0);
    for (i, ch) in tip.encode_utf16().take(127).enumerate() {
        dst[i] = ch;
    }
}

pub struct TrayIcon {
    owner: Hwnd,
    callback_msg: u32,
    tooltip: String,
    icon: HiconGuard,
    added: bool,
}

impl TrayIcon {
    pub fn add(owner: Hwnd, callback_msg: u32, tooltip: &str, icon: HiconGuard) -> Result<Self, String> {
        let mut tray = TrayIcon { owner, callback_msg, tooltip: tooltip.to_string(), icon, added: false };
        tray.add_inner()?;
        Ok(tray)
    }

    fn build_data(&self) -> NOTIFYICONDATAW {
        let mut data = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.owner.raw(),
            uID: TRAY_ICON_ID,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP,
            uCallbackMessage: self.callback_msg,
            hIcon: self.icon.raw(),
            ..Default::default()
        };
        fill_tip(&mut data.szTip, &self.tooltip);
        data
    }

    fn add_inner(&mut self) -> Result<(), String> {
        let data = self.build_data();
        // SAFETY: `data` is a fully initialized NOTIFYICONDATAW with cbSize set.
        if !unsafe { Shell_NotifyIconW(NIM_ADD, &data) }.as_bool() {
            return Err("Shell_NotifyIconW(NIM_ADD) failed".into());
        }
        let mut ver = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.owner.raw(),
            uID: TRAY_ICON_ID,
            ..Default::default()
        };
        ver.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        // SAFETY: sets NOTIFYICON_VERSION_4 on the icon we just added.
        let _ = unsafe { Shell_NotifyIconW(NIM_SETVERSION, &ver) };
        self.added = true;
        Ok(())
    }

    /// Re-adds the icon after Explorer restarts (`TaskbarCreated`).
    pub fn readd(&mut self) -> Result<(), String> {
        self.added = false;
        self.add_inner()
    }

    /// Replaces the icon bitmap (e.g. light/dark theme change) and updates the shell.
    pub fn set_icon(&mut self, icon: HiconGuard) {
        self.icon = icon;
        if self.added {
            let data = self.build_data();
            // SAFETY: modifying our existing tray icon.
            let _ = unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) };
        }
    }

    /// Updates the hover tooltip.
    pub fn set_tooltip(&mut self, tooltip: &str) {
        self.tooltip = tooltip.to_string();
        if self.added {
            let data = self.build_data();
            // SAFETY: modifying our existing tray icon.
            let _ = unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) };
        }
    }

    /// Physical-pixel bounding rectangle of the tray icon in the notification area, if visible.
    pub fn rect(&self) -> Option<PixelRect> {
        if !self.added {
            return None;
        }
        let id = NOTIFYICONIDENTIFIER {
            cbSize: std::mem::size_of::<NOTIFYICONIDENTIFIER>() as u32,
            hWnd: self.owner.raw(),
            uID: TRAY_ICON_ID,
            guidItem: GUID::zeroed(),
        };
        // SAFETY: `id` has cbSize set and refers to our tray icon.
        let r: RECT = unsafe { Shell_NotifyIconGetRect(&id) }.ok()?;
        let pr = rect_from(&r);
        pr.is_positive().then_some(pr)
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        if self.added {
            let data = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: self.owner.raw(),
                uID: TRAY_ICON_ID,
                ..Default::default()
            };
            // SAFETY: removing our own tray icon on shutdown.
            let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &data) };
            self.added = false;
        }
    }
}
