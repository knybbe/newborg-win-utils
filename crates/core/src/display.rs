//! Display identity: which saved layouts apply to a monitor.
//!
//! Deliberately excludes serial numbers, adapter LUIDs, target ids and ports so the same monitor
//! model in the same mode shares layouts everywhere (port of Mac `DisplayLayoutKey`).
//!
//! Windows mapping (filled by the platform crate):
//! * `vendorId`  — EDID manufacturer id (`DISPLAYCONFIG_TARGET_DEVICE_NAME.edidManufactureId`, raw)
//! * `productId` — EDID product code (`edidProductCodeId`)
//! * `pixelWidth/Height` — active mode in physical pixels, oriented (rotation applied)
//! * `logicalWidth/Height` — pixel size divided by the scale factor ("looks like")
//! * `rotationDegrees` — 0/90/180/270
//! * `scalePercent` (Windows-only, optional) — effective DPI scale, e.g. 150
//! * `nameHint` (Windows-only, optional) — monitor friendly name, set only when the EDID ids are
//!   not available, so that unknown monitors do not silently share layouts.

use crate::geometry::PixelRect;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DisplayLayoutKey {
    pub vendor_id: u32,
    pub product_id: u32,
    pub pixel_width: i32,
    pub pixel_height: i32,
    pub logical_width: i32,
    pub logical_height: i32,
    pub rotation_degrees: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale_percent: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name_hint: Option<String>,
}

impl DisplayLayoutKey {
    /// Builds a key from Windows monitor facts. `pixel` is the oriented physical size.
    pub fn for_monitor(
        vendor_id: u32,
        product_id: u32,
        pixel_width: i32,
        pixel_height: i32,
        scale_percent: u32,
        rotation_degrees: i32,
        friendly_name: &str,
    ) -> Self {
        let s = f64::from(scale_percent.max(1)) / 100.0;
        let lw = (f64::from(pixel_width) / s).round() as i32;
        let lh = (f64::from(pixel_height) / s).round() as i32;
        let unknown = vendor_id == 0 && product_id == 0;
        let name = friendly_name.trim();
        DisplayLayoutKey {
            vendor_id,
            product_id,
            pixel_width,
            pixel_height,
            logical_width: lw,
            logical_height: lh,
            rotation_degrees,
            scale_percent: Some(scale_percent),
            name_hint: (unknown && !name.is_empty()).then(|| name.to_string()),
        }
    }

    /// Layouts may be copied only between screens with the same oriented pixel size
    /// (`docs/snap-grid-format.md`). Logical size, scale, rotation and vendor/model may differ.
    pub fn is_copy_compatible(&self, other: &DisplayLayoutKey) -> bool {
        self.copy_incompatibility_reason(other).is_none()
    }

    /// Why a copy is not allowed (short form for logs), or `None` when it is allowed. User-facing
    /// messages use [`crate::gridtransfer::pixel_mismatch_message`], which names the screen.
    pub fn copy_incompatibility_reason(&self, other: &DisplayLayoutKey) -> Option<String> {
        if self.pixel_width != other.pixel_width || self.pixel_height != other.pixel_height {
            return Some(format!(
                "Different pixel size: {} × {} vs {} × {} px",
                self.pixel_width, self.pixel_height, other.pixel_width, other.pixel_height
            ));
        }
        None
    }

    /// "3840 × 2160 px" (pixel size only).
    pub fn pixel_label(&self) -> String {
        format!("{} × {} px", self.pixel_width, self.pixel_height)
    }

    /// Displays that report no model information must not silently share layouts.
    pub fn is_unknown_model(&self) -> bool {
        self.vendor_id == 0 && self.product_id == 0
    }

    /// Mac `sizeLabel`: "3840 × 2160 px · looks like 2560 × 1440" (the "looks like" part only
    /// when scaled).
    pub fn looks_like_label(&self) -> String {
        let base = format!("{} × {} px", self.pixel_width, self.pixel_height);
        if self.logical_width == self.pixel_width && self.logical_height == self.pixel_height {
            base
        } else {
            format!("{base} · looks like {} × {}", self.logical_width, self.logical_height)
        }
    }

    pub fn size_label(&self) -> String {
        let base = format!("{} × {} px", self.pixel_width, self.pixel_height);
        match self.scale_percent {
            Some(s) if s != 100 => format!("{base} · {s} %"),
            Some(_) => base,
            None if self.logical_width == self.pixel_width && self.logical_height == self.pixel_height => {
                base
            }
            None => format!("{base} · looks like {} × {}", self.logical_width, self.logical_height),
        }
    }

    /// Three-letter PnP manufacturer code ("DEL", "AUS", …) when the vendor id is an EDID id.
    pub fn manufacturer_code(&self) -> Option<String> {
        u16::try_from(self.vendor_id).ok().and_then(decode_edid_manufacturer)
    }
}

/// Decodes `DISPLAYCONFIG_TARGET_DEVICE_NAME.edidManufactureId`. Windows stores the two EDID
/// bytes in EDID (big-endian) order inside a little-endian `u16`, so the value must be
/// byte-swapped before extracting the three 5-bit letters.
pub fn decode_edid_manufacturer(raw: u16) -> Option<String> {
    let v = raw.swap_bytes();
    if v & 0x8000 != 0 {
        return None;
    }
    let letters = [(v >> 10) & 0x1f, (v >> 5) & 0x1f, v & 0x1f];
    let mut s = String::with_capacity(3);
    for l in letters {
        if !(1..=26).contains(&l) {
            return None;
        }
        s.push(char::from(b'A' + (l as u8) - 1));
    }
    Some(s)
}

/// One monitor as Newborg sees it right now. `device` (e.g. `\\.\DISPLAY1`) is valid for this
/// session only; `key` is the persistent identity.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorInfo {
    /// GDI device name, unique among connected monitors.
    pub device: String,
    pub name: String,
    pub key: DisplayLayoutKey,
    /// Monitor rectangle in virtual-screen physical pixels.
    pub bounds: PixelRect,
    /// Work area (taskbar excluded) in virtual-screen physical pixels.
    pub work: PixelRect,
    pub scale_percent: u32,
    pub is_primary: bool,
}

impl MonitorInfo {
    /// Work area relative to the monitor's top-left (the layout coordinate space).
    pub fn usable_local(&self) -> PixelRect {
        self.work.translated(-self.bounds.x, -self.bounds.y)
    }

    /// Converts a monitor-local rectangle (layout space) to virtual-screen pixels.
    pub fn to_global(&self, local: &PixelRect) -> PixelRect {
        local.translated(self.bounds.x, self.bounds.y)
    }

    pub fn to_local_point(&self, p: crate::PixelPoint) -> crate::PixelPoint {
        crate::PixelPoint::new(p.x - self.bounds.x, p.y - self.bounds.y)
    }
}

/// The monitor containing a virtual-screen point, else the nearest one.
pub fn monitor_at(monitors: &[MonitorInfo], p: crate::PixelPoint) -> Option<&MonitorInfo> {
    monitors
        .iter()
        .find(|m| m.bounds.contains_point(p))
        .or_else(|| monitors.iter().min_by_key(|m| m.bounds.distance_squared(p)))
}

/// The monitor holding most of a rectangle (ties: first), else the nearest to its centre.
pub fn monitor_for_rect<'a>(monitors: &'a [MonitorInfo], r: &PixelRect) -> Option<&'a MonitorInfo> {
    let mut best: Option<(&MonitorInfo, i64)> = None;
    for m in monitors {
        let a = m.bounds.intersection(r).map(|i| i.area()).unwrap_or(0);
        if a > 0 && best.is_none_or(|(_, b)| a > b) {
            best = Some((m, a));
        }
    }
    best.map(|(m, _)| m).or_else(|| monitor_at(monitors, r.center()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(v: u32, p: u32, px: (i32, i32), scale: u32, rot: i32) -> DisplayLayoutKey {
        DisplayLayoutKey::for_monitor(v, p, px.0, px.1, scale, rot, "Generic")
    }

    #[test]
    fn same_model_same_mode_same_key() {
        assert_eq!(key(1, 2, (3840, 2160), 150, 0), key(1, 2, (3840, 2160), 150, 0));
    }

    #[test]
    fn different_scaling_same_pixels_copy_compatible() {
        assert!(key(1, 2, (3840, 2160), 100, 0).is_copy_compatible(&key(1, 2, (3840, 2160), 150, 0)));
    }

    #[test]
    fn rotation_label_alone_is_copy_compatible() {
        assert!(key(1, 2, (2160, 2160), 100, 0).is_copy_compatible(&key(1, 2, (2160, 2160), 100, 90)));
    }

    #[test]
    fn different_pixel_size_not_copy_compatible() {
        let a = key(1, 2, (3840, 2160), 100, 0);
        // Rotated = different oriented pixel size.
        assert!(!a.is_copy_compatible(&key(1, 2, (2160, 3840), 100, 90)));
        assert_eq!(
            a.copy_incompatibility_reason(&key(1, 2, (2560, 1440), 100, 0)).as_deref(),
            Some("Different pixel size: 3840 × 2160 vs 2560 × 1440 px")
        );
    }

    #[test]
    fn other_vendor_same_canvas_copy_compatible() {
        assert!(key(7, 8, (3840, 2160), 150, 0).is_copy_compatible(&key(1, 2, (3840, 2160), 150, 0)));
        assert_ne!(key(7, 8, (3840, 2160), 150, 0), key(1, 2, (3840, 2160), 150, 0));
    }

    #[test]
    fn unknown_model_gets_name_hint() {
        let k = key(0, 0, (1920, 1080), 100, 0);
        assert!(k.is_unknown_model());
        assert_eq!(k.name_hint.as_deref(), Some("Generic"));
        assert_eq!(key(1, 2, (1920, 1080), 100, 0).name_hint, None);
    }

    #[test]
    fn logical_size() {
        let k = key(1, 2, (3840, 2160), 150, 0);
        assert_eq!((k.logical_width, k.logical_height), (2560, 1440));
        assert_eq!(k.size_label(), "3840 × 2160 px · 150 %");
        assert_eq!(key(1, 2, (1920, 1080), 100, 0).size_label(), "1920 × 1080 px");
    }

    #[test]
    fn pnp_decoding() {
        // EDID bytes 0x06 0xB3 = "AUS"; Windows reports them as the little-endian u16 0xB306.
        assert_eq!(decode_edid_manufacturer(0xB306).as_deref(), Some("AUS"));
        // "DEL" = 0x10AC
        assert_eq!(decode_edid_manufacturer(0xAC10).as_deref(), Some("DEL"));
        assert_eq!(decode_edid_manufacturer(0), None);
    }
}
