//! Minimal HTTPS GET via WinHTTP for manual "Check for Updates" (Settings process only;
//! never called by the tray), plus the running Windows version (`RtlGetVersion`).

use crate::util::wide;
use newborg_core::update::{https_parts, FetchOutcome, WindowsVersion};
use std::ffi::c_void;
use windows::core::{PCSTR, PCWSTR};
use windows::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetTimeouts,
    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_REFRESH, WINHTTP_FLAG_SECURE,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};

struct HttpHandle(*mut c_void);

impl HttpHandle {
    fn new(ptr: *mut c_void) -> Option<Self> {
        (!ptr.is_null()).then_some(Self(ptr))
    }
}

impl Drop for HttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: closing a valid WinHTTP handle owned by this guard.
            let _ = unsafe { WinHttpCloseHandle(self.0) };
        }
    }
}

/// Fetches an `https://` URL with WinHTTP: automatic system proxy, no cache, `timeout_secs`
/// timeout, custom User-Agent, and a hard byte cap (`max_bytes`).
pub fn get_https(url: &str, user_agent: &str, timeout_secs: u64, max_bytes: usize) -> FetchOutcome {
    let Some((host, port, path)) = https_parts(url) else {
        return FetchOutcome::Unreachable;
    };
    let ua = wide(user_agent);
    let host_w = wide(&host);
    let verb = wide("GET");
    let path_w = wide(&path);
    let headers = wide("Cache-Control: no-cache\r\nPragma: no-cache\r\nAccept: application/json\r\n");

    // SAFETY: NUL-terminated UTF-16 user agent; null proxy strings with AUTOMATIC_PROXY.
    let Some(session) = HttpHandle::new(unsafe {
        WinHttpOpen(
            PCWSTR(ua.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        )
    }) else {
        return FetchOutcome::Unreachable;
    };

    let ms = timeout_secs.saturating_mul(1000).min(i32::MAX as u64) as i32;
    // SAFETY: `session.0` is a valid WinHTTP session handle.
    let _ = unsafe { WinHttpSetTimeouts(session.0, ms, ms, ms, ms) };

    // SAFETY: `session.0` is valid and `host_w` is NUL-terminated UTF-16.
    let Some(connect) = HttpHandle::new(unsafe { WinHttpConnect(session.0, PCWSTR(host_w.as_ptr()), port, 0) })
    else {
        return FetchOutcome::Unreachable;
    };

    // SAFETY: `connect.0` is valid; HTTPS + refresh (no cache).
    let Some(request) = HttpHandle::new(unsafe {
        WinHttpOpenRequest(
            connect.0,
            PCWSTR(verb.as_ptr()),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE | WINHTTP_FLAG_REFRESH,
        )
    }) else {
        return FetchOutcome::Unreachable;
    };

    // Pass header slice without the trailing NUL so WinHttpSendRequest gets the exact length.
    let header_slice = headers.strip_suffix(&[0]).unwrap_or(&headers);
    // SAFETY: `request.0` is valid; `header_slice` is valid UTF-16 for the duration of the call.
    if unsafe { WinHttpSendRequest(request.0, Some(header_slice), None, 0, 0, 0) }.is_err() {
        return FetchOutcome::Unreachable;
    }
    // SAFETY: `request.0` has a sent request.
    if unsafe { WinHttpReceiveResponse(request.0, std::ptr::null_mut()) }.is_err() {
        return FetchOutcome::Unreachable;
    }

    let mut status: u32 = 0;
    let mut status_len: u32 = std::mem::size_of::<u32>() as u32;
    let mut index: u32 = 0;
    // SAFETY: querying numeric HTTP status code into `status` (4-byte u32).
    if unsafe {
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status as *mut u32 as *mut c_void),
            &mut status_len,
            &mut index,
        )
    }
    .is_err()
    {
        return FetchOutcome::Unreachable;
    }

    let mut body = Vec::new();
    let mut truncated = false;
    loop {
        let mut avail: u32 = 0;
        // SAFETY: `request.0` has received its response.
        if unsafe { WinHttpQueryDataAvailable(request.0, &mut avail) }.is_err() {
            return FetchOutcome::Unreachable;
        }
        if avail == 0 {
            break;
        }
        if body.len() >= max_bytes {
            truncated = true;
            break;
        }
        let room = max_bytes.saturating_sub(body.len());
        let to_read = (avail as usize).min(room).min(16 * 1024);
        let start = body.len();
        body.resize(start + to_read, 0);
        let mut read: u32 = 0;
        // SAFETY: `body[start..start + to_read]` is valid writable memory for `to_read` bytes.
        if unsafe {
            WinHttpReadData(
                request.0,
                body[start..].as_mut_ptr() as *mut c_void,
                to_read as u32,
                &mut read,
            )
        }
        .is_err()
        {
            return FetchOutcome::Unreachable;
        }
        body.truncate(start + read as usize);
        if read == 0 {
            break;
        }
    }

    FetchOutcome::Response { status, body, truncated }
}

/// True running Windows version (`major.minor.build`) via `ntdll!RtlGetVersion`, unaffected by
/// manifest compatibility shims. Falls back to 10.0.19041 (the package minimum) on error.
pub fn windows_version() -> WindowsVersion {
    #[repr(C)]
    struct OsVersionInfoW {
        size: u32,
        major: u32,
        minor: u32,
        build: u32,
        platform_id: u32,
        csd_version: [u16; 128],
    }
    type RtlGetVersionFn = unsafe extern "system" fn(*mut OsVersionInfoW) -> i32;

    let dll = wide("ntdll.dll");
    // SAFETY: ntdll.dll is always loaded in every Windows process; searching System32 only.
    let Ok(module) = (unsafe { LoadLibraryExW(PCWSTR(dll.as_ptr()), None, LOAD_LIBRARY_SEARCH_SYSTEM32) })
    else {
        return WindowsVersion::new(10, 0, 19041);
    };
    // SAFETY: NUL-terminated ASCII symbol name in ntdll.dll.
    let Some(proc) = (unsafe { GetProcAddress(module, PCSTR(c"RtlGetVersion".as_ptr() as *const u8)) }) else {
        return WindowsVersion::new(10, 0, 19041);
    };
    let mut info = OsVersionInfoW {
        size: std::mem::size_of::<OsVersionInfoW>() as u32,
        major: 0,
        minor: 0,
        build: 0,
        platform_id: 0,
        csd_version: [0; 128],
    };
    // SAFETY: `RtlGetVersion` has signature `NTSTATUS (PRTL_OSVERSIONINFOW)` and writes into
    // `info` whose `size` field is initialized above.
    let status = unsafe {
        let f: RtlGetVersionFn = std::mem::transmute(proc);
        f(&mut info)
    };
    if status == 0 && info.major > 0 {
        WindowsVersion::new(info.major, info.minor, info.build)
    } else {
        WindowsVersion::new(10, 0, 19041)
    }
}
