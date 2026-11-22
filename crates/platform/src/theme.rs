//! System light/dark theme detection (registry Personalize keys) and Windows accent colour.

use crate::util::wide;
use newborg_core::raster::Color;
use windows::core::PCWSTR;
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
use windows::UI::ViewManagement::{UIColorType, UISettings};

const PERSONALIZE_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";

fn read_personalize_dword(name: &str) -> Option<u32> {
    let subkey = wide(PERSONALIZE_KEY);
    let val_name = wide(name);
    let mut data: u32 = 0;
    let mut size: u32 = std::mem::size_of::<u32>() as u32;
    // SAFETY: NUL-terminated UTF-16 subkey/value names and valid output pointer/size for DWORD.
    let err = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            PCWSTR(val_name.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut data as *mut u32 as *mut _),
            Some(&mut size),
        )
    };
    (err.0 == 0).then_some(data)
}

/// True when Windows apps use light mode (`AppsUseLightTheme != 0`). Defaults to `true`.
pub fn is_app_light_theme() -> bool {
    read_personalize_dword("AppsUseLightTheme").map(|v| v != 0).unwrap_or(true)
}

/// True when the Windows taskbar/shell uses light mode (`SystemUsesLightTheme != 0`).
pub fn is_system_light_theme() -> bool {
    read_personalize_dword("SystemUsesLightTheme")
        .or_else(|| read_personalize_dword("AppsUseLightTheme"))
        .map(|v| v != 0)
        .unwrap_or(false)
}

/// System accent colour from WinRT `UISettings`, falling back to Windows blue.
pub fn accent_color() -> Color {
    if let Ok(ui) = UISettings::new() {
        if let Ok(c) = ui.GetColorValue(UIColorType::Accent) {
            return Color::rgba(c.R, c.G, c.B, 255);
        }
    }
    Color::ACCENT_FALLBACK
}
