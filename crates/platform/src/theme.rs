//! System light/dark theme detection (registry Personalize keys) and Windows accent colour.

use crate::util::wide;
use newborg_core::raster::Color;
use windows::core::PCSTR;
use windows::core::PCWSTR;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};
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

/// Makes this process's Win32 popup menus (tray menu, window menu, editor template menu) follow
/// light/dark mode. Uses the uxtheme `SetPreferredAppMode` (ordinal 135, Windows 10 1903+) and
/// `FlushMenuThemes` (ordinal 136) entry points that Explorer and many desktop apps use; they are
/// undocumented, so every step is optional and failure simply leaves the classic light menus.
/// Returns true when the preference was applied.
pub fn apply_menu_theme(dark: bool) -> bool {
    // PreferredAppMode: 0 Default, 1 AllowDark, 2 ForceDark, 3 ForceLight.
    type SetPreferredAppMode = unsafe extern "system" fn(i32) -> i32;
    type FlushMenuThemes = unsafe extern "system" fn();
    let name = wide("uxtheme.dll");
    // SAFETY: loads a System32 DLL by name; the module stays loaded for the process lifetime
    // (uxtheme is already mapped in every GUI process), so the procedure pointers stay valid.
    let Ok(module) = (unsafe { LoadLibraryExW(PCWSTR(name.as_ptr()), None, LOAD_LIBRARY_SEARCH_SYSTEM32) })
    else {
        return false;
    };
    // SAFETY: lookup by ordinal (MAKEINTRESOURCEA); a missing export returns None.
    let set_mode = unsafe { GetProcAddress(module, PCSTR(135usize as *const u8)) };
    // SAFETY: as above.
    let flush = unsafe { GetProcAddress(module, PCSTR(136usize as *const u8)) };
    let Some(set_mode) = set_mode else { return false };
    // SAFETY: ordinal 135 has had the `int(int)` SetPreferredAppMode signature since Windows 10
    // 1903 (build 18362); the package requires 10.0.19041 or later.
    unsafe {
        let f: SetPreferredAppMode = std::mem::transmute(set_mode);
        f(if dark { 2 } else { 3 });
    }
    if let Some(flush) = flush {
        // SAFETY: ordinal 136 is the parameterless FlushMenuThemes since build 18362.
        unsafe {
            let f: FlushMenuThemes = std::mem::transmute(flush);
            f();
        }
    }
    true
}
