//! Screenshot capture via Windows.Graphics.Capture (`Direct3D11CaptureFramePool` +
//! `IGraphicsCaptureItemInterop::CreateForWindow` / `CreateForMonitor`) with GDI `BitBlt` /
//! `PrintWindow` fallback.

use crate::monitors;
use crate::util::Hwnd;
use crate::winpos;
use newborg_core::geometry::PixelRect;
use newborg_core::placement::FrameInsets;
use std::ffi::c_void;
use std::sync::{mpsc, Mutex};
use std::time::Duration;
use windows::core::{Interface, HSTRING};
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, D3D11_CPU_ACCESS_READ,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, MonitorFromPoint, ReleaseDC,
    SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CAPTUREBLT, DIB_RGB_COLORS, HGDIOBJ, HMONITOR,
    MONITOR_DEFAULTTONEAREST, SRCCOPY,
};
use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::System::WinRT::RoGetActivationFactory;

const PW_RENDERFULLCONTENT: u32 = 0x0000_0002;

/// A captured top-down 32-bit BGRA image (opaque alpha = 255).
#[derive(Clone, Debug)]
pub struct CapturedImage {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

/// Crops a [`CapturedImage`] to `rect` (clamped inside the image bounds).
pub fn crop_bgra(img: &CapturedImage, rect: &PixelRect) -> Option<CapturedImage> {
    let bounds = PixelRect::new(0, 0, img.width as i32, img.height as i32);
    let r = bounds.intersection(rect)?;
    let w = r.width as usize;
    let h = r.height as usize;
    let src_stride = (img.width as usize) * 4;
    let dst_stride = w * 4;
    let mut bgra = Vec::with_capacity(dst_stride * h);
    for row in 0..h {
        let sy = (r.y as usize) + row;
        let start = sy * src_stride + (r.x as usize) * 4;
        let end = start + dst_stride;
        if end > img.bgra.len() {
            return None;
        }
        bgra.extend_from_slice(&img.bgra[start..end]);
    }
    Some(CapturedImage { width: r.width as u32, height: r.height as u32, bgra })
}

fn create_d3d_device() -> Result<(ID3D11Device, ID3D11DeviceContext, IDirect3DDevice), String> {
    let try_type = |driver_type| {
        let mut dev = None;
        let mut ctx = None;
        // SAFETY: standard D3D11CreateDevice call with valid out-pointers.
        unsafe {
            D3D11CreateDevice(
                None,
                driver_type,
                Default::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut dev),
                None,
                Some(&mut ctx),
            )
        }
        .map_err(|e| e.to_string())?;
        let dev = dev.ok_or_else(|| "D3D11CreateDevice returned no device".to_string())?;
        let ctx = ctx.ok_or_else(|| "D3D11CreateDevice returned no context".to_string())?;
        Ok::<_, String>((dev, ctx))
    };

    let (dev, ctx) = try_type(D3D_DRIVER_TYPE_HARDWARE).or_else(|_| try_type(D3D_DRIVER_TYPE_WARP))?;
    let dxgi: IDXGIDevice = dev.cast().map_err(|e| format!("IDXGIDevice cast failed: {e}"))?;
    // SAFETY: CreateDirect3D11DeviceFromDXGIDevice wraps a valid IDXGIDevice.
    let inspectable = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi) }
        .map_err(|e| format!("CreateDirect3D11DeviceFromDXGIDevice failed: {e}"))?;
    let d3d_dev: IDirect3DDevice =
        inspectable.cast().map_err(|e| format!("IDirect3DDevice cast failed: {e}"))?;
    Ok((dev, ctx, d3d_dev))
}

fn capture_item_interop() -> Result<IGraphicsCaptureItemInterop, String> {
    let class = HSTRING::from("Windows.Graphics.Capture.GraphicsCaptureItem");
    // SAFETY: queries the standard WinRT activation factory for GraphicsCaptureItem.
    unsafe { RoGetActivationFactory(&class) }.map_err(|e| format!("WGC interop factory failed: {e}"))
}

fn capture_wgc_item(item: &GraphicsCaptureItem) -> Result<CapturedImage, String> {
    let size = item.Size().map_err(|e| format!("WGC item Size failed: {e}"))?;
    if size.Width <= 0 || size.Height <= 0 {
        return Err("WGC item has empty size".into());
    }
    let (dev, ctx, d3d_dev) = create_d3d_device()?;
    let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
        &d3d_dev,
        DirectXPixelFormat::B8G8R8A8UIntNormalized,
        1,
        size,
    )
    .map_err(|e| format!("WGC CreateFreeThreaded failed: {e}"))?;

    let session =
        pool.CreateCaptureSession(item).map_err(|e| format!("WGC CreateCaptureSession failed: {e}"))?;
    // Best-effort border suppression: succeeds without restricted capability on supported Windows 11
    // builds; otherwise silently accepted with the yellow border per spec.
    let _ = session.SetIsBorderRequired(false);
    let _ = session.SetIsCursorCaptureEnabled(false);

    let (tx, rx) = mpsc::channel::<()>();
    let tx_guard = Mutex::new(Some(tx));
    let token = pool
        .FrameArrived(&TypedEventHandler::<Direct3D11CaptureFramePool, windows::core::IInspectable>::new(
            move |_, _| {
                if let Ok(mut slot) = tx_guard.lock() {
                    if let Some(sender) = slot.take() {
                        let _ = sender.send(());
                    }
                }
                Ok(())
            },
        ))
        .map_err(|e| format!("WGC FrameArrived subscribe failed: {e}"))?;

    let start_res = session.StartCapture().map_err(|e| format!("WGC StartCapture failed: {e}"));
    if let Err(e) = start_res {
        let _ = pool.RemoveFrameArrived(token);
        let _ = session.Close();
        let _ = pool.Close();
        return Err(e);
    }

    let waited = rx.recv_timeout(Duration::from_millis(600));
    let capture_res = (|| {
        if waited.is_err() {
            return Err("WGC frame timed out".to_string());
        }
        let frame = pool.TryGetNextFrame().map_err(|e| format!("WGC TryGetNextFrame failed: {e}"))?;
        let content_size = frame.ContentSize().map_err(|e| format!("WGC ContentSize failed: {e}"))?;
        let surface = frame.Surface().map_err(|e| format!("WGC Surface failed: {e}"))?;
        let access: IDirect3DDxgiInterfaceAccess =
            surface.cast().map_err(|e| format!("IDirect3DDxgiInterfaceAccess cast failed: {e}"))?;
        // SAFETY: `surface` wraps a D3D11 2D texture from Direct3D11CaptureFramePool.
        let tex: ID3D11Texture2D = unsafe { access.GetInterface() }
            .map_err(|e| format!("GetInterface<ID3D11Texture2D> failed: {e}"))?;

        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: valid out-pointer.
        unsafe { tex.GetDesc(&mut desc) };
        let staging_desc = D3D11_TEXTURE2D_DESC {
            Width: desc.Width,
            Height: desc.Height,
            MipLevels: 1,
            ArraySize: 1,
            Format: desc.Format,
            SampleDesc: desc.SampleDesc,
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut staging: Option<ID3D11Texture2D> = None;
        // SAFETY: creating a matching CPU-readable staging texture on the same D3D11 device.
        unsafe { dev.CreateTexture2D(&staging_desc, None, Some(&mut staging)) }
            .map_err(|e| format!("CreateTexture2D staging failed: {e}"))?;
        let staging = staging.ok_or_else(|| "staging texture missing".to_string())?;

        // SAFETY: copying GPU capture texture to CPU-readable staging texture.
        unsafe { ctx.CopyResource(&staging, &tex) };
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: mapping subresource 0 for CPU read; unmapped below.
        unsafe { ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)) }
            .map_err(|e| format!("D3D11 Map failed: {e}"))?;

        let w = (content_size.Width.max(1) as u32).min(desc.Width);
        let h = (content_size.Height.max(1) as u32).min(desc.Height);
        let dst_stride = (w as usize) * 4;
        let src_pitch = mapped.RowPitch as usize;
        let mut bgra = Vec::with_capacity(dst_stride * (h as usize));
        if !mapped.pData.is_null() && src_pitch >= dst_stride {
            for y in 0..h as usize {
                // SAFETY: `mapped.pData` is valid for `desc.Height * mapped.RowPitch` bytes while mapped.
                let row = unsafe {
                    std::slice::from_raw_parts((mapped.pData as *const u8).add(y * src_pitch), dst_stride)
                };
                bgra.extend_from_slice(row);
            }
            for px in bgra.chunks_exact_mut(4) {
                px[3] = 255;
            }
        }
        // SAFETY: matches Map above.
        unsafe { ctx.Unmap(&staging, 0) };
        let _ = frame.Close();
        if bgra.len() != dst_stride * (h as usize) {
            return Err("WGC mapped surface was empty".into());
        }
        Ok(CapturedImage { width: w, height: h, bgra })
    })();

    let _ = pool.RemoveFrameArrived(token);
    let _ = session.Close();
    let _ = pool.Close();
    capture_res
}

fn capture_window_wgc(hwnd: Hwnd) -> Result<CapturedImage, String> {
    let interop = capture_item_interop()?;
    // SAFETY: calling CreateForWindow on a top-level HWND; fails cleanly if unsupported.
    let item: GraphicsCaptureItem = unsafe { interop.CreateForWindow(hwnd.raw()) }
        .map_err(|e| format!("WGC CreateForWindow failed: {e}"))?;
    let raw = capture_wgc_item(&item)?;
    // On current Windows, WGC window frames are already the visible DWM frame (no invisible
    // resize borders). Only crop when the frame is the outer GetWindowRect size, otherwise a
    // second inset crop would cut real pixels off the left/top edge.
    if let (Some(win_r), Some(vis_r)) = (winpos::window_rect(hwnd), winpos::visible_frame(hwnd)) {
        let (fw, fh) = (raw.width as i32, raw.height as i32);
        let outer_sized = (fw - win_r.width).abs() <= 1 && (fh - win_r.height).abs() <= 1;
        let visible_sized = (fw - vis_r.width).abs() <= 1 && (fh - vis_r.height).abs() <= 1;
        if outer_sized && !visible_sized {
            let insets = FrameInsets::measure(&win_r, &vis_r);
            let crop = PixelRect::new(insets.left, insets.top, vis_r.width, vis_r.height);
            if let Some(tight) = crop_bgra(&raw, &crop) {
                return Ok(tight);
            }
        }
    }
    Ok(raw)
}

fn capture_monitor_wgc(hmon: HMONITOR) -> Result<CapturedImage, String> {
    let interop = capture_item_interop()?;
    // SAFETY: calling CreateForMonitor with a valid HMONITOR.
    let item: GraphicsCaptureItem =
        unsafe { interop.CreateForMonitor(hmon) }.map_err(|e| format!("WGC CreateForMonitor failed: {e}"))?;
    capture_wgc_item(&item)
}

/// GDI `BitBlt` fallback capturing any virtual-screen rectangle from the screen DC.
pub fn capture_screen_rect_gdi(rect: &PixelRect) -> Result<CapturedImage, String> {
    if !rect.is_positive() {
        return Err("capture rectangle must be positive".into());
    }
    let (w, h) = (rect.width, rect.height);
    // SAFETY: acquires desktop DC; released before return.
    let screen_dc = unsafe { GetDC(None) };
    if screen_dc.0.is_null() {
        return Err("GetDC(screen) failed".into());
    }
    let res = (|| {
        // SAFETY: creates compatible memory DC; deleted below.
        let mem_dc = unsafe { CreateCompatibleDC(Some(screen_dc)) };
        if mem_dc.0.is_null() {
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
        let bmp = match unsafe { CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) } {
            Ok(b) if !bits.is_null() => b,
            Ok(b) => {
                // SAFETY: freeing resources.
                unsafe {
                    let _ = DeleteObject(HGDIOBJ(b.0));
                    let _ = DeleteDC(mem_dc);
                }
                return Err("CreateDIBSection returned null bits".into());
            }
            Err(e) => {
                // SAFETY: freeing memory DC.
                let _ = unsafe { DeleteDC(mem_dc) };
                return Err(format!("CreateDIBSection failed: {e}"));
            }
        };
        let blit_ok = {
            // SAFETY: selecting DIB, blitting from screen DC, and restoring previous bitmap.
            unsafe {
                let old = SelectObject(mem_dc, HGDIOBJ(bmp.0));
                let ok =
                    BitBlt(mem_dc, 0, 0, w, h, Some(screen_dc), rect.x, rect.y, SRCCOPY | CAPTUREBLT).is_ok();
                let _ = SelectObject(mem_dc, old);
                ok
            }
        };
        let mut bgra = if blit_ok {
            let n = (w as usize) * (h as usize) * 4;
            // SAFETY: `bits` is valid for `n` bytes while `bmp` is alive.
            unsafe { std::slice::from_raw_parts(bits as *const u8, n) }.to_vec()
        } else {
            Vec::new()
        };
        // SAFETY: deleting temporary GDI bitmap and DC.
        unsafe {
            let _ = DeleteObject(HGDIOBJ(bmp.0));
            let _ = DeleteDC(mem_dc);
        }
        if !blit_ok {
            return Err("BitBlt failed".into());
        }
        for px in bgra.chunks_exact_mut(4) {
            px[3] = 255;
        }
        Ok(CapturedImage { width: w as u32, height: h as u32, bgra })
    })();
    // SAFETY: matches GetDC(None) above.
    let _ = unsafe { ReleaseDC(None, screen_dc) };
    res
}

/// Fallback for occluded windows using `PrintWindow(PW_RENDERFULLCONTENT)`.
fn capture_window_printwindow(hwnd: Hwnd) -> Result<CapturedImage, String> {
    let win_r = winpos::window_rect(hwnd).ok_or_else(|| "window has no rect".to_string())?;
    let vis_r = winpos::visible_frame(hwnd).unwrap_or(win_r);
    if !win_r.is_positive() {
        return Err("window rect is empty".into());
    }
    let (w, h) = (win_r.width, win_r.height);
    // SAFETY: memory DC for PrintWindow target.
    let mem_dc = unsafe { CreateCompatibleDC(None) };
    if mem_dc.0.is_null() {
        return Err("CreateCompatibleDC failed".into());
    }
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
    // SAFETY: valid 32-bit DIB header.
    let bmp = match unsafe { CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) } {
        Ok(b) if !bits.is_null() => b,
        _ => {
            // SAFETY: freeing DC.
            let _ = unsafe { DeleteDC(mem_dc) };
            return Err("CreateDIBSection failed for PrintWindow".into());
        }
    };
    // SAFETY: selecting DIB and calling PrintWindow into it.
    let ok = unsafe {
        let old = SelectObject(mem_dc, HGDIOBJ(bmp.0));
        let ok = PrintWindow(hwnd.raw(), mem_dc, PRINT_WINDOW_FLAGS(PW_RENDERFULLCONTENT)).as_bool();
        let _ = SelectObject(mem_dc, old);
        ok
    };
    let mut bgra = if ok {
        let n = (w as usize) * (h as usize) * 4;
        // SAFETY: `bits` is valid for `n` bytes while `bmp` is alive.
        unsafe { std::slice::from_raw_parts(bits as *const u8, n) }.to_vec()
    } else {
        Vec::new()
    };
    // SAFETY: cleaning up GDI resources.
    unsafe {
        let _ = DeleteObject(HGDIOBJ(bmp.0));
        let _ = DeleteDC(mem_dc);
    }
    if !ok {
        return Err("PrintWindow failed".into());
    }
    for px in bgra.chunks_exact_mut(4) {
        px[3] = 255;
    }
    let full = CapturedImage { width: w as u32, height: h as u32, bgra };
    let insets = FrameInsets::measure(&win_r, &vis_r);
    let crop = PixelRect::new(insets.left, insets.top, vis_r.width, vis_r.height);
    Ok(crop_bgra(&full, &crop).unwrap_or(full))
}

/// Captures a window's tight visible frame (no invisible DWM border/shadow).
/// Uses Windows.Graphics.Capture first, falling back to `PrintWindow` (if occluded) or GDI `BitBlt`.
pub fn capture_window(hwnd: Hwnd, skip_overlays: &[Hwnd]) -> Result<CapturedImage, String> {
    if hwnd.is_null() {
        return Err("no window to capture".into());
    }
    match capture_window_wgc(hwnd) {
        Ok(img) => return Ok(img),
        Err(e) => log::debug!("WGC window capture fell back to GDI: {e}"),
    }
    let vis = winpos::visible_frame(hwnd).ok_or_else(|| "window has no visible frame".to_string())?;
    if winpos::is_occluded(hwnd, &vis, skip_overlays) {
        if let Ok(img) = capture_window_printwindow(hwnd) {
            return Ok(img);
        }
    }
    capture_screen_rect_gdi(&vis).or_else(|gdi_err| {
        log::debug!("GDI screen BitBlt failed ({gdi_err}); falling back to PrintWindow");
        capture_window_printwindow(hwnd)
    })
}

/// Captures a virtual-screen rectangle. When the region lies on a single monitor, tries
/// Windows.Graphics.Capture (`CreateForMonitor`) and crops to `rect`; falls back to GDI `BitBlt`
/// (which also seamlessly handles regions spanning multiple monitors).
pub fn capture_region(rect: &PixelRect) -> Result<CapturedImage, String> {
    if !rect.is_positive() {
        return Err("region is empty".into());
    }
    let mons = monitors::enumerate();
    if let Some(m) = mons.iter().find(|m| m.bounds.contains_rect(rect)) {
        let pt = windows::Win32::Foundation::POINT { x: m.bounds.center().x, y: m.bounds.center().y };
        // SAFETY: MonitorFromPoint has no memory preconditions.
        let hmon = unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) };
        if !hmon.0.is_null() {
            match capture_monitor_wgc(hmon) {
                Ok(full) => {
                    let local = rect.translated(-m.bounds.x, -m.bounds.y);
                    if let Some(cropped) = crop_bgra(&full, &local) {
                        return Ok(cropped);
                    }
                }
                Err(e) => log::debug!("WGC monitor capture fell back to GDI: {e}"),
            }
        }
    }
    capture_screen_rect_gdi(rect)
}
