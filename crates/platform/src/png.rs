//! WIC (Windows Imaging Component) PNG encoder: converts top-down 32-bit BGRA buffers to PNG
//! bytes with zero third-party image crates.

use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_ContainerFormatPng, GUID_WICPixelFormat32bppBGRA, IWICImagingFactory,
    WICBitmapEncoderNoCache,
};
use windows::Win32::System::Com::StructuredStorage::{CreateStreamOnHGlobal, GetHGlobalFromStream};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};

/// Encodes a top-down 32-bit BGRA image (`bgra.len() >= width * height * 4`) to PNG bytes.
pub fn encode_bgra(width: u32, height: u32, bgra: &[u8]) -> Result<Vec<u8>, String> {
    if width == 0 || height == 0 {
        return Err("cannot encode empty image".into());
    }
    let stride = width.checked_mul(4).ok_or_else(|| "image stride overflow".to_string())?;
    let expected =
        (stride as usize).checked_mul(height as usize).ok_or_else(|| "image size overflow".to_string())?;
    if bgra.len() < expected {
        return Err("BGRA buffer smaller than dimensions".into());
    }

    // SAFETY: COM is initialized on the calling thread (`ComGuard::init_sta`); CLSID_WICImagingFactory
    // creates the standard in-process WIC imaging factory.
    let factory: IWICImagingFactory =
        unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
            .map_err(|e| format!("WIC factory creation failed: {e}"))?;

    // SAFETY: allocates an in-memory IStream backed by an HGLOBAL freed when the stream drops.
    let stream = unsafe { CreateStreamOnHGlobal(Default::default(), true) }
        .map_err(|e| format!("CreateStreamOnHGlobal failed: {e}"))?;

    // SAFETY: standard WIC encoder pipeline on our factory and stream.
    let encoder = unsafe { factory.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null()) }
        .map_err(|e| format!("WIC CreateEncoder failed: {e}"))?;
    // SAFETY: initializes the encoder onto our memory stream.
    unsafe { encoder.Initialize(&stream, WICBitmapEncoderNoCache) }
        .map_err(|e| format!("WIC encoder Initialize failed: {e}"))?;

    let mut frame = None;
    let mut props = None;
    // SAFETY: valid out-pointers for the new PNG frame and property bag.
    unsafe { encoder.CreateNewFrame(&mut frame, &mut props) }
        .map_err(|e| format!("WIC CreateNewFrame failed: {e}"))?;
    let frame = frame.ok_or_else(|| "WIC returned no frame".to_string())?;

    // SAFETY: configuring and writing pixels into the new PNG frame.
    unsafe {
        frame.Initialize(props.as_ref()).map_err(|e| format!("WIC frame Initialize failed: {e}"))?;
        frame.SetSize(width, height).map_err(|e| format!("WIC SetSize failed: {e}"))?;
        let mut fmt = GUID_WICPixelFormat32bppBGRA;
        frame.SetPixelFormat(&mut fmt).map_err(|e| format!("WIC SetPixelFormat failed: {e}"))?;
        frame
            .WritePixels(height, stride, &bgra[..expected])
            .map_err(|e| format!("WIC WritePixels failed: {e}"))?;
        frame.Commit().map_err(|e| format!("WIC frame Commit failed: {e}"))?;
        encoder.Commit().map_err(|e| format!("WIC encoder Commit failed: {e}"))?;
    }

    // Read the encoded PNG bytes back from the underlying HGLOBAL.
    // SAFETY: `stream` was created by CreateStreamOnHGlobal, so GetHGlobalFromStream succeeds.
    let hglobal =
        unsafe { GetHGlobalFromStream(&stream) }.map_err(|e| format!("GetHGlobalFromStream failed: {e}"))?;
    // SAFETY: locking the HGLOBAL for read access and unlocking immediately after copying.
    let size = unsafe { GlobalSize(hglobal) };
    // SAFETY: locking the HGLOBAL; returns null on failure.
    let ptr = unsafe { GlobalLock(hglobal) };
    if ptr.is_null() {
        return Err("GlobalLock failed on PNG stream".into());
    }
    // SAFETY: `ptr` is valid for `size` bytes while locked.
    let bytes = unsafe { std::slice::from_raw_parts(ptr as *const u8, size) }.to_vec();
    // SAFETY: matches GlobalLock above.
    let _ = unsafe { GlobalUnlock(hglobal) };

    if bytes.is_empty() {
        return Err("WIC produced empty PNG".into());
    }
    Ok(bytes)
}
