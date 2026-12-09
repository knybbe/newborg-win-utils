//! Native Win32 popup menus (`CreatePopupMenu` + `TrackPopupMenuEx`) shared by the tray menu
//! and the layout editor's template menu.

use crate::util::{wide, Hwnd};
use newborg_core::geometry::PixelPoint;
use newborg_core::menu::MenuItem;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, PostMessageW, SetForegroundWindow, TrackPopupMenuEx, HMENU,
    MF_CHECKED, MF_GRAYED, MF_POPUP, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, TPM_LEFTALIGN, TPM_NONOTIFY,
    TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_NULL,
};

fn populate(menu: HMENU, items: &[MenuItem]) -> Result<(), String> {
    for item in items {
        match item {
            MenuItem::Separator => {
                // SAFETY: appending a separator to a valid HMENU.
                unsafe { AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null()) }
                    .map_err(|e| format!("AppendMenuW separator failed: {e}"))?;
            }
            MenuItem::Command { id, label, checked, enabled } => {
                let mut flags = MF_STRING | if *checked { MF_CHECKED } else { MF_UNCHECKED };
                if !*enabled {
                    flags |= MF_GRAYED;
                }
                let text = wide(label);
                // SAFETY: `text` is NUL-terminated UTF-16 and copied by AppendMenuW.
                unsafe { AppendMenuW(menu, flags, *id as usize, PCWSTR(text.as_ptr())) }
                    .map_err(|e| format!("AppendMenuW command failed: {e}"))?;
            }
            MenuItem::Submenu { label, items: children, enabled } => {
                // SAFETY: creating a child popup menu owned by `menu` once attached.
                let sub = unsafe { CreatePopupMenu() }.map_err(|e| format!("CreatePopupMenu failed: {e}"))?;
                if let Err(e) = populate(sub, children) {
                    // SAFETY: destroying unattached submenu on error.
                    let _ = unsafe { DestroyMenu(sub) };
                    return Err(e);
                }
                let mut flags = MF_POPUP;
                if !*enabled {
                    flags |= MF_GRAYED;
                }
                let text = wide(label);
                // SAFETY: attaches `sub` to `menu` (ownership transfers to `menu`).
                if let Err(e) = unsafe { AppendMenuW(menu, flags, sub.0 as usize, PCWSTR(text.as_ptr())) } {
                    // SAFETY: attachment failed so we still own `sub`.
                    let _ = unsafe { DestroyMenu(sub) };
                    return Err(format!("AppendMenuW submenu failed: {e}"));
                }
            }
        }
    }
    Ok(())
}

/// Shows a native popup menu anchored at virtual-screen `point` and returns the chosen command
/// id, or `None` if dismissed.
pub fn show_popup(owner: Hwnd, point: PixelPoint, items: &[MenuItem]) -> Option<u32> {
    let _modal = crate::diagnostics::ModalScope::enter();
    // SAFETY: creating a temporary popup menu destroyed before returning.
    let menu = unsafe { CreatePopupMenu() }.ok()?;
    if let Err(e) = populate(menu, items) {
        log::warn!("failed to build popup menu: {e}");
        // SAFETY: destroying our temporary menu.
        let _ = unsafe { DestroyMenu(menu) };
        return None;
    }
    // Standard Win32 idiom so clicking outside dismisses the popup cleanly.
    // SAFETY: bringing the owner window to foreground before TrackPopupMenuEx.
    let _ = unsafe { SetForegroundWindow(owner.raw()) };
    let flags = (TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY | TPM_LEFTALIGN).0;
    // SAFETY: synchronous menu display owned by our window.
    let chosen = unsafe { TrackPopupMenuEx(menu, flags, point.x, point.y, owner.raw(), None) };
    // SAFETY: posts WM_NULL to ensure menu mode exits cleanly on next loop turn.
    let _ = unsafe { PostMessageW(Some(owner.raw()), WM_NULL, WPARAM(0), LPARAM(0)) };
    // SAFETY: destroys the menu and all attached submenus.
    let _ = unsafe { DestroyMenu(menu) };
    (chosen.0 > 0).then_some(chosen.0 as u32)
}
