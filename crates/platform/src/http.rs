//! Minimal HTTPS GET via WinHTTP for manual "Check for Updates" (Settings process only; never
//! called by the tray; allowlisted URLs only, own redirect handling, one deadline for the whole
//! fetch), plus the running Windows version (`RtlGetVersion`).

use crate::util::wide;
use newborg_core::update::{
    https_parts, remaining_budget_ms, resolve_redirect, FetchOutcome, WindowsVersion, MAX_REDIRECTS,
};
use std::ffi::c_void;
use std::time::Instant;
use windows::core::{PCSTR, PCWSTR};
use windows::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetOption,
    WinHttpSetTimeouts, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_REFRESH, WINHTTP_FLAG_SECURE,
    WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_NEVER, WINHTTP_QUERY_FLAG_NUMBER,
    WINHTTP_QUERY_LOCATION, WINHTTP_QUERY_STATUS_CODE,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};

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

/// One request's result: a final response, or a redirect to follow.
enum Hop {
    Done(FetchOutcome),
    Redirect(String),
}

/// Fetches an `https://` URL with WinHTTP: automatic system proxy, no cache, custom User-Agent,
/// a hard byte cap (`max_bytes`) and a `timeout_secs` deadline for the whole fetch (every hop,
/// connect, send and read together).
///
/// Only URLs for which `allowed` returns true are ever requested. WinHTTP's automatic redirects
/// are turned off (`WINHTTP_OPTION_REDIRECT_POLICY_NEVER`); a 301/302/303/307/308 is followed
/// here, at most [`MAX_REDIRECTS`] times, and only to an allowed `https://` URL. Anything else
/// is [`FetchOutcome::Refused`].
pub fn get_https(
    url: &str,
    user_agent: &str,
    timeout_secs: u64,
    max_bytes: usize,
    allowed: fn(&str) -> bool,
) -> FetchOutcome {
    if !allowed(url) {
        return FetchOutcome::Refused;
    }
    let started = Instant::now();
    let ua = wide(user_agent);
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
    let never = WINHTTP_OPTION_REDIRECT_POLICY_NEVER.to_ne_bytes();
    // SAFETY: `session.0` is valid; the option takes a DWORD.
    if unsafe { WinHttpSetOption(Some(session.0), WINHTTP_OPTION_REDIRECT_POLICY, Some(&never)) }.is_err() {
        return FetchOutcome::Unreachable;
    }

    let mut current = url.to_string();
    for hop in 0..=MAX_REDIRECTS {
        match fetch_once(&session, &current, started, timeout_secs, max_bytes) {
            Hop::Done(outcome) => return outcome,
            Hop::Redirect(location) => {
                let next = resolve_redirect(&current, &location).filter(|n| allowed(n));
                match next {
                    Some(next) if hop < MAX_REDIRECTS => current = next,
                    _ => return FetchOutcome::Refused,
                }
            }
        }
    }
    FetchOutcome::Refused
}

/// Applies the time left of the whole-fetch deadline to every WinHTTP timeout of `request`.
/// False once the deadline has passed.
fn arm_deadline(request: &HttpHandle, started: Instant, timeout_secs: u64) -> bool {
    let elapsed = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let Some(ms) = remaining_budget_ms(elapsed, timeout_secs) else {
        return false;
    };
    // SAFETY: `request.0` is a valid WinHTTP request handle.
    unsafe { WinHttpSetTimeouts(request.0, ms, ms, ms, ms) }.is_ok()
}

fn fetch_once(session: &HttpHandle, url: &str, started: Instant, timeout_secs: u64, max_bytes: usize) -> Hop {
    let unreachable = Hop::Done(FetchOutcome::Unreachable);
    let Some((host, port, path)) = https_parts(url) else {
        return Hop::Done(FetchOutcome::Refused);
    };
    let host_w = wide(&host);
    let verb = wide("GET");
    let path_w = wide(&path);
    let headers = wide("Cache-Control: no-cache\r\nPragma: no-cache\r\nAccept: application/json\r\n");

    // SAFETY: `session.0` is valid and `host_w` is NUL-terminated UTF-16.
    let Some(connect) =
        HttpHandle::new(unsafe { WinHttpConnect(session.0, PCWSTR(host_w.as_ptr()), port, 0) })
    else {
        return unreachable;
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
        return unreachable;
    };

    // Pass header slice without the trailing NUL so WinHttpSendRequest gets the exact length.
    let header_slice = headers.strip_suffix(&[0]).unwrap_or(&headers);
    if !arm_deadline(&request, started, timeout_secs) {
        return unreachable;
    }
    // SAFETY: `request.0` is valid; `header_slice` is valid UTF-16 for the duration of the call.
    if unsafe { WinHttpSendRequest(request.0, Some(header_slice), None, 0, 0, 0) }.is_err() {
        return unreachable;
    }
    if !arm_deadline(&request, started, timeout_secs) {
        return unreachable;
    }
    // SAFETY: `request.0` has a sent request.
    if unsafe { WinHttpReceiveResponse(request.0, std::ptr::null_mut()) }.is_err() {
        return unreachable;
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
        return unreachable;
    }

    if matches!(status, 301 | 302 | 303 | 307 | 308) {
        let mut buf = [0u16; 2048];
        let mut len = std::mem::size_of_val(&buf) as u32;
        let mut index: u32 = 0;
        // SAFETY: `buf` is writable for `len` bytes; WinHTTP writes the Location header text.
        let ok = unsafe {
            WinHttpQueryHeaders(
                request.0,
                WINHTTP_QUERY_LOCATION,
                PCWSTR::null(),
                Some(buf.as_mut_ptr() as *mut c_void),
                &mut len,
                &mut index,
            )
        }
        .is_ok();
        if !ok {
            return Hop::Done(FetchOutcome::Refused);
        }
        let chars = (len as usize / 2).min(buf.len());
        return Hop::Redirect(String::from_utf16_lossy(&buf[..chars]));
    }

    let mut body = Vec::new();
    let mut truncated = false;
    loop {
        if !arm_deadline(&request, started, timeout_secs) {
            return unreachable;
        }
        let mut avail: u32 = 0;
        // SAFETY: `request.0` has received its response.
        if unsafe { WinHttpQueryDataAvailable(request.0, &mut avail) }.is_err() {
            return unreachable;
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
            WinHttpReadData(request.0, body[start..].as_mut_ptr() as *mut c_void, to_read as u32, &mut read)
        }
        .is_err()
        {
            return unreachable;
        }
        body.truncate(start + read as usize);
        if read == 0 {
            break;
        }
    }

    Hop::Done(FetchOutcome::Response { status, body, truncated })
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
    // ntdll.dll is mapped into every process, so take the existing module handle: no load, no
    // reference count, nothing to free (LoadLibraryExW added a reference that was never freed).
    // SAFETY: NUL-terminated module name; the returned handle stays valid for the process.
    let Ok(module) = (unsafe { GetModuleHandleW(PCWSTR(dll.as_ptr())) }) else {
        return WindowsVersion::new(10, 0, 19041);
    };
    // SAFETY: NUL-terminated ASCII symbol name in ntdll.dll.
    let Some(proc) = (unsafe { GetProcAddress(module, PCSTR(c"RtlGetVersion".as_ptr() as *const u8)) })
    else {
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
