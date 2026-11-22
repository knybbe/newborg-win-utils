//! Top-level window queries and placement with DWM invisible-border compensation.

use crate::guard::ffi_guard;
use crate::process;
use crate::util::{from_wide, rect_from, Hwnd};
use newborg_core::geometry::PixelRect;
use newborg_core::placement::FrameInsets;
use windows::core::BOOL;
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetAncestor, GetClassNameW, GetForegroundWindow, GetShellWindow, GetWindowLongPtrW,
    GetWindowRect, GetWindowTextW, IsIconic, IsWindowVisible, IsZoomed, SetForegroundWindow, SetWindowPos,
    ShowWindow, WindowFromPoint, GA_ROOT, GWL_EXSTYLE, GWL_STYLE, HWND_NOTOPMOST, HWND_TOPMOST,
    SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER, SW_RESTORE,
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

const SHELL_CLASSES: [&str; 6] = [
    "Progman",
    "WorkerW",
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "Windows.UI.Core.CoreWindow",
    "XamlExplorerHostIslandWindow",
];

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
    if SHELL_CLASSES.iter().any(|c| class == *c) {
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

/// True when another visible window above `h` overlaps `rect` (capture needs PrintWindow).
pub fn is_occluded(h: Hwnd, rect: &PixelRect, skip: &[Hwnd]) -> bool {
    for (w, r) in visible_windows(skip) {
        if w == h {
            return false;
        }
        if r.intersects(rect) && SHELL_CLASSES.iter().all(|c| class_name(w) != *c) {
            return true;
        }
    }
    false
}
