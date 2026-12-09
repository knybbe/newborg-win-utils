//! Top-level window queries and placement with DWM invisible-border compensation.

use crate::guard::ffi_guard;
use crate::png;
use crate::process;
use crate::util::{from_wide, rect_from, Hwnd};
use newborg_core::diagnostics::WindowDumpEntry;
use newborg_core::geometry::PixelRect;
use newborg_core::placement::FrameInsets;
use newborg_core::target::{self, TargetCandidate};
use std::ffi::c_void;
use windows::core::{BOOL, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, BITMAPINFO, BITMAPINFOHEADER,
    BI_RGB, DIB_RGB_COLORS,
};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_FORMAT,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DrawIconEx, EnumWindows, GetAncestor, GetClassLongPtrW, GetClassNameW, GetForegroundWindow,
    GetShellWindow, GetWindowLongPtrW, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, IsIconic,
    IsWindowVisible, IsZoomed, SendMessageTimeoutW, SetForegroundWindow, SetWindowPos, ShowWindow,
    WindowFromPoint, DI_NORMAL, GA_ROOT, GCLP_HICON, GCLP_HICONSM, GWL_EXSTYLE, GWL_STYLE, HICON,
    HWND_NOTOPMOST, HWND_TOPMOST, ICON_BIG, ICON_SMALL, ICON_SMALL2, SMTO_ABORTIFHUNG, SWP_ASYNCWINDOWPOS,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER, SW_RESTORE, WM_GETICON,
    WS_CHILD, WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
};

pub fn foreground_window() -> Hwnd {
    // SAFETY: no preconditions; GetAncestor tolerates a null/stale handle.
    unsafe {
        let f = GetForegroundWindow();
        if f.0.is_null() {
            return Hwnd::NULL;
        }
        let root = GetAncestor(f, GA_ROOT);
        Hwnd::from_raw(if root.0.is_null() { f } else { root })
    }
}

/// Top-level root ancestor of `h` (or `h` itself if already top-level / null).
pub fn root_window(h: Hwnd) -> Hwnd {
    if h.is_null() {
        return Hwnd::NULL;
    }
    // SAFETY: GetAncestor tolerates stale handles.
    let root = unsafe { GetAncestor(h.raw(), GA_ROOT) };
    if root.0.is_null() {
        h
    } else {
        Hwnd::from_raw(root)
    }
}

/// Top-level window under a physical-pixel screen point (null if none).
pub fn window_at(x: i32, y: i32) -> Hwnd {
    // SAFETY: WindowFromPoint/GetAncestor have no preconditions and tolerate null handles.
    unsafe {
        let w = WindowFromPoint(POINT { x, y });
        if w.0.is_null() {
            return Hwnd::NULL;
        }
        let root = GetAncestor(w, GA_ROOT);
        Hwnd::from_raw(if root.0.is_null() { w } else { root })
    }
}

pub fn activate(h: Hwnd) -> bool {
    // SAFETY: may fail (foreground lock); harmless.
    unsafe { SetForegroundWindow(h.raw()).as_bool() }
}

pub fn window_rect(h: Hwnd) -> Option<PixelRect> {
    let mut r = RECT::default();
    // SAFETY: valid out-pointer; stale handles fail.
    unsafe { GetWindowRect(h.raw(), &mut r) }.ok().map(|_| rect_from(&r))
}

/// The visible frame (DWM extended frame bounds), falling back to the window rect.
pub fn visible_frame(h: Hwnd) -> Option<PixelRect> {
    let mut r = RECT::default();
    // SAFETY: DWMWA_EXTENDED_FRAME_BOUNDS writes one RECT; size passed matches.
    let ok = unsafe {
        DwmGetWindowAttribute(
            h.raw(),
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut r as *mut RECT as *mut _,
            std::mem::size_of::<RECT>() as u32,
        )
    }
    .is_ok();
    if ok && r.right > r.left && r.bottom > r.top {
        Some(rect_from(&r))
    } else {
        window_rect(h)
    }
}

pub fn class_name(h: Hwnd) -> String {
    let mut buf = [0u16; 128];
    // SAFETY: buffer length passed matches the slice.
    let n = unsafe { GetClassNameW(h.raw(), &mut buf) };
    from_wide(&buf[..n.max(0) as usize])
}

pub fn title(h: Hwnd) -> String {
    let mut buf = [0u16; 256];
    // SAFETY: buffer length passed matches the slice.
    let n = unsafe { GetWindowTextW(h.raw(), &mut buf) };
    from_wide(&buf[..n.max(0) as usize])
}

fn style(h: Hwnd) -> u32 {
    // SAFETY: reading window longs of any window is allowed.
    unsafe { GetWindowLongPtrW(h.raw(), GWL_STYLE) as u32 }
}

fn ex_style(h: Hwnd) -> u32 {
    // SAFETY: as above.
    unsafe { GetWindowLongPtrW(h.raw(), GWL_EXSTYLE) as u32 }
}

pub fn is_cloaked(h: Hwnd) -> bool {
    let mut v: u32 = 0;
    // SAFETY: DWMWA_CLOAKED writes one DWORD.
    let ok =
        unsafe { DwmGetWindowAttribute(h.raw(), DWMWA_CLOAKED, &mut v as *mut u32 as *mut _, 4) }.is_ok();
    ok && v != 0
}

pub fn is_visible(h: Hwnd) -> bool {
    // SAFETY: tolerates stale handles.
    unsafe { IsWindowVisible(h.raw()).as_bool() }
}

pub fn is_minimized(h: Hwnd) -> bool {
    // SAFETY: tolerates stale handles.
    unsafe { IsIconic(h.raw()).as_bool() }
}

pub fn is_maximized(h: Hwnd) -> bool {
    // SAFETY: tolerates stale handles.
    unsafe { IsZoomed(h.raw()).as_bool() }
}

/// Executable file name (e.g. `"notepad.exe"`) of the process owning `h`.
pub fn process_exe_name(h: Hwnd) -> Option<String> {
    let mut pid = 0u32;
    // SAFETY: valid out-pointer; stale handles leave pid = 0.
    unsafe { GetWindowThreadProcessId(h.raw(), Some(&mut pid)) };
    if pid == 0 {
        return None;
    }
    // SAFETY: limited query right; handle is closed immediately below.
    let proc_handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let mut buf = [0u16; 512];
    let mut len = buf.len() as u32;
    // SAFETY: `buf` is writable with capacity `len` u16 elements.
    let ok = unsafe {
        QueryFullProcessImageNameW(proc_handle, PROCESS_NAME_FORMAT(0), PWSTR(buf.as_mut_ptr()), &mut len)
    }
    .is_ok();
    // SAFETY: closing the handle opened above.
    let _ = unsafe { CloseHandle(proc_handle) };
    if !ok || len == 0 {
        return None;
    }
    let full = from_wide(&buf[..(len as usize).min(buf.len())]);
    std::path::Path::new(&full).file_name().and_then(|n| n.to_str()).map(|s| s.to_string())
}

/// Friendly app name for the flyout target window card (process stem, with fallback to class).
pub fn app_display_name(h: Hwnd) -> String {
    if let Some(exe) = process_exe_name(h) {
        let stem = std::path::Path::new(&exe).file_stem().and_then(|s| s.to_str()).unwrap_or(&exe);
        if !stem.is_empty() {
            // Capitalise all-lowercase stems like "notepad" -> "Notepad", preserving mixed case like "Code".
            if stem.chars().all(|c| !c.is_uppercase()) {
                let mut chars = stem.chars();
                if let Some(first) = chars.next() {
                    let mut pretty = first.to_uppercase().to_string();
                    pretty.push_str(chars.as_str());
                    return pretty;
                }
            }
            return stem.to_string();
        }
    }
    let cls = class_name(h);
    if cls.is_empty() {
        "Application".into()
    } else {
        cls
    }
}

/// True when `h` belongs to `newborg-win-utils.exe` or `newborg-settings.exe`.
pub fn is_newborg_window(h: Hwnd) -> bool {
    if h.is_null() {
        return false;
    }
    let mut pid = 0u32;
    // SAFETY: valid out-pointer.
    unsafe { GetWindowThreadProcessId(h.raw(), Some(&mut pid)) };
    // SAFETY: no preconditions.
    if pid != 0 && pid == unsafe { GetCurrentProcessId() } {
        return true;
    }
    process_exe_name(h).is_some_and(|exe| target::is_our_exe_name(&exe))
}

/// True when `h` is a normal non-Newborg, non-shell visible top-level window that the tray should
/// remember as the target for flyout / Window Menu / screenshot actions.
pub fn is_trackable_target(h: Hwnd) -> bool {
    if h.is_null() || !crate::window::is_window(h) {
        return false;
    }
    let mut pid = 0u32;
    // SAFETY: valid out-pointer.
    unsafe { GetWindowThreadProcessId(h.raw(), Some(&mut pid)) };
    // SAFETY: no preconditions.
    let is_own_process = pid != 0 && pid == unsafe { GetCurrentProcessId() };
    // SAFETY: no preconditions.
    let is_shell_window = h.raw() == unsafe { GetShellWindow() };
    let class = class_name(h);
    let visible = is_visible(h);
    let minimized = is_minimized(h);
    let cloaked = is_cloaked(h);
    let (st, ex) = (style(h), ex_style(h));
    let is_child = st & WS_CHILD.0 != 0;
    let is_tool_window = ex & WS_EX_TOOLWINDOW.0 != 0;
    let is_no_activate = ex & WS_EX_NOACTIVATE.0 != 0;
    let is_transparent = ex & WS_EX_TRANSPARENT.0 != 0;

    // Fast-path skip of `OpenProcess` / `DwmGetWindowAttribute(EXTENDED_FRAME_BOUNDS)` when the
    // pure predicate already rejects on cheap flags or class name (taskbar/overflow/tooltips).
    let cheap_candidate = TargetCandidate {
        is_valid: true,
        is_shell_window,
        is_own_process,
        exe_name: None,
        class_name: &class,
        visible,
        minimized,
        cloaked,
        is_child,
        is_tool_window,
        is_no_activate,
        is_transparent,
        has_positive_bounds: true,
    };
    if !target::is_trackable_target(&cheap_candidate) {
        return false;
    }

    let exe = process_exe_name(h);
    let has_positive_bounds = visible_frame(h).is_some_and(|r| r.is_positive());
    let candidate = TargetCandidate { exe_name: exe.as_deref(), has_positive_bounds, ..cheap_candidate };
    target::is_trackable_target(&candidate)
}

/// Extracts `h`'s window icon as a square RGBA PNG (`size × size`), if cheaply available.
pub fn extract_window_icon_png(h: Hwnd, size: u32) -> Option<Vec<u8>> {
    if h.is_null() || size == 0 || size > 128 {
        return None;
    }
    let mut icon = HICON::default();
    for kind in [ICON_BIG, ICON_SMALL2, ICON_SMALL] {
        let mut res: usize = 0;
        // SAFETY: synchronous timeout-bounded WM_GETICON query; stale handles fail gracefully.
        let ok = unsafe {
            SendMessageTimeoutW(
                h.raw(),
                WM_GETICON,
                WPARAM(kind as usize),
                LPARAM(0),
                SMTO_ABORTIFHUNG,
                80,
                Some(&mut res),
            )
        };
        if ok.0 != 0 && res != 0 {
            icon = HICON(res as *mut c_void);
            break;
        }
    }
    if icon.0.is_null() {
        for idx in [GCLP_HICON, GCLP_HICONSM] {
            // SAFETY: reading class icon handle of a window is permitted.
            let raw = unsafe { GetClassLongPtrW(h.raw(), idx) };
            if raw != 0 {
                icon = HICON(raw as *mut c_void);
                break;
            }
        }
    }
    if icon.0.is_null() {
        return None;
    }

    let sz = size as i32;
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: sz,
            biHeight: -sz, // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut c_void = std::ptr::null_mut();
    // SAFETY: creating a temporary memory DC and top-down 32-bpp DIB; cleaned up before returning.
    let dc = unsafe { CreateCompatibleDC(None) };
    if dc.is_invalid() {
        return None;
    }
    // SAFETY: `bmi` is a valid BITMAPINFO; `bits` receives the DIB pixel pointer.
    let bmp = unsafe { CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) };
    let Ok(bmp) = bmp else {
        // SAFETY: cleaning up DC on failure.
        let _ = unsafe { DeleteDC(dc) };
        return None;
    };
    if bits.is_null() {
        // SAFETY: cleaning up GDI objects.
        unsafe {
            let _ = DeleteObject(bmp.into());
            let _ = DeleteDC(dc);
        }
        return None;
    }
    let byte_len = (size as usize) * (size as usize) * 4;
    // SAFETY: `bits` points to `byte_len` writable bytes of the DIB.
    unsafe {
        std::ptr::write_bytes(bits as *mut u8, 0, byte_len);
    }
    // SAFETY: selecting our DIB into our memory DC, drawing the icon, and restoring.
    let old = unsafe { SelectObject(dc, bmp.into()) };
    // SAFETY: `dc` has the DIB selected; `icon` is a non-null HICON from the target window.
    let drawn = unsafe { DrawIconEx(dc, 0, 0, icon, sz, sz, 0, None, DI_NORMAL) }.is_ok();
    let mut bgra = Vec::new();
    if drawn {
        // SAFETY: reading `byte_len` bytes from the live DIB before releasing it.
        let slice = unsafe { std::slice::from_raw_parts(bits as *const u8, byte_len) };
        bgra.extend_from_slice(slice);
    }
    // SAFETY: restoring previous object and freeing DIB + memory DC.
    unsafe {
        let _ = SelectObject(dc, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(dc);
    }
    if !drawn || bgra.is_empty() {
        return None;
    }
    // Legacy non-alpha icons draw RGB with alpha = 0; fix up or bail if completely empty.
    let has_alpha = bgra.chunks_exact(4).any(|px| px[3] != 0);
    if !has_alpha {
        let mut any_rgb = false;
        for px in bgra.chunks_exact_mut(4) {
            if px[0] != 0 || px[1] != 0 || px[2] != 0 {
                px[3] = 255;
                any_rgb = true;
            }
        }
        if !any_rgb {
            return None;
        }
    }
    png::encode_bgra(size, size, &bgra).ok()
}

/// Why a window must not be snapped/moved, or `None` when it may be.
pub fn unsnappable_reason(h: Hwnd) -> Option<&'static str> {
    if h.is_null() || !crate::window::is_window(h) {
        return Some("gone");
    }
    // SAFETY: no preconditions.
    if h.raw() == unsafe { GetShellWindow() } {
        return Some("desktop");
    }
    if !is_visible(h) {
        return Some("hidden");
    }
    let (st, ex) = (style(h), ex_style(h));
    if st & WS_CHILD.0 != 0 {
        return Some("child window");
    }
    if ex & WS_EX_TOOLWINDOW.0 != 0 && ex & WS_EX_APPWINDOW.0 == 0 {
        return Some("tool window");
    }
    if ex & WS_EX_NOACTIVATE.0 != 0 && ex & WS_EX_TRANSPARENT.0 != 0 {
        return Some("overlay");
    }
    if is_cloaked(h) {
        return Some("cloaked");
    }
    let class = class_name(h);
    if target::is_ignored_system_class(&class) {
        return Some("shell window");
    }
    if process::window_is_elevated_above_us(h) {
        return Some("elevated (run as administrator)");
    }
    None
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlaceResult {
    /// Visible frame read back right after applying (may still change; verify later).
    pub visible: Option<PixelRect>,
}

/// Moves and sizes `h` so its *visible* frame becomes `target`: restore if maximised/minimised,
/// move first (the window may change DPI when crossing monitors), re-measure the invisible
/// borders, then set the final rectangle.
pub fn place_visible(h: Hwnd, target: &PixelRect) -> windows::core::Result<PlaceResult> {
    if is_maximized(h) || is_minimized(h) {
        // SAFETY: tolerates stale handles.
        let _ = unsafe { ShowWindow(h.raw(), SW_RESTORE) };
    }
    let flags = SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER;
    let insets = measure_insets(h);
    let outer = insets.outer_for_visible(target);
    // SAFETY: SetWindowPos on another process' top-level window is permitted (UIPI blocks only
    // higher-integrity targets, which `unsnappable_reason` filters; failures return Err).
    unsafe { SetWindowPos(h.raw(), None, outer.x, outer.y, 0, 0, flags | SWP_NOSIZE) }?;
    let insets = measure_insets(h);
    let outer = insets.outer_for_visible(target);
    // SAFETY: as above.
    unsafe { SetWindowPos(h.raw(), None, outer.x, outer.y, outer.width, outer.height, flags) }?;
    Ok(PlaceResult { visible: visible_frame(h) })
}

/// Same as `place_visible` but only re-applies the final rectangle (verification retries).
pub fn reapply_visible(h: Hwnd, target: &PixelRect) -> windows::core::Result<()> {
    let outer = measure_insets(h).outer_for_visible(target);
    // SAFETY: as in `place_visible`.
    unsafe {
        SetWindowPos(
            h.raw(),
            None,
            outer.x,
            outer.y,
            outer.width,
            outer.height,
            SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
        )
    }
}

pub fn measure_insets(h: Hwnd) -> FrameInsets {
    match (window_rect(h), visible_frame(h)) {
        (Some(w), Some(v)) => FrameInsets::measure(&w, &v),
        _ => FrameInsets::default(),
    }
}

pub fn is_topmost(h: Hwnd) -> bool {
    ex_style(h) & WS_EX_TOPMOST.0 != 0
}

pub fn set_topmost(h: Hwnd, on: bool) -> bool {
    let after = if on { HWND_TOPMOST } else { HWND_NOTOPMOST };
    // SAFETY: z-order change only.
    unsafe {
        SetWindowPos(
            h.raw(),
            Some(after),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
        )
    }
    .is_ok()
}

struct EnumState {
    out: Vec<(Hwnd, PixelRect)>,
    skip: Vec<Hwnd>,
}

extern "system" fn enum_proc(h: HWND, data: LPARAM) -> BOOL {
    ffi_guard(BOOL(1), || {
        // SAFETY: `data` is the address of the EnumState owned by `visible_windows` for the
        // duration of the synchronous EnumWindows call.
        let Some(st) = (unsafe { (data.0 as *mut EnumState).as_mut() }) else { return BOOL(0) };
        let w = Hwnd::from_raw(h);
        if st.skip.contains(&w) || !is_visible(w) || is_minimized(w) || is_cloaked(w) {
            return BOOL(1);
        }
        let ex = ex_style(w);
        if ex & WS_EX_TOOLWINDOW.0 != 0 && ex & WS_EX_APPWINDOW.0 == 0 {
            return BOOL(1);
        }
        if ex & WS_EX_TRANSPARENT.0 != 0 {
            return BOOL(1);
        }
        if let Some(r) = visible_frame(w) {
            if r.is_positive() {
                st.out.push((w, r));
            }
        }
        BOOL(1)
    })
}

/// Visible top-level windows in z-order (topmost first), excluding `skip`.
pub fn visible_windows(skip: &[Hwnd]) -> Vec<(Hwnd, PixelRect)> {
    let mut st = EnumState { out: Vec::new(), skip: skip.to_vec() };
    // SAFETY: the callback only touches `st`, which outlives the call.
    let _ = unsafe { EnumWindows(Some(enum_proc), LPARAM(&mut st as *mut EnumState as isize)) };
    st.out
}

/// Trackable top-level windows in z-order (topmost first), stopping after the first window of the
/// normal (non-topmost) band. Input for `newborg_core::target::choose_flyout_target`.
pub fn z_ordered_targets() -> Vec<newborg_core::target::ZEntry> {
    let mut out = Vec::new();
    for (h, _) in visible_windows(&[]) {
        // Windows that cannot be activated (WS_EX_NOACTIVATE: XAML popup bridges, IME and
        // tooltip-like popups) are never what the user "last used", even when they sit on top.
        if ex_style(h) & WS_EX_NOACTIVATE.0 != 0 || !is_trackable_target(h) {
            continue;
        }
        let topmost = is_topmost(h);
        out.push(newborg_core::target::ZEntry { id: h.as_u64(), topmost });
        if !topmost {
            break;
        }
    }
    out
}

/// True when another visible window above `h` overlaps `rect` (capture needs PrintWindow).
pub fn is_occluded(h: Hwnd, rect: &PixelRect, skip: &[Hwnd]) -> bool {
    for (w, r) in visible_windows(skip) {
        if w == h {
            return false;
        }
        if r.intersects(rect) && !target::is_ignored_system_class(&class_name(w)) {
            return true;
        }
    }
    false
}

extern "system" fn dump_enum_proc(h: HWND, data: LPARAM) -> BOOL {
    ffi_guard(BOOL(1), || {
        // SAFETY: `data` points to the `Vec<WindowDumpEntry>` owned by `dump_all_windows` for the
        // duration of the synchronous `EnumWindows` call.
        let Some(out) = (unsafe { (data.0 as *mut Vec<WindowDumpEntry>).as_mut() }) else {
            return BOOL(0);
        };
        let w = Hwnd::from_raw(h);
        let mut pid = 0u32;
        // SAFETY: valid out-pointer.
        unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
        out.push(WindowDumpEntry {
            hwnd: w.as_u64(),
            pid,
            exe: process_exe_name(w),
            class: class_name(w),
            title: title(w),
            visible: is_visible(w),
            minimized: is_minimized(w),
            maximized: is_maximized(w),
            cloaked: is_cloaked(w),
            elevated: process::window_is_elevated_above_us(w),
            window_rect: window_rect(w),
            dwm_frame: visible_frame(w),
            unsnappable_reason: unsnappable_reason(w).map(str::to_string),
        });
        BOOL(1)
    })
}

/// Enumerates all top-level windows in z-order for `--dump-windows` (#56).
pub fn dump_all_windows() -> Vec<WindowDumpEntry> {
    let mut out = Vec::new();
    // SAFETY: `dump_enum_proc` only accesses `out`, which outlives the synchronous EnumWindows call.
    let _ =
        unsafe { EnumWindows(Some(dump_enum_proc), LPARAM(&mut out as *mut Vec<WindowDumpEntry> as isize)) };
    out
}
