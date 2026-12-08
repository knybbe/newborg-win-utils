//! Flicker-free per-pixel-alpha layered overlay windows via `UpdateLayeredWindow`.

use crate::gdi::OwnedDib;
use crate::util::Hwnd;
use crate::window::{create_window, ClassBackground, WindowHandler, WindowSpec};
use newborg_core::geometry::PixelPoint;
use newborg_core::raster::Canvas;
use std::rc::Rc;
use windows::Win32::Foundation::{COLORREF, POINT, SIZE};
use windows::Win32::Graphics::Gdi::{AC_SRC_ALPHA, AC_SRC_OVER, BLENDFUNCTION};
use windows::Win32::UI::WindowsAndMessaging::{
    SetWindowPos, UpdateLayeredWindow, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW,
    ULW_ALPHA, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

/// Reuses a single 32-bit DIBSection across frames to present a premultiplied [`Canvas`] to a
/// `WS_EX_LAYERED` window via `UpdateLayeredWindow`.
#[derive(Default)]
pub struct LayeredSurface {
    dib: Option<OwnedDib>,
}

impl LayeredSurface {
    pub fn new() -> Self {
        LayeredSurface { dib: None }
    }

    /// Presents `canvas` onto `hwnd` positioned at virtual-screen `origin`.
    pub fn present(&mut self, hwnd: Hwnd, origin: PixelPoint, canvas: &Canvas) -> Result<(), String> {
        let (w, h) = (canvas.width(), canvas.height());
        if w <= 0 || h <= 0 || hwnd.is_null() {
            return Ok(());
        }
        let needs_alloc = match &self.dib {
            Some(d) => d.width != w || d.height != h,
            None => true,
        };
        if needs_alloc {
            self.dib = Some(OwnedDib::new(w, h)?);
        }
        let Some(dib) = self.dib.as_mut() else {
            return Err("layered DIB unavailable".into());
        };
        let dst = dib.pixels_mut();
        let src = canvas.pixels();
        let n = dst.len().min(src.len());
        dst[..n].copy_from_slice(&src[..n]);

        let dst_pt = POINT { x: origin.x, y: origin.y };
        let size = SIZE { cx: w, cy: h };
        let src_pt = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        // SAFETY: `dib.dc` holds a valid 32-bit premultiplied BGRA DIB matching `size`.
        unsafe {
            UpdateLayeredWindow(
                hwnd.raw(),
                None,
                Some(&dst_pt),
                Some(&size),
                Some(dib.dc),
                Some(&src_pt),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )
        }
        .map_err(|e| format!("UpdateLayeredWindow failed: {e}"))
    }

    /// Ensures the overlay window is visible and topmost without taking focus.
    pub fn show_topmost_noactivate(hwnd: Hwnd) {
        // SAFETY: Z-order/visibility change on our own overlay window.
        let _ = unsafe {
            SetWindowPos(
                hwnd.raw(),
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            )
        };
    }
}

/// No-op handler for non-interactive layered overlay windows.
struct PassiveHandler;
impl WindowHandler for PassiveHandler {
    fn on_message(&self, _hwnd: Hwnd, _msg: u32, _wparam: usize, _lparam: isize) -> Option<isize> {
        None
    }
}

/// Creates a click-through, non-activating, topmost layered overlay window.
pub fn create_clickthrough_overlay(class_name: &str, x: i32, y: i32, w: i32, h: i32) -> Result<Hwnd, String> {
    let spec = WindowSpec {
        class_name,
        title: "",
        style: WS_POPUP.0,
        ex_style: (WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST).0,
        x,
        y,
        width: w.max(1),
        height: h.max(1),
        parent: Hwnd::NULL,
        message_only: false,
        background: ClassBackground::Black,
        icon: None,
    };
    create_window(&spec, Rc::new(PassiveHandler)).map_err(|e| format!("create overlay failed: {e}"))
}

/// Creates a topmost, non-activating, clickable layered window (receives mouse clicks without
/// stealing foreground focus; used for actionable toasts such as auto-restore Undo).
pub fn create_nonactivating_layered(
    class_name: &str,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    handler: Rc<dyn WindowHandler>,
) -> Result<Hwnd, String> {
    let spec = WindowSpec {
        class_name,
        title: "",
        style: WS_POPUP.0,
        ex_style: (WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST).0,
        x,
        y,
        width: w.max(1),
        height: h.max(1),
        parent: Hwnd::NULL,
        message_only: false,
        background: ClassBackground::Black,
        icon: None,
    };
    create_window(&spec, handler).map_err(|e| format!("create non-activating layered window failed: {e}"))
}

/// Creates an interactive topmost layered window (receives mouse/keyboard input; used for the
/// region-capture overlay and full-screen layout editor).
pub fn create_interactive_layered(
    class_name: &str,
    title: &str,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    handler: Rc<dyn WindowHandler>,
) -> Result<Hwnd, String> {
    let spec = WindowSpec {
        class_name,
        title,
        style: WS_POPUP.0,
        ex_style: (WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST).0,
        x,
        y,
        width: w.max(1),
        height: h.max(1),
        parent: Hwnd::NULL,
        message_only: false,
        background: ClassBackground::Black,
        icon: None,
    };
    create_window(&spec, handler).map_err(|e| format!("create layered window failed: {e}"))
}
