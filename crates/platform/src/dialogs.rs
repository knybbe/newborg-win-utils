//! Native Win32 dialogs: MessageBox helpers, modeless dialog pre-translation hook, clickable
//! discard confirmation, the 15-second Keep/Revert display countdown dialog, and the numeric
//! zone-rectangle editor dialog.

use crate::util::{from_wide, now_ms, wide, Hwnd};
use crate::window::{create_window, destroy, kill_timer, set_timer, show, WindowHandler, WindowSpec};
use newborg_core::duo::{
    keep_dialog_countdown, keep_dialog_title, CountdownState, KeepCountdown, KEEP_DIALOG_GO_BACK,
    KEEP_DIALOG_KEEP,
};
use newborg_core::feedback::{parse_custom_size, CUSTOM_SIZE_INVALID};
use newborg_core::geometry::PixelRect;
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateFontW, DeleteObject, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH,
    FF_SWISS, FW_NORMAL, HGDIOBJ, OUT_DEFAULT_PRECIS,
};
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FileOpenDialog, FileSaveDialog, IFileDialog, IFileOpenDialog, IFileSaveDialog, FOS_FILEMUSTEXIST,
    FOS_FORCEFILESYSTEM, FOS_OVERWRITEPROMPT, SIGDN_FILESYSPATH,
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
    let _modal = crate::diagnostics::ModalScope::enter();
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
    let _modal = crate::diagnostics::ModalScope::enter();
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
    let _modal = crate::diagnostics::ModalScope::enter();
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

fn read_control_text(h: Hwnd) -> String {
    let mut buf = [0u16; 64];
    // SAFETY: valid buffer length.
    let n = unsafe { GetWindowTextW(h.raw(), &mut buf) };
    from_wide(&buf[..n.max(0) as usize])
}

fn read_control_i32(h: Hwnd) -> Option<i32> {
    read_control_text(h).trim().parse::<i32>().ok()
}

/// Outcome of the 15-second Keep/Revert confirmation dialog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeepRevertChoice {
    Keep,
    Revert,
}

const ID_KEEP: usize = 1; // IDOK: Return activates Keep Arrangement
const ID_REVERT: usize = 2; // IDCANCEL: Esc activates Go Back
const TIMER_COUNTDOWN: usize = 1;

struct KeepRevertHandler {
    heading: String,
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
                        let txt = wide(&format!("{}\n{}", self.heading, keep_dialog_countdown(secs)));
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

/// Shows a topmost 15-second Keep / Go Back dialog on the primary display (Mac wording and button
/// order: "Go Back" on the left / Esc, "Keep Arrangement" on the right / Return). Automatically
/// returns [`KeepRevertChoice::Revert`] when the countdown reaches 0 or if the window is closed.
pub fn show_keep_revert_dialog(preset_title: &str) -> KeepRevertChoice {
    let _modal = crate::diagnostics::ModalScope::enter();
    let heading = keep_dialog_title(preset_title);
    let handler = Rc::new(KeepRevertHandler {
        heading: heading.clone(),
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
        title: &heading,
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
    let initial = format!("{heading}\n{}", keep_dialog_countdown(KeepCountdown::SECONDS));
    if let Some(lbl) = create_child(hwnd, "STATIC", &initial, 0, PixelRect::new(16, 16, 360, 48), 100, font) {
        handler.label.set(lbl);
    }
    // Mac button order: "Go Back" (Esc) on the left, "Keep Arrangement" (Return) on the right.
    let _ = create_child(
        hwnd,
        "BUTTON",
        KEEP_DIALOG_GO_BACK,
        (BS_PUSHBUTTON | WS_TABSTOP.0 as i32) as u32,
        PixelRect::new(16, 74, 104, 30),
        ID_REVERT as isize,
        font,
    );
    let _ = create_child(
        hwnd,
        "BUTTON",
        KEEP_DIALOG_KEEP,
        (BS_DEFPUSHBUTTON | WS_TABSTOP.0 as i32) as u32,
        PixelRect::new(224, 74, 148, 30),
        ID_KEEP as isize,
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
    let _modal = crate::diagnostics::ModalScope::enter();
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

struct DiscardHandler {
    result: Cell<Option<bool>>,
}

impl WindowHandler for DiscardHandler {
    fn on_message(&self, hwnd: Hwnd, msg: u32, wparam: usize, _lparam: isize) -> Option<isize> {
        match msg {
            WM_COMMAND => {
                let id = wparam & 0xffff;
                if id == ID_OK {
                    // Default button = Keep Editing (do not discard).
                    self.result.set(Some(false));
                    destroy(hwnd);
                    return Some(0);
                }
                if id == ID_CANCEL {
                    // Esc / Cancel = Keep Editing.
                    self.result.set(Some(false));
                    destroy(hwnd);
                    return Some(0);
                }
                if id == ID_DISCARD {
                    self.result.set(Some(true));
                    destroy(hwnd);
                    return Some(0);
                }
                None
            }
            WM_CLOSE => {
                self.result.set(Some(false));
                destroy(hwnd);
                Some(0)
            }
            _ => None,
        }
    }
}

const ID_DISCARD: usize = 3;

/// Topmost modal confirmation with custom button labels (used on Esc in the full-screen layout
/// editor: "Discard" / "Keep Editing"). Returns `true` only when the user clicks `discard_label`.
pub fn confirm_discard(owner: Hwnd, title: &str, text: &str, discard_label: &str, keep_label: &str) -> bool {
    let _modal = crate::diagnostics::ModalScope::enter();
    let handler = Rc::new(DiscardHandler { result: Cell::new(None) });
    // SAFETY: GetSystemMetrics has no preconditions.
    let (sw, sh) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    let (w, h) = (380, 148);
    let spec = WindowSpec {
        class_name: "NewborgWinUtils.DiscardConfirm",
        title,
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
    let Ok(hwnd) = create_window(&spec, handler.clone()) else {
        return confirm_yes_no(owner, title, text);
    };
    let font = create_ui_font(15);
    let _ = create_child(hwnd, "STATIC", text, 0, PixelRect::new(16, 16, 336, 40), 100, font);
    let _ = create_child(
        hwnd,
        "BUTTON",
        discard_label,
        (BS_PUSHBUTTON | WS_TABSTOP.0 as i32) as u32,
        PixelRect::new(136, 68, 96, 30),
        ID_DISCARD as isize,
        font,
    );
    let _ = create_child(
        hwnd,
        "BUTTON",
        keep_label,
        (BS_DEFPUSHBUTTON | WS_TABSTOP.0 as i32) as u32,
        PixelRect::new(240, 68, 112, 30),
        ID_OK as isize,
        font,
    );
    show(hwnd, SW_SHOW.0);
    // SAFETY: focus our modal dialog above the editor.
    let _ = unsafe { SetForegroundWindow(hwnd.raw()) };

    let mut msg = MSG::default();
    while handler.result.get().is_none() && crate::window::is_window(hwnd) {
        // SAFETY: modal loop until a button or close ends `hwnd`.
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
    handler.result.get().unwrap_or(false)
}

struct CustomSizeHandler {
    edits: Cell<[Hwnd; 2]>,
    error_label: Cell<Hwnd>,
    result: Cell<Option<Option<(i32, i32)>>>,
}

impl WindowHandler for CustomSizeHandler {
    fn on_message(&self, hwnd: Hwnd, msg: u32, wparam: usize, _lparam: isize) -> Option<isize> {
        match msg {
            WM_COMMAND => {
                let id = wparam & 0xffff;
                if id == ID_OK {
                    let e = self.edits.get();
                    let w_txt = read_control_text(e[0]);
                    let h_txt = read_control_text(e[1]);
                    if let Some(size) = parse_custom_size(&w_txt, &h_txt) {
                        self.result.set(Some(Some(size)));
                        destroy(hwnd);
                    } else {
                        let lbl = self.error_label.get();
                        if !lbl.is_null() {
                            let msg = wide(CUSTOM_SIZE_INVALID);
                            // SAFETY: updating our own STATIC label with NUL-terminated UTF-16.
                            let _ = unsafe { SetWindowTextW(lbl.raw(), PCWSTR(msg.as_ptr())) };
                        }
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

/// Modal numeric entry dialog for resizing a window to a custom width × height in pixels
/// (minimum 50 px each side). Returns `None` on Cancel.
pub fn custom_size_dialog(owner: Hwnd, initial: (i32, i32)) -> Option<(i32, i32)> {
    let _modal = crate::diagnostics::ModalScope::enter();
    let handler = Rc::new(CustomSizeHandler {
        edits: Cell::new([Hwnd::NULL; 2]),
        error_label: Cell::new(Hwnd::NULL),
        result: Cell::new(None),
    });
    // SAFETY: GetSystemMetrics has no preconditions.
    let (sw, sh) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    let (w, h) = (320, 186);
    let spec = WindowSpec {
        class_name: "NewborgWinUtils.CustomSize",
        title: "Custom size (pixels)",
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
    let fields = [("Width (px):", initial.0), ("Height (px):", initial.1)];
    let mut edit_hwnds = [Hwnd::NULL; 2];
    for (i, (lbl, val)) in fields.iter().enumerate() {
        let row_y = 16 + (i as i32) * 34;
        let _ = create_child(
            hwnd,
            "STATIC",
            lbl,
            0,
            PixelRect::new(16, row_y + 3, 88, 22),
            (200 + i) as isize,
            font,
        );
        if let Some(eh) = create_child(
            hwnd,
            "EDIT",
            &val.to_string(),
            WS_BORDER.0 | WS_TABSTOP.0 | ES_AUTOHSCROLL as u32 | ES_NUMBER as u32,
            PixelRect::new(112, row_y, 178, 24),
            (300 + i) as isize,
            font,
        ) {
            edit_hwnds[i] = eh;
        }
    }
    handler.edits.set(edit_hwnds);
    if let Some(err) = create_child(hwnd, "STATIC", "", 0, PixelRect::new(16, 86, 274, 22), 250, font) {
        handler.error_label.set(err);
    }
    let _ = create_child(
        hwnd,
        "BUTTON",
        "Apply",
        (BS_DEFPUSHBUTTON | WS_TABSTOP.0 as i32) as u32,
        PixelRect::new(120, 114, 80, 28),
        ID_OK as isize,
        font,
    );
    let _ = create_child(
        hwnd,
        "BUTTON",
        "Cancel",
        (BS_PUSHBUTTON | WS_TABSTOP.0 as i32) as u32,
        PixelRect::new(210, 114, 80, 28),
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

fn configure_json_dialog(dialog: &IFileDialog, title: &str, extra_flags: u32) -> Result<(), String> {
    let title_w = wide(title);
    let json_name = wide("JSON files (*.json)");
    let json_spec = wide("*.json");
    let all_name = wide("All files (*.*)");
    let all_spec = wide("*.*");
    let def_ext = wide("json");
    let specs = [
        COMDLG_FILTERSPEC { pszName: PCWSTR(json_name.as_ptr()), pszSpec: PCWSTR(json_spec.as_ptr()) },
        COMDLG_FILTERSPEC { pszName: PCWSTR(all_name.as_ptr()), pszSpec: PCWSTR(all_spec.as_ptr()) },
    ];
    // SAFETY: COM dialog configured with NUL-terminated UTF-16 strings that live across the calls.
    unsafe {
        let _ = dialog.SetTitle(PCWSTR(title_w.as_ptr()));
        dialog.SetFileTypes(&specs).map_err(|e| format!("SetFileTypes failed: {e}"))?;
        let _ = dialog.SetDefaultExtension(PCWSTR(def_ext.as_ptr()));
        if let Ok(mut opts) = dialog.GetOptions() {
            opts.0 |= extra_flags;
            let _ = dialog.SetOptions(opts);
        }
    }
    Ok(())
}

fn dialog_result_path(dialog: &IFileDialog) -> Option<PathBuf> {
    // SAFETY: GetResult returns an IShellItem; GetDisplayName allocates a PWSTR via CoTaskMemAlloc.
    let item = unsafe { dialog.GetResult() }.ok()?;
    // SAFETY: `item` is valid; SIGDN_FILESYSPATH returns a NUL-terminated filesystem path.
    let pwstr = unsafe { item.GetDisplayName(SIGDN_FILESYSPATH) }.ok()?;
    // SAFETY: `pwstr` is valid NUL-terminated UTF-16 returned by GetDisplayName.
    let s = unsafe { pwstr.to_string() }.ok();
    // SAFETY: freeing allocator-owned string from GetDisplayName.
    unsafe { CoTaskMemFree(Some(pwstr.0 as *const _)) };
    s.map(PathBuf::from)
}

/// Native Windows Open dialog filtered to `.json` files. Returns `None` when cancelled.
pub fn pick_open_json_file(owner: Hwnd, title: &str) -> Option<PathBuf> {
    let _modal = crate::diagnostics::ModalScope::enter();
    // SAFETY: COM is STA-initialized on the UI thread; FileOpenDialog is the standard Shell dialog.
    let dialog: IFileOpenDialog =
        unsafe { CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER) }.ok()?;
    let base: &IFileDialog = &dialog;
    if configure_json_dialog(base, title, FOS_FORCEFILESYSTEM.0 | FOS_FILEMUSTEXIST.0).is_err() {
        return None;
    }
    // SAFETY: displays the standard modal open file dialog owned by `owner`.
    unsafe { base.Show(owner.opt()) }.ok()?;
    dialog_result_path(base)
}

/// Native Windows Save dialog filtered to `.json` files with `default_name` pre-filled.
/// Returns `None` when cancelled.
pub fn pick_save_json_file(owner: Hwnd, title: &str, default_name: &str) -> Option<PathBuf> {
    let _modal = crate::diagnostics::ModalScope::enter();
    // SAFETY: COM is STA-initialized on the UI thread; FileSaveDialog is the standard Shell dialog.
    let dialog: IFileSaveDialog =
        unsafe { CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER) }.ok()?;
    let base: &IFileDialog = &dialog;
    if configure_json_dialog(base, title, FOS_FORCEFILESYSTEM.0 | FOS_OVERWRITEPROMPT.0).is_err() {
        return None;
    }
    let name_w = wide(default_name);
    // SAFETY: `name_w` is NUL-terminated UTF-16.
    let _ = unsafe { base.SetFileName(PCWSTR(name_w.as_ptr())) };
    // SAFETY: displays the standard modal save file dialog owned by `owner`.
    unsafe { base.Show(owner.opt()) }.ok()?;
    dialog_result_path(base)
}
