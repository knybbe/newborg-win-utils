//! Win32 customization for the WinUI tray flyout window: borderless topmost tool-window styles,
//! Windows 11 rounded corners, anchored positioning, close on focus loss (WM_ACTIVATE WA_INACTIVE),
//! and close on Escape via a thread-local WH_GETMESSAGE hook (no global overhead, zero polling).

use crate::guard::ffi_guard;
use crate::messages::WM_NB_FLYOUT_CLOSED;
use crate::process;
use crate::util::{loword, rect_from, Hwnd};
use newborg_core::geometry::PixelRect;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use windows::core::BOOL;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, EnumThreadWindows, GetWindowLongPtrW, GetWindowRect, GetWindowTextW,
    GetWindowThreadProcessId, PostMessageW, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos,
    SetWindowsHookExW, UnhookWindowsHookEx, GWL_EXSTYLE, GWL_STYLE, HC_ACTION, HHOOK, HWND_TOPMOST, MSG,
    PM_REMOVE, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOZORDER, SWP_SHOWWINDOW, WA_INACTIVE, WH_GETMESSAGE,
    WM_ACTIVATE, WM_CLOSE, WM_KEYDOWN, WM_NCDESTROY, WS_CAPTION, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_POPUP, WS_SYSMENU, WS_THICKFRAME, WS_VISIBLE,
};

const FLYOUT_SUBCLASS_ID: usize = 0x4E42_464C; // "NBFL"
const VK_ESCAPE_WPARAM: usize = 0x1B;

static FLYOUT_HWND: AtomicIsize = AtomicIsize::new(0);
static GETMSG_HOOK: AtomicIsize = AtomicIsize::new(0);
static ARMED: AtomicBool = AtomicBool::new(false);
static NOTIFIED_CLOSE: AtomicBool = AtomicBool::new(false);

fn notify_controller_closed() {
    if NOTIFIED_CLOSE.swap(true, Ordering::AcqRel) {
        return;
    }
    if let Some(ctrl) = process::find_controller_window() {
        // SAFETY: posting a private notification integer to the tray controller window.
        let _ = unsafe { PostMessageW(Some(ctrl.raw()), WM_NB_FLYOUT_CLOSED, WPARAM(0), LPARAM(0)) };
    }
}

fn unhook_escape() {
    let raw = GETMSG_HOOK.swap(0, Ordering::AcqRel);
    if raw != 0 {
        // SAFETY: `raw` was returned by SetWindowsHookExW on this UI thread.
        let _ = unsafe { UnhookWindowsHookEx(HHOOK(raw as *mut _)) };
    }
}

fn request_close_hwnd(hwnd: HWND) {
    notify_controller_closed();
    // SAFETY: posting WM_CLOSE to our own WinUI window triggers a clean reactor shutdown.
    let _ = unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) };
}

struct FindThreadWindow {
    want: String,
    found: Option<Hwnd>,
}

extern "system" fn enum_thread_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    ffi_guard(BOOL(1), || {
        // SAFETY: `lparam` points to `FindThreadWindow` owned by the synchronous caller.
        let Some(state) = (unsafe { (lparam.0 as *mut FindThreadWindow).as_mut() }) else {
            return BOOL(0);
        };
        let mut buf = [0u16; 256];
        // SAFETY: reading the title of our own thread's window into `buf`.
        let n = unsafe { GetWindowTextW(hwnd, &mut buf) };
        if n > 0 {
            let title = crate::util::from_wide(&buf[..n as usize]);
            if title == state.want {
                state.found = Some(Hwnd::from_raw(hwnd));
                return BOOL(0);
            }
        }
        BOOL(1)
    })
}

/// Finds a top-level window owned by the calling UI thread matching `title`.
pub fn find_own_window_by_title(title: &str) -> Option<Hwnd> {
    let mut state = FindThreadWindow { want: title.to_string(), found: None };
    // SAFETY: GetCurrentThreadId has no preconditions; EnumThreadWindows is synchronous so
    // `state` outlives every callback invocation.
    unsafe {
        let tid = GetCurrentThreadId();
        let _ = EnumThreadWindows(tid, Some(enum_thread_proc), LPARAM(&mut state as *mut _ as isize));
    }
    state.found
}

/// Posts `WM_CLOSE` to `hwnd` so a WinUI flyout exits cleanly.
pub fn close_window(hwnd: Hwnd) {
    if !hwnd.is_null() {
        // SAFETY: posting WM_CLOSE to a window handle fails gracefully if already gone.
        let _ = unsafe { PostMessageW(Some(hwnd.raw()), WM_CLOSE, WPARAM(0), LPARAM(0)) };
    }
}

/// Clamps `hwnd`'s outer rectangle to its monitor's work area (taskbar excluded) so cascaded
/// windows never extend below the taskbar or off-screen at high DPI scales. Returns `true` when
/// the window was moved or resized.
pub fn clamp_window_to_monitor_work_area(hwnd: Hwnd) -> bool {
    if hwnd.is_null() {
        return false;
    }
    let mut cur = RECT::default();
    // SAFETY: reading our own window's outer rect into a valid RECT.
    if unsafe { GetWindowRect(hwnd.raw(), &mut cur) }.is_err() {
        return false;
    }
    // SAFETY: MonitorFromWindow with MONITOR_DEFAULTTONEAREST always returns a valid HMONITOR.
    let mon = unsafe { MonitorFromWindow(hwnd.raw(), MONITOR_DEFAULTTONEAREST) };
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    // SAFETY: valid HMONITOR and MONITORINFO with cbSize initialised.
    if !unsafe { GetMonitorInfoW(mon, &mut mi) }.as_bool() {
        return false;
    }
    let current = rect_from(&cur);
    let work = rect_from(&mi.rcWork);
    let clamped = newborg_core::flyout::clamp_window_to_work_area(current, work);
    if clamped == current {
        return false;
    }
    // SAFETY: repositioning our own top-level window within its monitor's work area.
    unsafe {
        SetWindowPos(
            hwnd.raw(),
            None,
            clamped.x,
            clamped.y,
            clamped.width,
            clamped.height,
            SWP_NOZORDER | SWP_NOACTIVATE,
        )
    }
    .is_ok()
}

extern "system" fn flyout_getmsg_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let hook = HHOOK(GETMSG_HOOK.load(Ordering::Relaxed) as *mut _);
    ffi_guard((), || {
        if code == HC_ACTION as i32 && wparam.0 as u32 == PM_REMOVE.0 && ARMED.load(Ordering::Acquire) {
            // SAFETY: for WH_GETMESSAGE with HC_ACTION, lParam points to a valid MSG.
            if let Some(msg) = unsafe { (lparam.0 as *const MSG).as_ref() } {
                if msg.message == WM_KEYDOWN && msg.wParam.0 == VK_ESCAPE_WPARAM {
                    let h = FLYOUT_HWND.load(Ordering::Acquire);
                    if h != 0 {
                        request_close_hwnd(HWND(h as *mut _));
                    }
                }
            }
        }
    });
    // SAFETY: always pass the message to the next hook in the chain.
    unsafe { CallNextHookEx(Some(hook), code, wparam, lparam) }
}

extern "system" fn flyout_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _subclass_id: usize,
    _ref_data: usize,
) -> LRESULT {
    ffi_guard(LRESULT(0), || {
        if msg == WM_ACTIVATE && ARMED.load(Ordering::Acquire) && u32::from(loword(wparam.0)) == WA_INACTIVE {
            // Do not close when focus moves to a same-process WinUI popup (e.g. "Copy to" MenuFlyout).
            let mut other_pid = 0u32;
            let other = HWND(lparam.0 as *mut _);
            if !other.0.is_null() {
                // SAFETY: valid out-pointer.
                unsafe { GetWindowThreadProcessId(other, Some(&mut other_pid)) };
            }
            // SAFETY: no preconditions.
            let self_pid = unsafe { GetCurrentProcessId() };
            if other_pid == 0 || other_pid != self_pid {
                request_close_hwnd(hwnd);
            }
        } else if msg == WM_NCDESTROY {
            ARMED.store(false, Ordering::Release);
            notify_controller_closed();
            unhook_escape();
            FLYOUT_HWND.store(0, Ordering::Release);
            // SAFETY: removing our own subclass during WM_NCDESTROY before forwarding.
            let _ = unsafe { RemoveWindowSubclass(hwnd, Some(flyout_subclass_proc), FLYOUT_SUBCLASS_ID) };
        }
        // SAFETY: forwarding the message to the next subclass / original WinUI wndproc.
        unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
    })
}

/// Converts a freshly-created WinUI window into a borderless, rounded, topmost tool-window flyout
/// anchored at `rect`, closing automatically on deactivation (focus loss) or Escape.
pub fn configure_flyout_window(hwnd: Hwnd, rect: PixelRect) -> bool {
    if hwnd.is_null() {
        return false;
    }
    let raw = hwnd.raw();
    ARMED.store(false, Ordering::Release);
    NOTIFIED_CLOSE.store(false, Ordering::Release);
    FLYOUT_HWND.store(hwnd.0, Ordering::Release);

    // Strip caption/frame chrome; make it a borderless popup tool window (no taskbar / Alt+Tab).
    // SAFETY: modifying styles of our own top-level WinUI window on its UI thread.
    unsafe {
        let style = GetWindowLongPtrW(raw, GWL_STYLE) as u32;
        let strip = WS_CAPTION.0 | WS_THICKFRAME.0 | WS_MINIMIZEBOX.0 | WS_MAXIMIZEBOX.0 | WS_SYSMENU.0;
        let next_style = (style & !strip) | WS_POPUP.0 | WS_VISIBLE.0;
        SetWindowLongPtrW(raw, GWL_STYLE, next_style as isize);

        let ex = GetWindowLongPtrW(raw, GWL_EXSTYLE) as u32;
        let next_ex = (ex & !WS_EX_APPWINDOW.0) | WS_EX_TOOLWINDOW.0 | WS_EX_TOPMOST.0;
        SetWindowLongPtrW(raw, GWL_EXSTYLE, next_ex as isize);

        let pref = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            raw,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &pref as *const _ as *const _,
            std::mem::size_of_val(&pref) as u32,
        );

        let _ = SetWindowPos(
            raw,
            Some(HWND_TOPMOST),
            rect.x,
            rect.y,
            rect.width,
            rect.height,
            SWP_FRAMECHANGED | SWP_SHOWWINDOW,
        );
        let _ = SetForegroundWindow(raw);
    }

    // Install subclass for WA_INACTIVE close and WM_NCDESTROY cleanup.
    // SAFETY: subclassing our own window on its owning UI thread with a valid extern "system" proc.
    let sub_ok =
        unsafe { SetWindowSubclass(raw, Some(flyout_subclass_proc), FLYOUT_SUBCLASS_ID, 0) }.as_bool();

    // Thread-local WH_GETMESSAGE hook captures Escape even when focus is inside a XAML Island child HWND.
    // Always clear any prior hook; if the subclass failed to install, WM_NCDESTROY would never run
    // to unhook it, so bail out without installing a new hook.
    unhook_escape();
    if !sub_ok {
        FLYOUT_HWND.store(0, Ordering::Release);
        return false;
    }
    let hook =
        // SAFETY: thread-local hook on GetCurrentThreadId() requires no DLL and only sees our own thread.
        unsafe { SetWindowsHookExW(WH_GETMESSAGE, Some(flyout_getmsg_proc), None, GetCurrentThreadId()) };
    if let Ok(hook) = hook {
        GETMSG_HOOK.store(hook.0 as isize, Ordering::Release);
    }

    ARMED.store(true, Ordering::Release);
    true
}
