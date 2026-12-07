//! Clipboard access:
//! * image output: writes both `CF_DIBV5` (broad Win32 compatibility) and the `"PNG"` clipboard
//!   format (lossless alpha/PNG for modern apps);
//! * plain text (`CF_UNICODETEXT`) in and out, used for snap grid exchange.

use crate::util::{wide, Hwnd};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
use windows::Win32::Graphics::Gdi::{BITMAPV5HEADER, BI_BITFIELDS};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Ole::{CF_DIBV5, CF_UNICODETEXT};

const LCS_SRGB: u32 = 0x7352_4742; // 'sRGB'

fn set_hglobal(format: u32, bytes: &[u8]) -> Result<(), String> {
    // SAFETY: allocating movable global memory for SetClipboardData; on success the clipboard
    // takes ownership, on failure we free it below.
    let hmem =
        unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes.len()) }.map_err(|e| format!("GlobalAlloc failed: {e}"))?;
    // SAFETY: locking our newly allocated HGLOBAL.
    let ptr = unsafe { GlobalLock(hmem) };
    if ptr.is_null() {
        // SAFETY: freeing unclaimed allocation.
        let _ = unsafe { GlobalFree(Some(hmem)) };
        return Err("GlobalLock failed".into());
    }
    // SAFETY: `ptr` is valid for `bytes.len()` bytes while locked.
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr as *mut u8, bytes.len());
        let _ = GlobalUnlock(hmem);
    }
    // SAFETY: passing ownership of `hmem` to the open clipboard.
    if let Err(e) = unsafe { SetClipboardData(format, Some(HANDLE(hmem.0))) } {
        // SAFETY: SetClipboardData failed, so we still own `hmem`.
        let _ = unsafe { GlobalFree(Some(hmem)) };
        return Err(format!("SetClipboardData({format}) failed: {e}"));
    }
    Ok(())
}

/// Builds a bottom-up `BITMAPV5HEADER` + BGRA pixel payload for `CF_DIBV5`.
fn build_dibv5(width: u32, height: u32, bgra_top_down: &[u8]) -> Result<Vec<u8>, String> {
    let row_bytes = (width as usize).checked_mul(4).ok_or_else(|| "overflow".to_string())?;
    let pixel_bytes = row_bytes.checked_mul(height as usize).ok_or_else(|| "overflow".to_string())?;
    if bgra_top_down.len() < pixel_bytes {
        return Err("BGRA buffer too small for DIBV5".into());
    }
    let hdr_size = std::mem::size_of::<BITMAPV5HEADER>();
    let hdr = BITMAPV5HEADER {
        bV5Size: hdr_size as u32,
        bV5Width: width as i32,
        bV5Height: height as i32, // bottom-up for universal Win32 compatibility
        bV5Planes: 1,
        bV5BitCount: 32,
        bV5Compression: BI_BITFIELDS,
        bV5SizeImage: pixel_bytes as u32,
        bV5RedMask: 0x00FF_0000,
        bV5GreenMask: 0x0000_FF00,
        bV5BlueMask: 0x0000_00FF,
        bV5AlphaMask: 0xFF00_0000,
        bV5CSType: LCS_SRGB,
        ..Default::default()
    };
    let mut out = Vec::with_capacity(hdr_size + pixel_bytes);
    // SAFETY: `hdr` is a plain-old-data Win32 header struct; reading its initialized bytes is valid.
    let hdr_bytes =
        unsafe { std::slice::from_raw_parts(&hdr as *const BITMAPV5HEADER as *const u8, hdr_size) };
    out.extend_from_slice(hdr_bytes);
    for y in (0..height as usize).rev() {
        let start = y * row_bytes;
        out.extend_from_slice(&bgra_top_down[start..start + row_bytes]);
    }
    Ok(out)
}

/// Copies a captured image to the Windows clipboard in both `CF_DIBV5` and `"PNG"` formats.
pub fn set_image(
    owner: Hwnd,
    width: u32,
    height: u32,
    bgra_top_down: &[u8],
    png_bytes: &[u8],
) -> Result<(), String> {
    let dib = build_dibv5(width, height, bgra_top_down)?;
    open_clipboard(owner)?;
    let result = (|| {
        // SAFETY: clipboard is open.
        unsafe { EmptyClipboard() }.map_err(|e| format!("EmptyClipboard failed: {e}"))?;
        set_hglobal(u32::from(CF_DIBV5.0), &dib)?;
        let png_name = wide("PNG");
        // SAFETY: NUL-terminated format name.
        let png_fmt = unsafe { RegisterClipboardFormatW(PCWSTR(png_name.as_ptr())) };
        if png_fmt != 0 && !png_bytes.is_empty() {
            set_hglobal(png_fmt, png_bytes)?;
        }
        Ok(())
    })();
    // SAFETY: always balance OpenClipboard.
    let _ = unsafe { CloseClipboard() };
    result
}

/// Opens the clipboard, retrying briefly while another app holds it. Every `Ok` must be balanced
/// with `CloseClipboard`.
fn open_clipboard(owner: Hwnd) -> Result<(), String> {
    for _ in 0..8 {
        // SAFETY: OpenClipboard can transiently fail if another app holds the clipboard; retry briefly.
        if unsafe { OpenClipboard(owner.opt()) }.is_ok() {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    Err("could not open clipboard".into())
}

/// Replaces the clipboard contents with `text` as `CF_UNICODETEXT`. `owner` should be a window of
/// this process (with a NULL owner, `SetClipboardData` fails after `EmptyClipboard`).
pub fn set_text(owner: Hwnd, text: &str) -> Result<(), String> {
    let bytes: Vec<u8> = text.encode_utf16().chain(std::iter::once(0)).flat_map(u16::to_ne_bytes).collect();
    open_clipboard(owner)?;
    let result = (|| {
        // SAFETY: clipboard is open.
        unsafe { EmptyClipboard() }.map_err(|e| format!("EmptyClipboard failed: {e}"))?;
        set_hglobal(u32::from(CF_UNICODETEXT.0), &bytes)
    })();
    // SAFETY: always balance OpenClipboard.
    let _ = unsafe { CloseClipboard() };
    result
}

/// Reads `CF_UNICODETEXT` from the clipboard; `Ok(None)` when it holds no text. At most
/// `max_units` UTF-16 code units are read (longer text is cut there, so a caller enforcing a
/// size limit still sees that it was exceeded).
pub fn get_text(owner: Hwnd, max_units: usize) -> Result<Option<String>, String> {
    // SAFETY: querying availability of a standard format; no clipboard access needed.
    if unsafe { IsClipboardFormatAvailable(u32::from(CF_UNICODETEXT.0)) }.is_err() {
        return Ok(None);
    }
    open_clipboard(owner)?;
    let result = (|| {
        // SAFETY: clipboard is open; the handle stays owned by the clipboard (never freed here).
        let handle = match unsafe { GetClipboardData(u32::from(CF_UNICODETEXT.0)) } {
            Ok(h) if !h.is_invalid() => h,
            _ => return Ok(None),
        };
        let hmem = HGLOBAL(handle.0);
        // SAFETY: `hmem` is the clipboard's CF_UNICODETEXT global memory block.
        let size = unsafe { GlobalSize(hmem) };
        // SAFETY: locking the clipboard-owned block for reading while the clipboard is open.
        let ptr = unsafe { GlobalLock(hmem) } as *const u16;
        if ptr.is_null() {
            return Err("GlobalLock failed".to_string());
        }
        let units = (size / 2).min(max_units);
        // SAFETY: `ptr` is valid and u16-aligned (GlobalAlloc memory) for `size` bytes while
        // locked; we read at most `size / 2` units and stop at the first NUL.
        let text = unsafe {
            let slice = std::slice::from_raw_parts(ptr, units);
            let end = slice.iter().position(|&u| u == 0).unwrap_or(slice.len());
            String::from_utf16_lossy(&slice[..end])
        };
        // SAFETY: balancing the GlobalLock above.
        let _ = unsafe { GlobalUnlock(hmem) };
        Ok(Some(text))
    })();
    // SAFETY: always balance OpenClipboard.
    let _ = unsafe { CloseClipboard() };
    result
}
