//! System tray icon via `Shell_NotifyIconW` (NOTIFYICON_VERSION_4, `TaskbarCreated` recovery).

use crate::gdi::HiconGuard;
use crate::util::{rect_from, wide, Hwnd};
use newborg_core::geometry::PixelRect;
use newborg_core::tray::{ensure_icon, EnsureOutcome, TrayShell};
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
    /// Whether the shell is known to show our icon (false after a failed add/re-add).
    added: bool,
}

/// Real `Shell_NotifyIconW` calls for the pure [`ensure_icon`] policy.
struct Shell<'a>(&'a TrayIcon);

impl TrayShell for Shell<'_> {
    fn modify(&mut self) -> bool {
        let data = self.0.build_data();
        // SAFETY: `data` is a fully initialized NOTIFYICONDATAW with cbSize set; NIM_MODIFY only
        // succeeds when the shell already has an icon with our hWnd/uID.
        unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) }.as_bool()
    }

    fn add(&mut self) -> bool {
        let data = self.0.build_data();
        // SAFETY: `data` is a fully initialized NOTIFYICONDATAW with cbSize set.
        unsafe { Shell_NotifyIconW(NIM_ADD, &data) }.as_bool()
    }

    fn set_version(&mut self) -> bool {
        let mut ver = self.0.id_data();
        ver.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        // SAFETY: sets NOTIFYICON_VERSION_4 on the icon we just added.
        unsafe { Shell_NotifyIconW(NIM_SETVERSION, &ver) }.as_bool()
    }
}

impl TrayIcon {
    pub fn add(owner: Hwnd, callback_msg: u32, tooltip: &str, icon: HiconGuard) -> Result<Self, String> {
        let mut tray = TrayIcon { owner, callback_msg, tooltip: tooltip.to_string(), icon, added: false };
        let mut shell = Shell(&tray);
        if !shell.add() {
            return Err("Shell_NotifyIconW(NIM_ADD) failed".into());
        }
        let _ = shell.set_version();
        tray.added = true;
        Ok(tray)
    }

    /// hWnd/uID-only data identifying our icon.
    fn id_data(&self) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.owner.raw(),
            uID: TRAY_ICON_ID,
            ..Default::default()
        }
    }

    fn build_data(&self) -> NOTIFYICONDATAW {
        let mut data = NOTIFYICONDATAW {
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP,
            uCallbackMessage: self.callback_msg,
            hIcon: self.icon.raw(),
            ..self.id_data()
        };
        fill_tip(&mut data.szTip, &self.tooltip);
        data
    }

    /// Restores the icon after `TaskbarCreated` (Explorer restart, and some DPI/taskbar changes
    /// where the icon still exists). Probes with `NIM_MODIFY` first and adds only when the icon
    /// is really gone, so an existing icon is never marked as lost.
    pub fn ensure_present(&mut self) -> Result<EnsureOutcome, String> {
        let outcome = ensure_icon(&mut Shell(self));
        self.added = outcome.is_present();
        if self.added {
            Ok(outcome)
        } else {
            Err("Shell_NotifyIconW(NIM_MODIFY/NIM_ADD) failed".into())
        }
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
        // Always delete, even when the last (re-)add was reported as failed: the shell may still
        // show the icon, and NIM_DELETE of an unknown icon is harmless. This prevents a ghost
        // icon in the notification area after exit.
        let data = self.id_data();
        // SAFETY: removing our own tray icon (hWnd/uID) on shutdown.
        let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &data) };
        self.added = false;
    }
}
