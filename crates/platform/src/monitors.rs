//! Monitor enumeration: EnumDisplayMonitors + GetMonitorInfoW + GetDpiForMonitor, joined with
//! the QueryDisplayConfig target facts (EDID ids, friendly names, rotation) by GDI device name.

use crate::displayconfig::DisplayConfig;
use crate::guard::ffi_guard;
use crate::util::{from_wide, rect_from};
use newborg_core::display::{DisplayLayoutKey, MonitorInfo};
use newborg_core::geometry::scale_percent_from_dpi;
use windows::core::BOOL;
use windows::Win32::Foundation::{LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO, MONITORINFOEXW,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};

const MONITORINFOF_PRIMARY: u32 = 1;

extern "system" fn collect(h: HMONITOR, _dc: HDC, _r: *mut RECT, data: LPARAM) -> BOOL {
    ffi_guard(BOOL(1), || {
        // SAFETY: `data` is the address of the Vec passed by `enumerate_handles`, alive for the
        // whole synchronous EnumDisplayMonitors call.
        if let Some(v) = unsafe { (data.0 as *mut Vec<HMONITOR>).as_mut() } {
            v.push(h);
        }
        BOOL(1)
    })
}

fn enumerate_handles() -> Vec<HMONITOR> {
    let mut v: Vec<HMONITOR> = Vec::new();
    // SAFETY: the callback only pushes into `v`, which outlives the call.
    let _ = unsafe { EnumDisplayMonitors(None, None, Some(collect), LPARAM(&mut v as *mut _ as isize)) };
    v
}

/// All monitors in physical pixels with their layout identity. Order: primary first, then by
/// position (left to right, top to bottom).
pub fn enumerate() -> Vec<MonitorInfo> {
    let targets = DisplayConfig::query().map(|c| c.targets()).unwrap_or_default();
    let mut out = Vec::new();
    for h in enumerate_handles() {
        let mut mi = MONITORINFOEXW::default();
        mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        // SAFETY: MONITORINFOEXW with cbSize set is the documented extended form.
        if !unsafe { GetMonitorInfoW(h, &mut mi as *mut MONITORINFOEXW as *mut MONITORINFO) }.as_bool() {
            continue;
        }
        let (mut dx, mut dy) = (96u32, 96u32);
        // SAFETY: valid out-pointers; failure leaves 96 DPI.
        let _ = unsafe { GetDpiForMonitor(h, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) };
        let scale = scale_percent_from_dpi(dx);
        let device = from_wide(&mi.szDevice);
        let bounds = rect_from(&mi.monitorInfo.rcMonitor);
        let work = rect_from(&mi.monitorInfo.rcWork);
        let t = targets.iter().find(|t| t.gdi_device.eq_ignore_ascii_case(&device));
        let name = t.map(|t| t.friendly_name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| {
            if t.is_some_and(|t| t.internal) {
                "Built-in display".into()
            } else {
                device.clone()
            }
        });
        let key = DisplayLayoutKey::for_monitor(
            t.map(|t| u32::from(t.vendor_id)).unwrap_or(0),
            t.map(|t| u32::from(t.product_id)).unwrap_or(0),
            bounds.width,
            bounds.height,
            scale,
            t.map(|t| t.rotation_degrees).unwrap_or(0),
            &name,
        );
        out.push(MonitorInfo {
            device,
            name,
            key,
            bounds,
            work,
            scale_percent: render_scale_override().unwrap_or(scale),
            is_primary: mi.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
        });
    }
    out.sort_by_key(|m| (!m.is_primary, m.bounds.x, m.bounds.y));
    out
}

/// Fast monitor geometry enumeration without `QueryDisplayConfig` (bounds, work area, scale %,
/// is_primary) for low-latency flyout anchoring on startup.
pub fn enumerate_geometry(
) -> Vec<(newborg_core::geometry::PixelRect, newborg_core::geometry::PixelRect, u32, bool)> {
    let mut out = Vec::new();
    for h in enumerate_handles() {
        let mut mi = MONITORINFOEXW::default();
        mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        // SAFETY: MONITORINFOEXW with cbSize set is the documented extended form.
        if !unsafe { GetMonitorInfoW(h, &mut mi as *mut MONITORINFOEXW as *mut MONITORINFO) }.as_bool() {
            continue;
        }
        let (mut dx, mut dy) = (96u32, 96u32);
        // SAFETY: valid out-pointers; failure leaves 96 DPI.
        let _ = unsafe { GetDpiForMonitor(h, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) };
        let scale = render_scale_override().unwrap_or_else(|| scale_percent_from_dpi(dx));
        let bounds = rect_from(&mi.monitorInfo.rcMonitor);
        let work = rect_from(&mi.monitorInfo.rcWork);
        let primary = mi.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0;
        out.push((bounds, work, scale, primary));
    }
    out.sort_by_key(|(b, _, _, primary)| (!*primary, b.x, b.y));
    out
}

/// The virtual screen (union of all monitors).
pub fn virtual_screen(monitors: &[MonitorInfo]) -> newborg_core::geometry::PixelRect {
    monitors.iter().map(|m| m.bounds).reduce(|a, b| a.union(&b)).unwrap_or_default()
}

/// Test hook: `NEWBORG_RENDER_SCALE=100|125|150|…` renders the native overlays, editor and region
/// capture UI as if the monitor used that scale, without touching the global Windows display
/// scale. Display identity keys keep the real scale. Ignored outside 100..=300.
fn render_scale_override() -> Option<u32> {
    std::env::var("NEWBORG_RENDER_SCALE")
        .ok()
        .and_then(|v| v.trim().parse::<u32>().ok())
        .filter(|v| (100..=300).contains(v))
}
