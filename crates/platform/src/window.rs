//! Window creation with a safe Rust handler and a panic-proof window procedure.
//!
//! Handlers take `&self` (interior mutability in the app) because window procedures are
//! re-entrant: a handler that calls e.g. `SetWindowPos`, `TrackPopupMenuEx` or `MessageBoxW`
//! receives nested messages while it is still running.

use crate::guard::ffi_guard;
use crate::util::{wide, Hwnd};
use std::rc::Rc;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{GetStockObject, InvalidateRect, BLACK_BRUSH, COLOR_BTNFACE, HBRUSH};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, GetWindowLongPtrW,
    IsWindow, KillTimer, LoadCursorW, PostMessageW, PostQuitMessage, RegisterClassExW, SetCursor, SetTimer,
    SetWindowLongPtrW, ShowWindow, TranslateMessage, CREATESTRUCTW, CS_DBLCLKS, GWLP_USERDATA, HICON,
    HWND_MESSAGE, IDC_ARROW, IDC_CROSS, IDC_HAND, IDC_IBEAM, IDC_SIZENS, IDC_SIZEWE, MSG, SHOW_WINDOW_CMD,
    WINDOW_EX_STYLE, WINDOW_STYLE, WM_NCCREATE, WM_NCDESTROY, WNDCLASSEXW,
};

/// Plain Win32 constants re-exported for `newborg-win-utils` so the app stays `#![forbid(unsafe_code)]`
/// and free of direct `windows` crate dependencies.
pub mod wm {
    pub use windows::Win32::UI::WindowsAndMessaging::{
        MA_NOACTIVATE, PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMESUSPEND, SW_HIDE, SW_RESTORE, SW_SHOW,
        SW_SHOWNOACTIVATE, WM_CHAR, WM_CLOSE, WM_CONTEXTMENU, WM_COPYDATA, WM_DESTROY, WM_DISPLAYCHANGE,
        WM_DPICHANGED, WM_ERASEBKGND, WM_HOTKEY, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN,
        WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_PAINT, WM_POWERBROADCAST, WM_RBUTTONDOWN,
        WM_RBUTTONUP, WM_SETCURSOR, WM_SETTINGCHANGE, WM_TIMER, WM_WTSSESSION_CHANGE, WS_CAPTION,
        WS_OVERLAPPEDWINDOW, WS_POPUP, WS_SYSMENU, WS_THICKFRAME, WS_VISIBLE, WTS_SESSION_UNLOCK,
    };
    pub const NIN_SELECT: u32 = 0x0400;
    pub const NIN_KEYSELECT: u32 = 0x0401;
}

pub mod vk {
    pub const ESCAPE: usize = 0x1B;
    pub const RETURN: usize = 0x0D;
    pub const DELETE: usize = 0x2E;
    pub const BACK: usize = 0x08;
    pub const LEFT: usize = 0x25;
    pub const UP: usize = 0x26;
    pub const RIGHT: usize = 0x27;
    pub const DOWN: usize = 0x28;
    pub const KEY_Z: usize = 0x5A;
    pub const KEY_Y: usize = 0x59;
    pub const KEY_S: usize = 0x53;
    pub const KEY_A: usize = 0x41;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorKind {
    Arrow,
    Cross,
    SizeWe,
    SizeNs,
    Hand,
    IBeam,
}

pub fn set_cursor(kind: CursorKind) {
    let id = match kind {
        CursorKind::Arrow => IDC_ARROW,
        CursorKind::Cross => IDC_CROSS,
        CursorKind::SizeWe => IDC_SIZEWE,
        CursorKind::SizeNs => IDC_SIZENS,
        CursorKind::Hand => IDC_HAND,
        CursorKind::IBeam => IDC_IBEAM,
    };
    // SAFETY: loading standard system cursor and applying it.
    unsafe {
        if let Ok(c) = LoadCursorW(None, id) {
            let _ = SetCursor(Some(c));
        }
    }
}

pub fn set_capture(h: Hwnd) {
    if h.is_null() {
        return;
    }
    // SAFETY: captures mouse input to our own window.
    let _ = unsafe { SetCapture(h.raw()) };
}

pub fn release_capture() {
    // SAFETY: releases mouse capture.
    let _ = unsafe { ReleaseCapture() };
}

pub fn set_focus(h: Hwnd) {
    if h.is_null() {
        return;
    }
    // SAFETY: focuses our own window.
    let _ = unsafe { SetFocus(Some(h.raw())) };
}

/// Requests a repaint of `h`. A NULL handle is ignored (`InvalidateRect(NULL, ..)` would
/// repaint every window on the desktop).
pub fn invalidate(h: Hwnd) {
    if h.is_null() {
        return;
    }
    // SAFETY: requests a WM_PAINT for our own window.
    let _ = unsafe { InvalidateRect(Some(h.raw()), None, false) };
}

/// Receives the messages of one window. Return `Some(result)` when handled, `None` to fall
/// through to `DefWindowProcW`.
pub trait WindowHandler {
    fn on_message(&self, hwnd: Hwnd, msg: u32, wparam: usize, lparam: isize) -> Option<isize>;
}

/// Parameters for [`create_window`].
pub struct WindowSpec<'a> {
    pub class_name: &'a str,
    pub title: &'a str,
    pub style: u32,
    pub ex_style: u32,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub parent: Hwnd,
    /// Message-only window (HWND_MESSAGE parent; receives no broadcasts).
    pub message_only: bool,
    /// Class background brush (registered once per class name).
    pub background: ClassBackground,
    pub icon: Option<isize>,
}

impl Default for WindowSpec<'_> {
    fn default() -> Self {
        WindowSpec {
            class_name: "NewborgWindow",
            title: "",
            style: 0,
            ex_style: 0,
            x: 0,
            y: 0,
            width: 0,
            height: 0,
            parent: Hwnd::NULL,
            message_only: false,
            background: ClassBackground::None,
            icon: None,
        }
    }
}

/// Background brush of a window class.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ClassBackground {
    /// No brush: the window paints everything itself (overlays, layered windows).
    #[default]
    None,
    /// Black stock brush (layered windows paint everything themselves).
    Black,
    /// `COLOR_BTNFACE` system colour, as used by standard dialogs (Win32 dialogs with child
    /// controls; dark mode paints over it in `WM_ERASEBKGND`).
    ButtonFace,
}

fn instance() -> HINSTANCE {
    // SAFETY: GetModuleHandleW(None) returns the handle of the current executable; no preconditions.
    unsafe { GetModuleHandleW(None).map(|m| HINSTANCE(m.0)).unwrap_or_default() }
}

/// Registers a window class once (re-registration of an existing class fails harmlessly).
fn register_class(name: &[u16], background: ClassBackground, icon: Option<isize>) {
    // SAFETY: the WNDCLASSEXW is fully initialised (cbSize set); `name` outlives the call (the
    // system copies the class name). The wndproc is an `extern "system"` fn with the right ABI.
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: Some(wndproc),
            hInstance: instance(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: match background {
                ClassBackground::None => HBRUSH::default(),
                ClassBackground::Black => HBRUSH(GetStockObject(BLACK_BRUSH).0),
                // System colour index + 1, as documented for WNDCLASSEXW::hbrBackground.
                ClassBackground::ButtonFace => HBRUSH((COLOR_BTNFACE.0 + 1) as isize as *mut _),
            },
            hIcon: icon.map(|i| HICON(i as *mut _)).unwrap_or_default(),
            lpszClassName: PCWSTR(name.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);
    }
}

/// Creates a window whose messages go to `handler`. The handler lives until `WM_NCDESTROY`.
pub fn create_window(spec: &WindowSpec<'_>, handler: Rc<dyn WindowHandler>) -> windows::core::Result<Hwnd> {
    let class = wide(spec.class_name);
    let title = wide(spec.title);
    register_class(&class, spec.background, spec.icon);
    // Ownership of this Box passes to the window (GWLP_USERDATA) in WM_NCCREATE and is
    // reclaimed in WM_NCDESTROY. If creation fails before WM_NCCREATE we reclaim it below.
    let boxed: Box<Rc<dyn WindowHandler>> = Box::new(handler);
    let raw = Box::into_raw(boxed);
    let parent = if spec.message_only { Some(HWND_MESSAGE) } else { spec.parent.opt() };
    // SAFETY: class/title buffers are NUL-terminated and live across the call; `raw` is a valid
    // pointer passed as lpCreateParams and consumed by `wndproc` on WM_NCCREATE.
    let result = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(spec.ex_style),
            PCWSTR(class.as_ptr()),
            PCWSTR(title.as_ptr()),
            WINDOW_STYLE(spec.style),
            spec.x,
            spec.y,
            spec.width,
            spec.height,
            parent,
            None,
            Some(instance()),
            Some(raw as *const _),
        )
    };
    let claimed = CLAIMED.with(|c| {
        let mut v = c.borrow_mut();
        match v.iter().position(|&p| p == raw as usize) {
            Some(i) => {
                v.swap_remove(i);
                true
            }
            None => false,
        }
    });
    match result {
        Ok(h) => Ok(Hwnd::from_raw(h)),
        Err(e) => {
            // If WM_NCCREATE ran, the window owns the box (WM_NCDESTROY frees it). It only
            // remains ours when the window was never created far enough to store it.
            if !claimed {
                // SAFETY: `raw` came from Box::into_raw above and was not claimed by a window.
                drop(unsafe { Box::from_raw(raw) });
            }
            Err(e)
        }
    }
}

thread_local! {
    /// Handler boxes taken over by WM_NCCREATE of windows still being created on this thread.
    static CLAIMED: std::cell::RefCell<Vec<usize>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn handler_of(hwnd: HWND) -> Option<Rc<dyn WindowHandler>> {
    // SAFETY: GWLP_USERDATA of our windows is either 0 or a pointer produced by Box::into_raw in
    // `create_window`; it is cleared before the box is freed in WM_NCDESTROY.
    unsafe {
        let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Rc<dyn WindowHandler>;
        p.as_ref().cloned()
    }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let fallback = || {
        // SAFETY: forwarding the unmodified message to the default procedure.
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    };
    ffi_guard(LRESULT(0), || {
        if msg == WM_NCCREATE {
            // SAFETY: for WM_NCCREATE lParam points to the CREATESTRUCTW of this window; its
            // lpCreateParams is the Box pointer passed by `create_window`.
            unsafe {
                let cs = lparam.0 as *const CREATESTRUCTW;
                if let Some(cs) = cs.as_ref() {
                    if !cs.lpCreateParams.is_null() {
                        SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
                        CLAIMED.with(|c| c.borrow_mut().push(cs.lpCreateParams as usize));
                    }
                }
            }
            return fallback();
        }
        if msg == WM_NCDESTROY {
            let h = handler_of(hwnd);
            if let Some(h) = &h {
                let _ = h.on_message(Hwnd::from_raw(hwnd), msg, wparam.0, lparam.0);
            }
            // SAFETY: take the pointer out of the window first, then free the box exactly once.
            unsafe {
                let p = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) as *mut Rc<dyn WindowHandler>;
                if !p.is_null() {
                    drop(Box::from_raw(p));
                }
            }
            return fallback();
        }
        match handler_of(hwnd) {
            Some(h) => match h.on_message(Hwnd::from_raw(hwnd), msg, wparam.0, lparam.0) {
                Some(r) => LRESULT(r),
                None => fallback(),
            },
            None => fallback(),
        }
    })
}

pub fn destroy(h: Hwnd) {
    if is_window(h) {
        // SAFETY: DestroyWindow on a (possibly stale) handle fails gracefully.
        let _ = unsafe { DestroyWindow(h.raw()) };
    }
}

pub fn is_window(h: Hwnd) -> bool {
    // SAFETY: IsWindow accepts any value.
    !h.is_null() && unsafe { IsWindow(Some(h.raw())).as_bool() }
}

pub fn show(h: Hwnd, cmd: i32) {
    // SAFETY: ShowWindow with a possibly stale handle fails gracefully.
    let _ = unsafe { ShowWindow(h.raw(), SHOW_WINDOW_CMD(cmd)) };
}

pub fn post(h: Hwnd, msg: u32, wparam: usize, lparam: isize) -> bool {
    // SAFETY: PostMessageW copies the integers; a stale handle fails gracefully.
    unsafe { PostMessageW(h.opt(), msg, WPARAM(wparam), LPARAM(lparam)).is_ok() }
}

pub fn set_timer(h: Hwnd, id: usize, ms: u32) -> bool {
    // SAFETY: timer on our own window, no callback (WM_TIMER is delivered to the wndproc).
    unsafe { SetTimer(h.opt(), id, ms, None) != 0 }
}

pub fn kill_timer(h: Hwnd, id: usize) {
    // SAFETY: killing a timer that does not exist fails gracefully.
    let _ = unsafe { KillTimer(h.opt(), id) };
}

pub fn quit(code: i32) {
    // SAFETY: posts WM_QUIT to the calling thread's queue.
    unsafe { PostQuitMessage(code) };
}

/// Runs the message loop of the calling thread until WM_QUIT; returns its exit code.
pub fn run_message_loop() -> i32 {
    let mut msg = MSG::default();
    loop {
        // SAFETY: `msg` is a valid out-pointer; GetMessageW returns -1 on error, 0 on WM_QUIT.
        let r = unsafe { GetMessageW(&mut msg, None, 0, 0) }.0;
        if r == 0 {
            return msg.wParam.0 as i32;
        }
        if r == -1 {
            return 1;
        }
        crate::diagnostics::note_message_enter(msg.message, msg.wParam.0);
        if !crate::dialogs::pre_translate(&msg) {
            // SAFETY: standard translate/dispatch of a message we just retrieved.
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        crate::diagnostics::note_message_leave();
    }
}
