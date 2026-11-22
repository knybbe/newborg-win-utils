//! Small conversions shared by the wrappers.

use newborg_core::geometry::{PixelPoint, PixelRect};
use std::ffi::c_void;
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::System::SystemInformation::GetTickCount64;

/// A window handle as a plain integer: `Send + Sync + Copy`, safe to store anywhere. Converting
/// back to `HWND` is only meaningful while the window exists; every API that takes one tolerates
/// stale handles (Win32 validates handles and fails gracefully).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Hwnd(pub isize);

impl Hwnd {
    pub const NULL: Hwnd = Hwnd(0);

    pub fn is_null(self) -> bool {
        self.0 == 0
    }

    pub fn raw(self) -> HWND {
        HWND(self.0 as *mut c_void)
    }

    pub fn opt(self) -> Option<HWND> {
        (!self.is_null()).then(|| self.raw())
    }

    pub fn from_raw(h: HWND) -> Hwnd {
        Hwnd(h.0 as isize)
    }

    pub fn as_u64(self) -> u64 {
        self.0 as u64
    }

    pub fn from_u64(v: u64) -> Hwnd {
        Hwnd(v as isize)
    }
}

// SAFETY-free conversions below.

pub fn rect_from(r: &RECT) -> PixelRect {
    PixelRect::from_edges(r.left, r.top, r.right, r.bottom)
}

pub fn rect_to(r: &PixelRect) -> RECT {
    RECT { left: r.min_x(), top: r.min_y(), right: r.max_x(), bottom: r.max_y() }
}

pub fn point_from(p: &POINT) -> PixelPoint {
    PixelPoint::new(p.x, p.y)
}

/// NUL-terminated UTF-16.
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// UTF-16 buffer (possibly NUL-terminated) to `String`.
pub fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

/// Monotonic milliseconds since boot.
pub fn now_ms() -> u64 {
    // SAFETY: GetTickCount64 has no preconditions.
    unsafe { GetTickCount64() }
}

/// LOWORD / HIWORD helpers for message parameters.
pub fn loword(v: usize) -> u16 {
    (v & 0xffff) as u16
}

pub fn hiword(v: usize) -> u16 {
    ((v >> 16) & 0xffff) as u16
}

/// Signed x/y from an LPARAM (GET_X_LPARAM / GET_Y_LPARAM).
pub fn lparam_point(lp: isize) -> PixelPoint {
    PixelPoint::new((lp & 0xffff) as u16 as i16 as i32, ((lp >> 16) & 0xffff) as u16 as i16 as i32)
}
