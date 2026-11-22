//! Native Win32 dialogs: MessageBox helpers, modeless dialog pre-translation hook, clickable
//! discard confirmation, the 15-second Keep/Revert display countdown dialog, and the numeric
//! zone-rectangle editor dialog.

use crate::util::{from_wide, now_ms, wide, Hwnd};
use crate::window::{create_window, destroy, kill_timer, set_timer, show, WindowHandler, WindowSpec};
use newborg_core::duo::{CountdownState, KeepCountdown};
use newborg_core::geometry::PixelRect;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateFontW, DeleteObject, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH,
    FF_SWISS, FW_NORMAL, HGDIOBJ, OUT_DEFAULT_PRECIS,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, DispatchMessageW, GetMessageW, GetSystemMetrics, GetWindowTextW,
    IsDialogMessageW, MessageBoxW, PostQuitMessage, SendMessageW, SetForegroundWindow, SetWindowTextW,
    TranslateMessage, BM_CLICK, BS_DEFPUSHBUTTON, BS_PUSHBUTTON, ES_AUTOHSCROLL, ES_NUMBER, HMENU, IDYES,
    MB_ICONERROR, MB_ICONINFORMATION, MB_ICONQUESTION, MB_OK, MB_SETFOREGROUND, MB_TOPMOST, MB_YESNO, MSG,
    SM_CXSCREEN, SM_CYSCREEN, SW_SHOW, WINDOW_EX_STYLE, WINDOW_STYLE, WM_CLOSE, WM_COMMAND, WM_SETFONT,
    WM_TIMER, WS_BORDER, WS_CAPTION, WS_CHILD, WS_EX_DLGMODALFRAME, WS_EX_TOPMOST, WS_POPUP, WS_SYSMENU,
    WS_TABSTOP, WS_VISIBLE,
};

thread_local! {
    static MODELESS_DIALOGS: RefCell<Vec<isize>> = const { RefCell::new(Vec::new()) };
}

/// Called by [`crate::window::run_message_loop`] so Tab/Enter/Esc work in modeless Win32 dialogs.
pub(crate) fn pre_translate(msg: &MSG) -> bool {
    MODELESS_DIALOGS.with(|list| {
        for &raw in list.borrow().iter() {
            // SAFETY: IsDialogMessageW safely ignores stale/destroyed handles.
            if unsafe { IsDialogMessageW(HWND(raw as *mut _), msg) }.as_bool() {
                return true;
            }
        }
        false
    })
}

pub fn register_modeless(hwnd: Hwnd) {
    MODELESS_DIALOGS.with(|l| {
        let mut v = l.borrow_mut();
        if !v.contains(&hwnd.0) {
            v.push(hwnd.0);
        }
    });
}

pub fn unregister_modeless(hwnd: Hwnd) {
    MODELESS_DIALOGS.with(|l| l.borrow_mut().retain(|&h| h != hwnd.0));
}

pub fn message_box_info(owner: Hwnd, title: &str, text: &str) {
    let t = wide(title);
    let m = wide(text);
    // SAFETY: NUL-terminated UTF-16 strings; owner may be None.
    let _ = unsafe {
        MessageBoxW(
            owner.opt(),
            PCWSTR(m.as_ptr()),
            PCWSTR(t.as_ptr()),
            MB_OK | MB_ICONINFORMATION | MB_SETFOREGROUND,
        )
    };
}

pub fn message_box_error(owner: Hwnd, title: &str, text: &str) {
    let t = wide(title);
    let m = wide(text);
    // SAFETY: NUL-terminated UTF-16 strings; owner may be None.
    let _ = unsafe {
        MessageBoxW(
            owner.opt(),
            PCWSTR(m.as_ptr()),
            PCWSTR(t.as_ptr()),
            MB_OK | MB_ICONERROR | MB_SETFOREGROUND,
        )
    };
}

/// Topmost, clickable Yes/No confirmation (used on Esc in the full-screen layout editor).
pub fn confirm_yes_no(owner: Hwnd, title: &str, text: &str) -> bool {
    let t = wide(title);
    let m = wide(text);
    // SAFETY: NUL-terminated UTF-16 strings; MB_TOPMOST keeps it clickable above the editor.
    let r = unsafe {
        MessageBoxW(
            owner.opt(),
            PCWSTR(m.as_ptr()),
            PCWSTR(t.as_ptr()),
            MB_YESNO | MB_ICONQUESTION | MB_TOPMOST | MB_SETFOREGROUND,
        )
    };
    r == IDYES
}

fn create_ui_font(px: i32) -> HGDIOBJ {
    let face = wide("Segoe UI");
    // SAFETY: standard CreateFontW with NUL-terminated face name.
    let f = unsafe {
        CreateFontW(
            -px,
            0,
            0,
            0,
            FW_NORMAL.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            (DEFAULT_PITCH.0 | FF_SWISS.0) as u32,
            PCWSTR(face.as_ptr()),
        )
    };
    HGDIOBJ(f.0)
}

fn create_child(
    parent: Hwnd,
    class: &str,
    text: &str,
    style: u32,
    rect: PixelRect,
    id: isize,
    font: HGDIOBJ,
) -> Option<Hwnd> {
    let c = wide(class);
    let t = wide(text);
    // SAFETY: creating standard Win32 child control (STATIC / BUTTON / EDIT) owned by `parent`.
    let child = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(c.as_ptr()),
            PCWSTR(t.as_ptr()),
            WINDOW_STYLE(WS_CHILD.0 | WS_VISIBLE.0 | style),
            rect.x,
            rect.y,
            rect.width,
            rect.height,
            Some(parent.raw()),
            Some(HMENU(id as *mut _)),
            None,
            None,
        )
    }
    .ok()?;
    // SAFETY: sending WM_SETFONT to our newly created child control.
    unsafe {
        let _ = SendMessageW(child, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
    }
    Some(Hwnd::from_raw(child))
}

fn read_control_i32(h: Hwnd) -> Option<i32> {
    let mut buf = [0u16; 64];
    // SAFETY: valid buffer length.
    let n = unsafe { GetWindowTextW(h.raw(), &mut buf) };
    let s = from_wide(&buf[..n.max(0) as usize]);
    s.trim().parse::<i32>().ok()
}

/// Outcome of the 15-second Keep/Revert confirmation dialog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeepRevertChoice {
    Keep,
    Revert,
}

const ID_KEEP: usize = 1001;
const ID_REVERT: usize = 1002;
const TIMER_COUNTDOWN: usize = 1;

struct KeepRevertHandler {
    preset: String,
    countdown: KeepCountdown,
    label: Cell<Hwnd>,
    choice: Cell<Option<KeepRevertChoice>>,
}

impl WindowHandler for KeepRevertHandler {
    fn on_message(&self, hwnd: Hwnd, msg: u32, wparam: usize, _lparam: isize) -> Option<isize> {
        match msg {
            WM_COMMAND => {
                let id = wparam & 0xffff;
                if id == ID_KEEP {
                    self.choice.set(Some(KeepRevertChoice::Keep));
                    kill_timer(hwnd, TIMER_COUNTDOWN);
                    destroy(hwnd);
                    return Some(0);
                }
                if id == ID_REVERT {
                    self.choice.set(Some(KeepRevertChoice::Revert));
                    kill_timer(hwnd, TIMER_COUNTDOWN);
                    destroy(hwnd);
                    return Some(0);
                }
                None
            }
            WM_TIMER if wparam == TIMER_COUNTDOWN => {
                match self.countdown.tick(now_ms()) {
                    CountdownState::Remaining(secs) => {
                        let txt = wide(&format!(
                            "Keep the \"{}\" display arrangement?\nReverting automatically in {} s…",
                            self.preset, secs
                        ));
                        let lbl = self.label.get();
                        if !lbl.is_null() {
                            // SAFETY: updating our own STATIC label with a NUL-terminated UTF-16 string.
                            let _ = unsafe { SetWindowTextW(lbl.raw(), PCWSTR(txt.as_ptr())) };
                        }
                    }
                    CountdownState::Revert => {
                        self.choice.set(Some(KeepRevertChoice::Revert));
                        kill_timer(hwnd, TIMER_COUNTDOWN);
                        destroy(hwnd);
                    }
                }
                Some(0)
            }
            WM_CLOSE => {
                self.choice.set(Some(KeepRevertChoice::Revert));
                kill_timer(hwnd, TIMER_COUNTDOWN);
                destroy(hwnd);
                Some(0)
            }
            _ => None,
        }
    }
}

/// Shows a topmost 15-second Keep/Revert dialog on the primary display. Automatically returns
/// [`KeepRevertChoice::Revert`] when the countdown reaches 0 or if the window is closed.
pub fn show_keep_revert_dialog(preset_title: &str) -> KeepRevertChoice {
    let handler = Rc::new(KeepRevertHandler {
        preset: preset_title.to_string(),
        countdown: KeepCountdown::start(now_ms()),
        label: Cell::new(Hwnd::NULL),
        choice: Cell::new(None),
    });
    // SAFETY: GetSystemMetrics has no preconditions.
    let (sw, sh) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    let (w, h) = (400, 150);
    let x = (sw - w) / 2;
    let y = (sh - h) / 2;
    let spec = WindowSpec {
        class_name: "NewborgWinUtils.KeepRevert",
        title: "Keep display changes?",
        style: (WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_VISIBLE).0,
        ex_style: (WS_EX_TOPMOST | WS_EX_DLGMODALFRAME).0,
        x,
        y,
        width: w,
        height: h,
        parent: Hwnd::NULL,
        message_only: false,
        black_background: false,
        icon: None,
    };
    let Ok(hwnd) = create_window(&spec, handler.clone()) else {
        return KeepRevertChoice::Revert;
    };
    let font = create_ui_font(15);
    let initial = format!(
        "Keep the \"{preset_title}\" display arrangement?\nReverting automatically in {} s…",
        KeepCountdown::SECONDS
    );
    if let Some(lbl) = create_child(hwnd, "STATIC", &initial, 0, PixelRect::new(16, 16, 360, 48), 100, font) {
        handler.label.set(lbl);
    }
    let _ = create_child(
        hwnd,
        "BUTTON",
        "Keep changes",
        (BS_DEFPUSHBUTTON | WS_TABSTOP.0 as i32) as u32,
        PixelRect::new(150, 74, 112, 30),
        ID_KEEP as isize,
        font,
    );
    let _ = create_child(
        hwnd,
        "BUTTON",
        "Revert",
        (BS_PUSHBUTTON | WS_TABSTOP.0 as i32) as u32,
        PixelRect::new(270, 74, 100, 30),
        ID_REVERT as isize,
        font,
    );
    show(hwnd, SW_SHOW.0);
    // SAFETY: bring confirmation dialog to front so the user can click Keep.
    let _ = unsafe { SetForegroundWindow(hwnd.raw()) };
    set_timer(hwnd, TIMER_COUNTDOWN, 250);

    let mut msg = MSG::default();
    while handler.choice.get().is_none() && crate::window::is_window(hwnd) {
        // SAFETY: modal message loop until Keep, Revert, or timeout closes `hwnd`.
        let r = unsafe { GetMessageW(&mut msg, None, 0, 0) }.0;
        if r <= 0 {
            if r == 0 {
                // Re-post WM_QUIT so the outer app loop observes it.
                // SAFETY: re-posting WM_QUIT with the original exit code.
                unsafe { PostQuitMessage(msg.wParam.0 as i32) };
            }
            break;
        }
        // SAFETY: standard dialog keyboard handling (Tab / Enter / Esc).
        if unsafe { IsDialogMessageW(hwnd.raw(), &msg) }.as_bool() {
            continue;
        }
        // SAFETY: standard translate/dispatch.
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    if crate::window::is_window(hwnd) {
        // SAFETY: ensure dialog window is destroyed.
        let _ = unsafe { DestroyWindow(hwnd.raw()) };
    }
    // SAFETY: free the dialog font after controls are destroyed.
    let _ = unsafe { DeleteObject(font) };
    handler.choice.get().unwrap_or(KeepRevertChoice::Revert)
}

const ID_OK: usize = 1;
const ID_CANCEL: usize = 2;

struct RectEditHandler {
    edits: Cell<[Hwnd; 4]>,
    result: Cell<Option<Option<PixelRect>>>,
}

impl WindowHandler for RectEditHandler {
    fn on_message(&self, hwnd: Hwnd, msg: u32, wparam: usize, _lparam: isize) -> Option<isize> {
        match msg {
            WM_COMMAND => {
                let id = wparam & 0xffff;
                if id == ID_OK {
                    let e = self.edits.get();
                    if let (Some(x), Some(y), Some(w), Some(h)) = (
                        read_control_i32(e[0]),
                        read_control_i32(e[1]),
                        read_control_i32(e[2]),
                        read_control_i32(e[3]),
                    ) {
                        self.result.set(Some(Some(PixelRect::new(x, y, w, h))));
                        destroy(hwnd);
                    }
                    return Some(0);
                }
                if id == ID_CANCEL {
                    self.result.set(Some(None));
                    destroy(hwnd);
                    return Some(0);
                }
                None
            }
            WM_CLOSE => {
                self.result.set(Some(None));
                destroy(hwnd);
                Some(0)
            }
            _ => None,
        }
    }
}

/// Modal numeric entry dialog for editing `(x, y, width, height)` in pixels of a selected zone.
pub fn edit_zone_rect_dialog(owner: Hwnd, current: PixelRect) -> Option<PixelRect> {
    let _ = BM_CLICK;
    let handler = Rc::new(RectEditHandler { edits: Cell::new([Hwnd::NULL; 4]), result: Cell::new(None) });
    // SAFETY: GetSystemMetrics has no preconditions.
    let (sw, sh) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    let (w, h) = (300, 210);
    let spec = WindowSpec {
        class_name: "NewborgWinUtils.RectEdit",
        title: "Zone position & size (px)",
        style: (WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_VISIBLE).0,
        ex_style: (WS_EX_TOPMOST | WS_EX_DLGMODALFRAME).0,
        x: (sw - w) / 2,
        y: (sh - h) / 2,
        width: w,
        height: h,
        parent: owner,
        message_only: false,
        black_background: false,
        icon: None,
    };
    let hwnd = create_window(&spec, handler.clone()).ok()?;
    let font = create_ui_font(15);
    let fields =
        [("X:", current.x), ("Y:", current.y), ("Width:", current.width), ("Height:", current.height)];
    let mut edit_hwnds = [Hwnd::NULL; 4];
    for (i, (lbl, val)) in fields.iter().enumerate() {
        let row_y = 16 + (i as i32) * 32;
        let _ = create_child(
            hwnd,
            "STATIC",
            lbl,
            0,
            PixelRect::new(16, row_y + 3, 72, 22),
            (200 + i) as isize,
            font,
        );
        if let Some(eh) = create_child(
            hwnd,
            "EDIT",
            &val.to_string(),
            WS_BORDER.0 | WS_TABSTOP.0 | ES_AUTOHSCROLL as u32 | ES_NUMBER as u32,
            PixelRect::new(96, row_y, 170, 24),
            (300 + i) as isize,
            font,
        ) {
            edit_hwnds[i] = eh;
        }
    }
    handler.edits.set(edit_hwnds);
    let _ = create_child(
        hwnd,
        "BUTTON",
        "Apply",
        (BS_DEFPUSHBUTTON | WS_TABSTOP.0 as i32) as u32,
        PixelRect::new(96, 146, 80, 28),
        ID_OK as isize,
        font,
    );
    let _ = create_child(
        hwnd,
        "BUTTON",
        "Cancel",
        (BS_PUSHBUTTON | WS_TABSTOP.0 as i32) as u32,
        PixelRect::new(186, 146, 80, 28),
        ID_CANCEL as isize,
        font,
    );
    show(hwnd, SW_SHOW.0);
    // SAFETY: focus our modal dialog.
    let _ = unsafe { SetForegroundWindow(hwnd.raw()) };

    let mut msg = MSG::default();
    while handler.result.get().is_none() && crate::window::is_window(hwnd) {
        // SAFETY: modal loop until Apply or Cancel closes `hwnd`.
        let r = unsafe { GetMessageW(&mut msg, None, 0, 0) }.0;
        if r <= 0 {
            if r == 0 {
                // SAFETY: propagate WM_QUIT.
                unsafe { PostQuitMessage(msg.wParam.0 as i32) };
            }
            break;
        }
        // SAFETY: standard dialog Tab/Enter/Esc handling.
        if unsafe { IsDialogMessageW(hwnd.raw(), &msg) }.as_bool() {
            continue;
        }
        // SAFETY: standard dispatch.
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    if crate::window::is_window(hwnd) {
        // SAFETY: ensure destroyed.
        let _ = unsafe { DestroyWindow(hwnd.raw()) };
    }
    // SAFETY: free font after controls are destroyed.
    let _ = unsafe { DeleteObject(font) };
    handler.result.get().flatten()
}
