//! The input thread: owns the WinEvent hook (EVENT_SYSTEM_MOVESIZESTART/END, out-of-context)
//! and — only while a move/size session is active — a listen-only `WH_MOUSE_LL` hook.
//!
//! Why a dedicated thread: out-of-context WinEvent callbacks and low-level hook callbacks are
//! delivered through the *installing thread's* message loop. A thread that does nothing else
//! never stalls them (the UI thread may sit in a modal menu or render an overlay), so Windows
//! never times the LL hook out and mouse input is never delayed by us.
//!
//! Callbacks do the minimum: copy a few integers into atomics and post one (coalesced) message
//! to the app's controller window. The LL hook always calls `CallNextHookEx` first and never
//! swallows input.

use crate::guard::ffi_guard;
use crate::messages::{WM_NB_FOREGROUND, WM_NB_LL_STATUS, WM_NB_MOVESIZE, WM_NB_POINTER, WM_NB_PONG};
use crate::util::Hwnd;
use newborg_core::geometry::PixelPoint;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, AtomicU32, Ordering};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_CONTROL, VK_LBUTTON, VK_MENU, VK_RBUTTON, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetCursorPos, GetMessageW, GetSystemMetrics, PeekMessageW,
    PostMessageW, PostThreadMessageW, SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx,
    EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_MOVESIZEEND, EVENT_SYSTEM_MOVESIZESTART, HC_ACTION, HHOOK, MSG,
    MSLLHOOKSTRUCT, PM_NOREMOVE, SM_SWAPBUTTON, WH_MOUSE_LL, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS,
    WINEVENT_SKIPOWNTHREAD, WM_APP, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_QUIT,
};

const OBJID_WINDOW: i32 = 0;
const CHILDID_SELF: i32 = 0;

const CMD_LL_INSTALL: u32 = WM_APP + 0x100;
const CMD_LL_UNINSTALL: u32 = WM_APP + 0x101;
const CMD_PING: u32 = WM_APP + 0x102;
const CMD_REHOOK: u32 = WM_APP + 0x103;
const CMD_FG_INSTALL: u32 = WM_APP + 0x104;

/// Where callbacks post to (the app's controller window).
static TARGET: AtomicIsize = AtomicIsize::new(0);
/// Latest pointer sample from the LL hook.
static PT_X: AtomicI32 = AtomicI32::new(0);
static PT_Y: AtomicI32 = AtomicI32::new(0);
static LEFT_DOWN: AtomicBool = AtomicBool::new(false);
static SAW_UP: AtomicBool = AtomicBool::new(false);
/// A WM_NB_POINTER is queued and not yet consumed (coalescing).
static PENDING: AtomicBool = AtomicBool::new(false);
static EVENTS: AtomicU32 = AtomicU32::new(0);

fn post_target(msg: u32, wparam: usize, lparam: isize) {
    let t = TARGET.load(Ordering::Relaxed);
    if t != 0 {
        // SAFETY: PostMessageW only copies integers; a stale handle fails gracefully.
        let _ = unsafe { PostMessageW(Some(HWND(t as *mut _)), msg, WPARAM(wparam), LPARAM(lparam)) };
    }
}

extern "system" fn win_event_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _thread: u32,
    _time: u32,
) {
    ffi_guard((), || {
        if id_object != OBJID_WINDOW || id_child != CHILDID_SELF || hwnd.0.is_null() {
            return;
        }
        let start = match event {
            EVENT_SYSTEM_MOVESIZESTART => 1,
            EVENT_SYSTEM_MOVESIZEEND => 0,
            _ => return,
        };
        post_target(WM_NB_MOVESIZE, start, hwnd.0 as isize);
    })
}

extern "system" fn fg_event_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _thread: u32,
    _time: u32,
) {
    ffi_guard((), || {
        if event != EVENT_SYSTEM_FOREGROUND
            || id_object != OBJID_WINDOW
            || id_child != CHILDID_SELF
            || hwnd.0.is_null()
        {
            return;
        }
        post_target(WM_NB_FOREGROUND, 0, hwnd.0 as isize);
    })
}

extern "system" fn ll_mouse_proc(ncode: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // Listen-only: compute the next-hook result first, never block or modify the event.
    // SAFETY: forwarding the unmodified hook arguments to the next hook.
    let next = unsafe { CallNextHookEx(None, ncode, wparam, lparam) };
    ffi_guard((), || {
        if ncode != HC_ACTION as i32 {
            return;
        }
        // SAFETY: for WH_MOUSE_LL with HC_ACTION, lParam points to a MSLLHOOKSTRUCT that is
        // valid for the duration of the callback.
        let info = unsafe { (lparam.0 as *const MSLLHOOKSTRUCT).as_ref() };
        let Some(info) = info else { return };
        PT_X.store(info.pt.x, Ordering::Relaxed);
        PT_Y.store(info.pt.y, Ordering::Relaxed);
        match wparam.0 as u32 {
            WM_LBUTTONDOWN => LEFT_DOWN.store(true, Ordering::Relaxed),
            WM_LBUTTONUP => {
                LEFT_DOWN.store(false, Ordering::Relaxed);
                SAW_UP.store(true, Ordering::Relaxed);
            }
            WM_MOUSEMOVE => {}
            _ => {}
        }
        EVENTS.fetch_add(1, Ordering::Relaxed);
        if !PENDING.swap(true, Ordering::AcqRel) {
            post_target(WM_NB_POINTER, 0, 0);
        }
    });
    next
}

/// A pointer sample consumed by the controller on WM_NB_POINTER.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PointerSample {
    pub point: PixelPoint,
    /// A WM_LBUTTONUP passed through since the previous sample.
    pub saw_button_up: bool,
}

/// Reads and clears the coalesced sample (call on WM_NB_POINTER).
pub fn take_pointer_sample() -> PointerSample {
    PENDING.store(false, Ordering::Release);
    PointerSample {
        point: PixelPoint::new(PT_X.load(Ordering::Relaxed), PT_Y.load(Ordering::Relaxed)),
        saw_button_up: SAW_UP.swap(false, Ordering::AcqRel),
    }
}

/// Number of LL hook events seen so far (for the hook health check).
pub fn ll_event_count() -> u32 {
    EVENTS.load(Ordering::Relaxed)
}

/// Live state of the logical left button (respects swapped buttons).
pub fn left_button_down() -> bool {
    // SAFETY: GetSystemMetrics/GetAsyncKeyState have no preconditions.
    unsafe {
        let swapped = GetSystemMetrics(SM_SWAPBUTTON) != 0;
        let vk = if swapped { VK_RBUTTON } else { VK_LBUTTON };
        (GetAsyncKeyState(i32::from(vk.0)) as u16 & 0x8000) != 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModifierKey {
    Shift,
    Ctrl,
    Alt,
}

pub fn modifier_down(m: ModifierKey) -> bool {
    let vk = match m {
        ModifierKey::Shift => VK_SHIFT,
        ModifierKey::Ctrl => VK_CONTROL,
        ModifierKey::Alt => VK_MENU,
    };
    // SAFETY: GetAsyncKeyState has no preconditions.
    unsafe { (GetAsyncKeyState(i32::from(vk.0)) as u16 & 0x8000) != 0 }
}

pub fn cursor_pos() -> Option<PixelPoint> {
    let mut p = windows::Win32::Foundation::POINT::default();
    // SAFETY: `p` is a valid out-pointer. Per-monitor-v2 processes get physical coordinates.
    unsafe { GetCursorPos(&mut p) }.ok().map(|_| PixelPoint::new(p.x, p.y))
}

/// Handle to the running input thread.
pub struct InputThread {
    thread_id: u32,
    join: Option<JoinHandle<()>>,
}

impl InputThread {
    /// Starts the thread and installs both WinEvent hooks (move/size + foreground). Events are
    /// posted to `target`.
    pub fn spawn(target: Hwnd) -> Result<InputThread, String> {
        Self::spawn_with_foreground(target, true)
    }

    /// Starts the thread with only the move/size WinEvent hook; call
    /// [`Self::enable_foreground_tracking`] once the tray icon is up to defer the second
    /// `SetWinEventHook` off the startup path.
    pub fn spawn_without_foreground(target: Hwnd) -> Result<InputThread, String> {
        Self::spawn_with_foreground(target, false)
    }

    fn spawn_with_foreground(target: Hwnd, install_foreground: bool) -> Result<InputThread, String> {
        TARGET.store(target.0, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel::<Result<u32, String>>();
        let join = std::thread::Builder::new()
            .name("newborg-input".into())
            .spawn(move || {
                let _ = std::panic::catch_unwind(move || thread_main(tx, install_foreground));
            })
            .map_err(|e| e.to_string())?;
        match rx.recv_timeout(Duration::from_secs(3)) {
            Ok(Ok(thread_id)) => Ok(InputThread { thread_id, join: Some(join) }),
            Ok(Err(e)) => Err(e),
            Err(_) => Err("input thread did not start".into()),
        }
    }

    fn command(&self, msg: u32, wparam: usize) -> bool {
        // SAFETY: posts integers to a thread that has a message queue (created before it reported
        // its id).
        unsafe { PostThreadMessageW(self.thread_id, msg, WPARAM(wparam), LPARAM(0)).is_ok() }
    }

    /// Installs the listen-only LL mouse hook (reply: WM_NB_LL_STATUS).
    pub fn begin_pointer_tracking(&self) -> bool {
        LEFT_DOWN.store(left_button_down(), Ordering::Relaxed);
        SAW_UP.store(false, Ordering::Relaxed);
        self.command(CMD_LL_INSTALL, 0)
    }

    pub fn end_pointer_tracking(&self) -> bool {
        self.command(CMD_LL_UNINSTALL, 0)
    }

    /// Health ping; the thread answers with WM_NB_PONG(seq).
    pub fn ping(&self, seq: usize) -> bool {
        self.command(CMD_PING, seq)
    }

    /// Re-registers the WinEvent hook (resume, unlock, display change).
    pub fn rehook(&self) -> bool {
        self.command(CMD_REHOOK, 0)
    }

    /// Installs the `EVENT_SYSTEM_FOREGROUND` WinEvent hook if it was deferred at startup.
    pub fn enable_foreground_tracking(&self) -> bool {
        self.command(CMD_FG_INSTALL, 0)
    }

    /// Asks the thread to exit; waits briefly, then detaches (never blocks the UI for long).
    /// For shutdown; recovery uses [`Self::retire`] so a wedged thread is never lost track of.
    pub fn stop(mut self) {
        self.stop_inner();
    }

    /// Asks the thread to exit and waits at most 50 ms. Returns the still-running thread when it
    /// did not exit (wedged in a hook callback or a blocked call): the caller keeps it and reaps
    /// it with [`RetiredInputThread::try_reap`] instead of starting more threads on top of it.
    pub fn retire(mut self) -> Option<RetiredInputThread> {
        let _ = self.command(WM_QUIT, 0);
        let join = self.join.take()?;
        let deadline = std::time::Instant::now() + Duration::from_millis(50);
        while !join.is_finished() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        if join.is_finished() {
            let _ = join.join();
            None
        } else {
            Some(RetiredInputThread { thread_id: self.thread_id, join: Some(join) })
        }
    }

    fn stop_inner(&mut self) {
        let _ = self.command(WM_QUIT, 0);
        if let Some(j) = self.join.take() {
            let deadline = std::time::Instant::now() + Duration::from_millis(500);
            while !j.is_finished() && std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            if j.is_finished() {
                let _ = j.join();
            }
        }
    }
}

/// An input thread that was asked to exit but has not finished yet.
pub struct RetiredInputThread {
    thread_id: u32,
    join: Option<JoinHandle<()>>,
}

impl RetiredInputThread {
    /// Joins the thread if it has exited by now. Returns true once it is gone.
    pub fn try_reap(&mut self) -> bool {
        match self.join.take() {
            Some(j) if j.is_finished() => {
                let _ = j.join();
                true
            }
            Some(j) => {
                self.join = Some(j);
                false
            }
            None => true,
        }
    }

    pub fn thread_id(&self) -> u32 {
        self.thread_id
    }
}

impl Drop for InputThread {
    fn drop(&mut self) {
        if self.join.is_some() {
            self.stop_inner();
        }
    }
}

/// A `SetWinEventHook` handle owned by the input thread; dropping it unhooks it exactly once.
/// (`HWINEVENTHOOK` is not `Send`, so it cannot leave the thread that installed it.)
struct EventHook(HWINEVENTHOOK);

impl Drop for EventHook {
    fn drop(&mut self) {
        // SAFETY: the handle came from SetWinEventHook on this thread and is released only here.
        let _ = unsafe { UnhookWinEvent(self.0) };
    }
}

/// A `WH_MOUSE_LL` hook owned by the input thread; dropping it unhooks it exactly once.
struct MouseHook(HHOOK);

impl MouseHook {
    fn install() -> Option<MouseHook> {
        // SAFETY: global LL hook with a valid callback; LL hooks need no DLL (hmod may be None)
        // and run on this thread's message loop.
        unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(ll_mouse_proc), None, 0) }.ok().map(MouseHook)
    }
}

impl Drop for MouseHook {
    fn drop(&mut self) {
        // SAFETY: the handle came from SetWindowsHookExW on this thread and is released only here.
        let _ = unsafe { UnhookWindowsHookEx(self.0) };
    }
}

fn install_win_event() -> Option<EventHook> {
    // SAFETY: out-of-context hook with a valid `extern "system"` callback; no module handle needed.
    let h = unsafe {
        SetWinEventHook(
            EVENT_SYSTEM_MOVESIZESTART,
            EVENT_SYSTEM_MOVESIZEEND,
            None,
            Some(win_event_proc),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNTHREAD,
        )
    };
    (!h.is_invalid()).then_some(EventHook(h))
}

fn install_fg_event() -> Option<EventHook> {
    // SAFETY: out-of-context hook with a valid `extern "system"` callback; skips our own process
    // and wakes the input thread only when foreground changes (zero idle CPU / no polling).
    let h = unsafe {
        SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            None,
            Some(fg_event_proc),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        )
    };
    (!h.is_invalid()).then_some(EventHook(h))
}

/// The input thread's hooks. Each slot owns its handle, so a hook is unhooked exactly once:
/// when its slot is cleared or when the struct is dropped (fields drop in declaration order:
/// LL mouse, foreground, move/size), on every path out of [`thread_main`].
struct Hooks {
    mouse_ll: Option<MouseHook>,
    foreground: Option<EventHook>,
    move_size: Option<EventHook>,
}

/// Input thread body. Hooks live in [`Hooks`], so a failed `CMD_REHOOK` (which used to unhook
/// the old move/size hook a second time on exit) can no longer release a handle twice.
fn thread_main(tx: mpsc::Sender<Result<u32, String>>, install_foreground: bool) {
    let mut msg = MSG::default();
    // Force creation of this thread's message queue before reporting the id.
    // SAFETY: valid out-pointer; PM_NOREMOVE leaves the queue untouched.
    unsafe {
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
    }
    let Some(move_size) = install_win_event() else {
        let _ = tx.send(Err("SetWinEventHook failed".into()));
        return;
    };
    let foreground = if install_foreground { install_fg_event() } else { None };
    let mut hooks = Hooks { mouse_ll: None, foreground, move_size: Some(move_size) };
    // SAFETY: no preconditions.
    if tx.send(Ok(unsafe { GetCurrentThreadId() })).is_err() {
        // `spawn` gave up waiting (start took > 3 s) and nobody knows this thread's id, so it
        // could never be told to quit: exit (dropping the hooks) instead of lingering.
        return;
    }

    loop {
        // SAFETY: valid out-pointer; 0 = WM_QUIT, -1 = error.
        let r = unsafe { GetMessageW(&mut msg, None, 0, 0) }.0;
        if r == 0 || r == -1 {
            break;
        }
        if msg.hwnd.0.is_null() {
            match msg.message {
                CMD_LL_INSTALL => {
                    hooks.mouse_ll = None; // unhook the old one first
                    hooks.mouse_ll = MouseHook::install();
                    post_target(WM_NB_LL_STATUS, usize::from(hooks.mouse_ll.is_some()), 0);
                    continue;
                }
                CMD_LL_UNINSTALL => {
                    hooks.mouse_ll = None;
                    continue;
                }
                CMD_PING => {
                    post_target(WM_NB_PONG, msg.wParam.0, 0);
                    continue;
                }
                CMD_REHOOK => {
                    // Remove the old event hooks, then install fresh ones. If the move/size hook
                    // cannot be installed the thread exits (the watchdog restarts it); the old
                    // hooks are already gone and nothing is unhooked twice.
                    hooks.move_size = None;
                    hooks.foreground = None;
                    hooks.move_size = install_win_event();
                    if hooks.move_size.is_none() {
                        break;
                    }
                    hooks.foreground = install_fg_event();
                    if hooks.mouse_ll.is_some() {
                        hooks.mouse_ll = None;
                        hooks.mouse_ll = MouseHook::install();
                        post_target(WM_NB_LL_STATUS, usize::from(hooks.mouse_ll.is_some()), 0);
                    }
                    continue;
                }
                CMD_FG_INSTALL => {
                    if hooks.foreground.is_none() {
                        hooks.foreground = install_fg_event();
                    }
                    continue;
                }
                _ => {}
            }
        }
        // SAFETY: standard dispatch of a retrieved message.
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    // `hooks` drops here: every hook still installed is unhooked once.
    drop(hooks);
}
