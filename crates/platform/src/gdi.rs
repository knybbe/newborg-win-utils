//! GDI helpers: icon creation from a `Canvas`, crisp Segoe UI text rendering onto a `Canvas`,
//! and flicker-free DIB blitting for opaque windows.

use crate::util::{wide, Hwnd};
use newborg_core::geometry::PixelRect;
use newborg_core::raster::{Canvas, Color};
use std::ffi::c_void;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, RECT};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateBitmap, CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC,
    DeleteObject, DrawTextW, EndPaint, SelectObject, SetBkMode, SetTextColor, BITMAPINFO, BITMAPINFOHEADER,
    BI_RGB, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DIB_RGB_COLORS,
    DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, FF_SWISS,
    FW_NORMAL, FW_SEMIBOLD, HBITMAP, HDC, HGDIOBJ, OUT_DEFAULT_PRECIS, PAINTSTRUCT, SRCCOPY, TRANSPARENT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconIndirect, DestroyIcon, GetSystemMetrics, HICON, ICONINFO, SM_CXSMICON,
};

/// Owned Win32 `HICON` freed with `DestroyIcon` on drop.
pub struct HiconGuard {
    handle: HICON,
}

impl HiconGuard {
    pub fn raw(&self) -> HICON {
        self.handle
    }

    pub fn as_isize(&self) -> isize {
        self.handle.0 as isize
    }
}

impl Drop for HiconGuard {
    fn drop(&mut self) {
        if !self.handle.0.is_null() {
            // SAFETY: closing an HICON created by CreateIconIndirect.
            let _ = unsafe { DestroyIcon(self.handle) };
        }
    }
}

/// System small-icon edge length in physical pixels (typically 16 at 100%, 24 at 150%, 32 at 200%).
pub fn small_icon_size() -> i32 {
    // SAFETY: GetSystemMetrics has no preconditions.
    unsafe { GetSystemMetrics(SM_CXSMICON) }.clamp(16, 64)
}

/// Builds a 32-bit ARGB `HICON` from a premultiplied BGRA [`Canvas`].
pub fn create_icon_from_canvas(canvas: &Canvas) -> Option<HiconGuard> {
    let (w, h) = (canvas.width(), canvas.height());
    if w <= 0 || h <= 0 {
        return None;
    }
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h, // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut c_void = std::ptr::null_mut();
    // SAFETY: bmi describes a valid 32-bit top-down DIB; `bits` receives the pixel buffer pointer.
    let color_bmp = unsafe { CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) }.ok()?;
    if bits.is_null() {
        // SAFETY: freeing the bitmap we just created.
        let _ = unsafe { DeleteObject(HGDIOBJ(color_bmp.0)) };
        return None;
    }
    let count = (w as usize) * (h as usize);
    // SAFETY: `bits` holds at least `count` u32 pixels while `color_bmp` is alive.
    let dst = unsafe { std::slice::from_raw_parts_mut(bits as *mut u32, count) };
    let src = canvas.pixels();
    if src.len() >= count {
        dst.copy_from_slice(&src[..count]);
    }
    // Monochrome mask bitmap (all zero = use alpha channel from the 32-bit colour DIB).
    // SAFETY: CreateBitmap with None bits allocates a zeroed 1-bpp mask bitmap.
    let mask_bmp = unsafe { CreateBitmap(w, h, 1, 1, None) };
    let info =
        ICONINFO { fIcon: true.into(), xHotspot: 0, yHotspot: 0, hbmMask: mask_bmp, hbmColor: color_bmp };
    // SAFETY: CreateIconIndirect copies both bitmaps, so we delete them immediately after.
    let icon = unsafe { CreateIconIndirect(&info) }.ok();
    // SAFETY: deleting temporary GDI bitmaps created above.
    unsafe {
        let _ = DeleteObject(HGDIOBJ(color_bmp.0));
        if !mask_bmp.0.is_null() {
            let _ = DeleteObject(HGDIOBJ(mask_bmp.0));
        }
    }
    icon.map(|handle| HiconGuard { handle })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextAlign {
    Left,
    Center,
    Right,
}

/// Renders crisp Segoe UI text onto `canvas` inside `rect` using an offscreen GDI DIBSection
/// as a coverage mask, preserving premultiplied alpha cleanly.
pub fn draw_text_on_canvas(
    canvas: &mut Canvas,
    text: &str,
    rect: &PixelRect,
    height_px: i32,
    semibold: bool,
    align: TextAlign,
    color: Color,
) {
    if text.is_empty() || !rect.is_positive() {
        return;
    }
    let w = rect.width.min(canvas.width()).max(1);
    let h = rect.height.min(canvas.height()).max(1);
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut c_void = std::ptr::null_mut();
    // SAFETY: creates a temporary memory DC + 32-bit DIBSection for text coverage rendering.
    let dc = unsafe { CreateCompatibleDC(None) };
    if dc.0.is_null() {
        return;
    }
    // SAFETY: bmi is a valid 32-bit top-down DIB header.
    let Ok(bmp) = (unsafe { CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) }) else {
        // SAFETY: freeing memory DC.
        let _ = unsafe { DeleteDC(dc) };
        return;
    };
    if bits.is_null() {
        // SAFETY: cleaning up temporary GDI resources.
        unsafe {
            let _ = DeleteObject(HGDIOBJ(bmp.0));
            let _ = DeleteDC(dc);
        }
        return;
    }
    let face = wide("Segoe UI");
    let weight = if semibold { FW_SEMIBOLD.0 } else { FW_NORMAL.0 } as i32;
    // SAFETY: CreateFontW with a NUL-terminated face name.
    let font = unsafe {
        CreateFontW(
            -height_px.max(8),
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            (DEFAULT_PITCH.0 | FF_SWISS.0) as u32,
            PCWSTR(face.as_ptr()),
        )
    };
    // SAFETY: selecting objects into our memory DC and restoring before deletion.
    unsafe {
        let old_bmp = SelectObject(dc, HGDIOBJ(bmp.0));
        let old_font = SelectObject(dc, HGDIOBJ(font.0));
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, COLORREF(0x00FF_FFFF)); // draw pure white on black to obtain coverage
        let mut wide_text: Vec<u16> = text.encode_utf16().collect();
        let mut draw_rc = RECT { left: 0, top: 0, right: w, bottom: h };
        let align_flag = match align {
            TextAlign::Left => DT_LEFT,
            TextAlign::Center => DT_CENTER,
            TextAlign::Right => DT_RIGHT,
        };
        DrawTextW(
            dc,
            &mut wide_text,
            &mut draw_rc,
            align_flag | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
        let _ = SelectObject(dc, old_font);
        let _ = SelectObject(dc, old_bmp);
    }
    // Composite white-on-black mask pixels onto the destination Canvas with the requested colour.
    let count = (w as usize) * (h as usize);
    // SAFETY: `bits` is valid for `count` u32 pixels while `bmp` is alive.
    let mask = unsafe { std::slice::from_raw_parts(bits as *const u32, count) };
    let cw = canvas.width();
    let ch = canvas.height();
    let dst_pixels = canvas.pixels_mut();
    for ly in 0..h {
        let dy = rect.y + ly;
        if dy < 0 || dy >= ch {
            continue;
        }
        let m_row = (ly as usize) * (w as usize);
        let d_row = (dy as usize) * (cw as usize);
        for lx in 0..w {
            let dx = rect.x + lx;
            if dx < 0 || dx >= cw {
                continue;
            }
            let p = mask[m_row + lx as usize];
            let r = (p >> 16) & 0xff;
            let g = (p >> 8) & 0xff;
            let b = p & 0xff;
            let cov = (r + g + b) as f32 / (3.0 * 255.0);
            if cov <= 0.01 {
                continue;
            }
            let src = color.premultiplied(cov);
            let idx = d_row + dx as usize;
            if let Some(slot) = dst_pixels.get_mut(idx) {
                *slot = blend_premul(*slot, src);
            }
        }
    }
    // SAFETY: deleting temporary GDI objects no longer selected into any DC.
    unsafe {
        let _ = DeleteObject(HGDIOBJ(font.0));
        let _ = DeleteObject(HGDIOBJ(bmp.0));
        let _ = DeleteDC(dc);
    }
}

#[inline]
fn blend_premul(dst: u32, src: u32) -> u32 {
    let sa = src >> 24;
    if sa == 255 {
        return src;
    }
    if sa == 0 {
        return dst;
    }
    let inv = 255 - sa;
    let ch = |shift: u32| {
        let s = (src >> shift) & 0xff;
        let d = (dst >> shift) & 0xff;
        (s + (d * inv + 127) / 255).min(255) << shift
    };
    ch(24) | ch(16) | ch(8) | ch(0)
}

/// Handles `WM_PAINT` by blitting a premultiplied BGRA [`Canvas`] into an opaque window.
pub fn paint_canvas_to_window(hwnd: Hwnd, canvas: &Canvas) {
    if hwnd.is_null() {
        return;
    }
    let mut ps = PAINTSTRUCT::default();
    // SAFETY: BeginPaint/EndPaint pair inside WM_PAINT.
    let hdc: HDC = unsafe { BeginPaint(hwnd.raw(), &mut ps) };
    if hdc.0.is_null() {
        return;
    }
    let (w, h) = (canvas.width(), canvas.height());
    if w > 0 && h > 0 {
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        // SAFETY: temporary compatible DC + DIB for single-blit presentation.
        let mem_dc = unsafe { CreateCompatibleDC(Some(hdc)) };
        if !mem_dc.0.is_null() {
            // SAFETY: valid 32-bit DIB header.
            let dib_res = unsafe { CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) };
            if let Ok(bmp) = dib_res {
                if !bits.is_null() {
                    let count = (w as usize) * (h as usize);
                    // SAFETY: `bits` is valid for `count` u32 pixels.
                    let dst = unsafe { std::slice::from_raw_parts_mut(bits as *mut u32, count) };
                    let src = canvas.pixels();
                    if src.len() >= count {
                        dst.copy_from_slice(&src[..count]);
                    }
                    // SAFETY: selecting, blitting, and restoring bitmap.
                    unsafe {
                        let old = SelectObject(mem_dc, HGDIOBJ(bmp.0));
                        let _ = BitBlt(hdc, 0, 0, w, h, Some(mem_dc), 0, 0, SRCCOPY);
                        let _ = SelectObject(mem_dc, old);
                    }
                }
                // SAFETY: deleting temporary bitmap.
                let _ = unsafe { DeleteObject(HGDIOBJ(bmp.0)) };
            }
            // SAFETY: deleting temporary memory DC.
            let _ = unsafe { DeleteDC(mem_dc) };
        }
    }
    // SAFETY: matches BeginPaint above.
    let _ = unsafe { EndPaint(hwnd.raw(), &ps) };
}

/// Reusable DIB helper (re-exported handle type for `layered.rs`).
pub(crate) struct OwnedDib {
    pub dc: HDC,
    pub bmp: HBITMAP,
    pub old: HGDIOBJ,
    pub bits: *mut u32,
    pub width: i32,
    pub height: i32,
}

impl OwnedDib {
    pub fn new(width: i32, height: i32) -> Result<Self, String> {
        let w = width.max(1);
        let h = height.max(1);
        // SAFETY: creates a screen-compatible memory DC.
        let dc = unsafe { CreateCompatibleDC(None) };
        if dc.0.is_null() {
            return Err("CreateCompatibleDC failed".into());
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        // SAFETY: valid 32-bit top-down DIB header.
        let bmp = match unsafe { CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) } {
            Ok(b) if !bits.is_null() => b,
            Ok(b) => {
                // SAFETY: freeing partially initialized objects.
                unsafe {
                    let _ = DeleteObject(HGDIOBJ(b.0));
                    let _ = DeleteDC(dc);
                }
                return Err("CreateDIBSection returned null bits".into());
            }
            Err(e) => {
                // SAFETY: freeing DC on failure.
                let _ = unsafe { DeleteDC(dc) };
                return Err(format!("CreateDIBSection failed: {e}"));
            }
        };
        // SAFETY: selecting `bmp` into `dc`; restored in Drop.
        let old = unsafe { SelectObject(dc, HGDIOBJ(bmp.0)) };
        Ok(OwnedDib { dc, bmp, old, bits: bits as *mut u32, width: w, height: h })
    }

    pub fn pixels_mut(&mut self) -> &mut [u32] {
        let count = (self.width as usize) * (self.height as usize);
        // SAFETY: `self.bits` is valid for `count` u32 pixels for the lifetime of `self.bmp`.
        unsafe { std::slice::from_raw_parts_mut(self.bits, count) }
    }
}

impl Drop for OwnedDib {
    fn drop(&mut self) {
        // SAFETY: restore original bitmap before deleting our DIB and memory DC.
        unsafe {
            let _ = SelectObject(self.dc, self.old);
            let _ = DeleteObject(HGDIOBJ(self.bmp.0));
            let _ = DeleteDC(self.dc);
        }
    }
}
