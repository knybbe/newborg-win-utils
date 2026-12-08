//! Native Win32 dialogs: MessageBox helpers, clickable discard confirmation, the 15-second
//! Keep/Revert display countdown dialog, and the numeric zone-rectangle and custom-size dialogs. The custom dialogs share a DPI-aware host
//! (PerMonitorV2: per-DPI font and layout, WM_DPICHANGED) that follows the app light/dark mode.

use crate::util::{from_wide, hiword, now_ms, rect_from, wide, Hwnd};
use crate::window::{
    create_window, destroy, kill_timer, set_timer, show, ClassBackground, WindowHandler, WindowSpec,
};
use newborg_core::dialog_layout::{self, layout_form, ButtonAlign, FormLayout, FormMeasure, FormSpec};
use newborg_core::duo::{
    keep_dialog_countdown, keep_dialog_title, CountdownState, KeepCountdown, KEEP_DIALOG_GO_BACK,
    KEEP_DIALOG_KEEP,
};
use newborg_core::feedback::{custom_size_hint, parse_custom_size, CUSTOM_SIZE_INVALID};
use newborg_core::geometry::PixelRect;
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;
use windows::core::{BOOL, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HANDLE, LPARAM, POINT, RECT, SIZE, WAIT_FAILED, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWINDOWATTRIBUTE,
};
use windows::Win32::Graphics::Gdi::{
    CreateFontIndirectW, CreateFontW, CreateSolidBrush, DeleteObject, DrawTextW, FillRect, GetDC,
    GetMonitorInfoW, GetTextExtentPoint32W, GetTextMetricsW, MonitorFromPoint, MonitorFromWindow,
    RedrawWindow, ReleaseDC, SelectObject, SetBkColor, SetTextColor, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS,
    DEFAULT_CHARSET, DEFAULT_PITCH, DT_CALCRECT, DT_EXPANDTABS, DT_NOPREFIX, DT_WORDBREAK, FF_SWISS,
    FW_NORMAL, HBRUSH, HDC, HFONT, HGDIOBJ, MONITORINFO, MONITOR_DEFAULTTOPRIMARY, OUT_DEFAULT_PRECIS,
    RDW_ALLCHILDREN, RDW_ERASE, RDW_FRAME, RDW_INVALIDATE, TEXTMETRICW,
};
use windows::Win32::System::ApplicationInstallationAndServicing::{
    ActivateActCtx, CreateActCtxW, DeactivateActCtx, ACTCTXW,
};
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemServices::{SS_LEFT, SS_NOPREFIX};
use windows::Win32::System::Threading::INFINITE;
use windows::Win32::System::WindowsProgramming::{
    ACTCTX_FLAG_HMODULE_VALID, ACTCTX_FLAG_RESOURCE_NAME_VALID,
};
use windows::Win32::UI::Controls::{SetWindowTheme, EM_SETRECT, EM_SETSEL};
use windows::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, GetDpiForMonitor, GetDpiForWindow, SystemParametersInfoForDpi,
    MDT_EFFECTIVE_DPI,
};
use windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FileOpenDialog, FileSaveDialog, IFileDialog, IFileOpenDialog, IFileSaveDialog, FOS_FILEMUSTEXIST,
    FOS_FORCEFILESYSTEM, FOS_OVERWRITEPROMPT, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DispatchMessageW, GetClientRect, GetSystemMetrics, GetWindowRect, GetWindowTextW,
    IsDialogMessageW, IsWindowVisible, MessageBoxW, MsgWaitForMultipleObjectsEx, PeekMessageW,
    PostQuitMessage, SendMessageW, SetForegroundWindow, SetWindowPos, SetWindowTextW, TranslateMessage,
    BS_DEFPUSHBUTTON, BS_PUSHBUTTON, EN_CHANGE, ES_AUTOHSCROLL, ES_MULTILINE, ES_NUMBER, HMENU, IDYES,
    MB_ICONERROR, MB_ICONINFORMATION, MB_ICONQUESTION, MB_OK, MB_SETFOREGROUND, MB_TOPMOST, MB_YESNO, MSG,
    MWMO_INPUTAVAILABLE, NONCLIENTMETRICSW, PM_REMOVE, QS_ALLINPUT, SM_CXSCREEN, SM_CYSCREEN,
    SPI_GETNONCLIENTMETRICS, SWP_NOACTIVATE, SWP_NOZORDER, SW_SHOW, WINDOW_EX_STYLE, WINDOW_STYLE, WM_CLOSE,
    WM_COMMAND, WM_CTLCOLORBTN, WM_CTLCOLOREDIT, WM_CTLCOLORSTATIC, WM_DPICHANGED, WM_ENDSESSION,
    WM_ERASEBKGND, WM_GETDPISCALEDSIZE, WM_QUIT, WM_SETFONT, WM_SETTINGCHANGE, WM_THEMECHANGED, WM_TIMER,
    WS_CAPTION, WS_CHILD, WS_EX_CLIENTEDGE, WS_EX_DLGMODALFRAME, WS_EX_TOPMOST, WS_POPUP, WS_SYSMENU,
    WS_TABSTOP, WS_VISIBLE,
};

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

// ---------------------------------------------------------------------------------------------
// DPI-aware dialog host shared by the Keep/Go Back, discard, zone rectangle and custom size
// dialogs. Layout is computed by `newborg_core::dialog_layout` from DIP metrics and text measured
// with the per-DPI system message font; the window follows WM_GETDPISCALEDSIZE / WM_DPICHANGED
// under PerMonitorV2; colours follow the app light/dark mode like the tray menus.
// ---------------------------------------------------------------------------------------------

/// Resource id of `crates/app/comctl6.manifest` (Common Controls v6). Deliberately not 1: the
/// process default activation context (and therefore MessageBox, Settings and the startup path)
/// stays as it is; only these dialogs' controls are created inside the v6 context so they get
/// themed (and dark-mode capable) buttons and edit boxes.
const COMCTL6_MANIFEST_ID: usize = 2;

fn comctl6_context() -> Option<HANDLE> {
    static CTX: OnceLock<isize> = OnceLock::new();
    let raw = *CTX.get_or_init(|| {
        let Ok(exe) = std::env::current_exe() else { return 0 };
        let exe_w = wide(&exe.to_string_lossy());
        // SAFETY: GetModuleHandleW(None) returns the handle of the running executable.
        let Ok(module) = (unsafe { GetModuleHandleW(None) }) else { return 0 };
        let desc = ACTCTXW {
            cbSize: std::mem::size_of::<ACTCTXW>() as u32,
            dwFlags: ACTCTX_FLAG_RESOURCE_NAME_VALID | ACTCTX_FLAG_HMODULE_VALID,
            lpSource: PCWSTR(exe_w.as_ptr()),
            // MAKEINTRESOURCEW(COMCTL6_MANIFEST_ID)
            lpResourceName: PCWSTR(COMCTL6_MANIFEST_ID as *const u16),
            hModule: module,
            ..Default::default()
        };
        // SAFETY: `desc` is fully initialised with cbSize; the strings outlive the call. The
        // returned context is cached for the process lifetime (never released).
        match unsafe { CreateActCtxW(&desc) } {
            Ok(h) => h.0 as isize,
            Err(e) => {
                log::info!("dialogs: Common Controls v6 context unavailable ({e}); classic controls");
                0
            }
        }
    });
    (raw != 0).then_some(HANDLE(raw as *mut _))
}

/// Activates the Common Controls v6 context for the lifetime of the guard (window creation).
struct ActivationScope(Option<usize>);

impl ActivationScope {
    fn enter() -> Self {
        let Some(ctx) = comctl6_context() else { return ActivationScope(None) };
        let mut cookie = 0usize;
        // SAFETY: `ctx` is a valid activation context handle; `cookie` receives the token that
        // must be passed to DeactivateActCtx on this same thread (done in Drop).
        match unsafe { ActivateActCtx(Some(ctx), &mut cookie) } {
            Ok(()) => ActivationScope(Some(cookie)),
            Err(_) => ActivationScope(None),
        }
    }
}

impl Drop for ActivationScope {
    fn drop(&mut self) {
        if let Some(cookie) = self.0 {
            // SAFETY: deactivates the context activated in `enter` on the same thread (LIFO).
            let _ = unsafe { DeactivateActCtx(0, cookie) };
        }
    }
}

/// Owned GDI font (the system message font at one DPI).
struct Font(HFONT);

impl Font {
    fn for_dpi(dpi: u32) -> Font {
        let mut ncm = NONCLIENTMETRICSW {
            cbSize: std::mem::size_of::<NONCLIENTMETRICSW>() as u32,
            ..Default::default()
        };
        // SAFETY: `ncm` is a valid, writable NONCLIENTMETRICSW with cbSize set.
        let ok = unsafe {
            SystemParametersInfoForDpi(
                SPI_GETNONCLIENTMETRICS.0,
                ncm.cbSize,
                Some(&mut ncm as *mut NONCLIENTMETRICSW as *mut core::ffi::c_void),
                0,
                dpi,
            )
        }
        .is_ok();
        if ok {
            // SAFETY: lfMessageFont is a valid LOGFONTW filled in by the system.
            let f = unsafe { CreateFontIndirectW(&ncm.lfMessageFont) };
            if !f.is_invalid() {
                return Font(f);
            }
        }
        let face = wide("Segoe UI");
        // SAFETY: standard CreateFontW with a NUL-terminated face name (9 pt at `dpi`).
        let f = unsafe {
            CreateFontW(
                -dialog_layout::scale(12, dpi),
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
        Font(f)
    }

    fn obj(&self) -> HGDIOBJ {
        HGDIOBJ(self.0 .0)
    }
}

impl Drop for Font {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: we own this font; controls using it were switched or destroyed first.
            let _ = unsafe { DeleteObject(self.obj()) };
        }
    }
}

/// Screen DC with `font` selected, for text measurement.
struct Measurer {
    dc: HDC,
    old: HGDIOBJ,
}

impl Measurer {
    fn new(font: &Font) -> Option<Measurer> {
        // SAFETY: GetDC(None) returns the screen DC (released in Drop).
        let dc = unsafe { GetDC(None) };
        if dc.is_invalid() {
            return None;
        }
        // SAFETY: selecting our valid font into the DC; the previous object is restored in Drop.
        let old = unsafe { SelectObject(dc, font.obj()) };
        Some(Measurer { dc, old })
    }

    fn line_height(&self) -> i32 {
        let mut tm = TEXTMETRICW::default();
        // SAFETY: valid DC and out-pointer.
        let _ = unsafe { GetTextMetricsW(self.dc, &mut tm) };
        tm.tmHeight
    }

    fn text_width(&self, text: &str) -> i32 {
        let w: Vec<u16> = text.encode_utf16().collect();
        let mut size = SIZE::default();
        // SAFETY: valid DC, slice and out-pointer.
        let _ = unsafe { GetTextExtentPoint32W(self.dc, &w, &mut size) };
        size.cx
    }

    /// Height of `text` word-wrapped to `width` exactly as a SS_NOPREFIX static draws it.
    fn wrapped_height(&self, text: &str, width: i32) -> i32 {
        let mut w: Vec<u16> = text.encode_utf16().collect();
        if w.is_empty() {
            return 0;
        }
        let mut r = RECT { left: 0, top: 0, right: width.max(1), bottom: 0 };
        // SAFETY: valid DC; DT_CALCRECT only writes `r`; the buffer is not modified.
        let _ = unsafe {
            DrawTextW(self.dc, &mut w, &mut r, DT_CALCRECT | DT_WORDBREAK | DT_EXPANDTABS | DT_NOPREFIX)
        };
        r.bottom - r.top
    }
}

impl Drop for Measurer {
    fn drop(&mut self) {
        // SAFETY: restore the original object and release the screen DC obtained in `new`.
        unsafe {
            SelectObject(self.dc, self.old);
            ReleaseDC(None, self.dc);
        }
    }
}

const DARK_BG: COLORREF = COLORREF(0x0020_2020);
const DARK_EDIT_BG: COLORREF = COLORREF(0x002B_2B2B);
const DARK_TEXT: COLORREF = COLORREF(0x00FF_FFFF);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CtlKind {
    /// Wrapping text at the top (heading / question).
    Message,
    /// Field label left of an edit box.
    Label,
    Edit,
    Button {
        default: bool,
    },
    /// Wrapping status/error line below the fields.
    Status,
}

struct CtlDef {
    id: usize,
    kind: CtlKind,
    text: String,
    /// Text used for sizing when the live text varies (countdown, error message).
    measure: Option<String>,
}

impl CtlDef {
    fn new(id: usize, kind: CtlKind, text: &str) -> Self {
        CtlDef { id, kind, text: text.to_string(), measure: None }
    }

    fn measured_by(mut self, text: &str) -> Self {
        self.measure = Some(text.to_string());
        self
    }

    fn measure_text(&self) -> &str {
        self.measure.as_deref().unwrap_or(&self.text)
    }
}

struct DialogDef {
    class_name: &'static str,
    title: String,
    owner: Hwnd,
    form: FormSpec,
    controls: Vec<CtlDef>,
}

const DIALOG_STYLE: WINDOW_STYLE = WINDOW_STYLE(WS_POPUP.0 | WS_CAPTION.0 | WS_SYSMENU.0);
const DIALOG_EX_STYLE: WINDOW_EX_STYLE = WINDOW_EX_STYLE(WS_EX_TOPMOST.0 | WS_EX_DLGMODALFRAME.0);

/// Per-dialog behaviour (buttons, deadlines, close). Called without any host borrow held, so it
/// may destroy the window.
trait DialogLogic {
    /// Called once after all controls have been created and themed, before showing the dialog.
    fn on_open(&self, _host: &DialogHost, _hwnd: Hwnd) {}
    fn command(&self, host: &DialogHost, hwnd: Hwnd, id: usize);
    /// Called when an EDIT control sends `EN_CHANGE`.
    fn edit_changed(&self, _host: &DialogHost, _hwnd: Hwnd, _id: usize) {}
    /// Deadline work (the Keep countdown). Returns the milliseconds until it is due again, or
    /// `None` when the dialog has no deadline. Must be idempotent: it runs on every wake-up.
    fn poll(&self, _host: &DialogHost, _hwnd: Hwnd) -> Option<u64> {
        None
    }
    /// The Windows session is ending (`WM_ENDSESSION` with `wParam` TRUE). The process can be
    /// terminated as soon as this returns, so any undo must happen synchronously here.
    fn session_ending(&self, _host: &DialogHost, _hwnd: Hwnd) {}
    fn close(&self, host: &DialogHost, hwnd: Hwnd);
    fn done(&self) -> bool;
}

/// One-shot timer re-armed by [`DialogHost::poll`] for the next deadline. It only matters while
/// another modal loop on this thread (tray menu, message box) runs instead of [`run_modal`],
/// which waits for the same deadline itself.
const TIMER_POLL: usize = 1;

struct DialogHost {
    def: DialogDef,
    logic: Rc<dyn DialogLogic>,
    controls: RefCell<Vec<(usize, CtlKind, Hwnd)>>,
    font: RefCell<Option<Font>>,
    dpi: Cell<u32>,
    line_height: Cell<i32>,
    dark: Cell<bool>,
    bg_brush: HBRUSH,
    edit_brush: HBRUSH,
}

impl Drop for DialogHost {
    fn drop(&mut self) {
        // SAFETY: brushes created in `DialogHost::new` and owned by the host.
        unsafe {
            let _ = DeleteObject(HGDIOBJ(self.bg_brush.0));
            let _ = DeleteObject(HGDIOBJ(self.edit_brush.0));
        }
    }
}

/// Dev-only layout DPI for `--show-dialog` screenshots (0 = use the window's real DPI).
static DEV_LAYOUT_DPI: AtomicU32 = AtomicU32::new(0);

/// Lays out (and picks the font for) every following custom dialog at `dpi` instead of its
/// monitor's DPI, so one screen can produce screenshots of every scale. The caption and frame
/// stay at the real DPI. Only the hidden `--show-dialog` dev flag calls this (from
/// `NEWBORG_DIALOG_DPI`); nothing else sets it, so the variable is ignored otherwise.
pub fn set_dev_layout_dpi(dpi: Option<u32>) {
    DEV_LAYOUT_DPI.store(dpi.unwrap_or(0), Ordering::Relaxed);
}

/// DPI used for layout and font: the dev override if set, else the window's DPI.
fn layout_dpi(window_dpi: u32) -> u32 {
    match DEV_LAYOUT_DPI.load(Ordering::Relaxed) {
        0 => window_dpi,
        dpi => dpi,
    }
}

/// Outer window size for a client area at `dpi` (caption and frame scaled for that DPI).
fn outer_size(layout: &FormLayout, dpi: u32) -> (i32, i32) {
    let mut r = RECT { left: 0, top: 0, right: layout.client_width, bottom: layout.client_height };
    // SAFETY: valid RECT out-pointer; the styles match the window we create.
    if unsafe { AdjustWindowRectExForDpi(&mut r, DIALOG_STYLE, false, DIALOG_EX_STYLE, dpi) }.is_err() {
        return (layout.client_width, layout.client_height);
    }
    (r.right - r.left, r.bottom - r.top)
}

/// Work area and effective DPI of the monitor the dialog should appear on: the owner's monitor
/// when the owner is visible (layout editor), otherwise the primary monitor.
fn placement_monitor(owner: Hwnd) -> (PixelRect, u32) {
    // SAFETY: IsWindowVisible accepts any handle.
    let owner_visible = !owner.is_null() && unsafe { IsWindowVisible(owner.raw()) }.as_bool();
    // SAFETY: MonitorFrom* never fail with MONITOR_DEFAULTTOPRIMARY.
    let mon = unsafe {
        if owner_visible {
            MonitorFromWindow(owner.raw(), MONITOR_DEFAULTTOPRIMARY)
        } else {
            MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY)
        }
    };
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    // SAFETY: valid monitor handle and MONITORINFO with cbSize set.
    let work = if unsafe { GetMonitorInfoW(mon, &mut mi) }.as_bool() {
        rect_from(&mi.rcWork)
    } else {
        // SAFETY: GetSystemMetrics has no preconditions.
        let (w, h) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
        PixelRect::new(0, 0, w, h)
    };
    let (mut dx, mut dy) = (0u32, 0u32);
    // SAFETY: valid monitor handle and out-pointers.
    let dpi = match unsafe { GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) } {
        Ok(()) if dx > 0 => dx,
        _ => dialog_layout::BASE_DPI,
    };
    (work, dpi)
}

fn create_child(parent: Hwnd, ctl: &CtlDef, rect: PixelRect, font: &Font) -> Option<Hwnd> {
    let (class, style, ex_style) = match ctl.kind {
        CtlKind::Message | CtlKind::Label | CtlKind::Status => ("STATIC", SS_LEFT.0 | SS_NOPREFIX.0, 0),
        CtlKind::Edit => (
            "EDIT",
            // ES_MULTILINE (without ES_WANTRETURN) enables EM_SETRECT for vertical centring while
            // IsDialogMessageW still routes Return to the default button and Tab between controls.
            WS_TABSTOP.0 | ES_MULTILINE as u32 | ES_AUTOHSCROLL as u32 | ES_NUMBER as u32,
            WS_EX_CLIENTEDGE.0,
        ),
        CtlKind::Button { default } => {
            let bs = if default { BS_DEFPUSHBUTTON } else { BS_PUSHBUTTON };
            ("BUTTON", bs as u32 | WS_TABSTOP.0, 0)
        }
    };
    let c = wide(class);
    let t = wide(&ctl.text);
    // SAFETY: creating a standard Win32 child control (STATIC / BUTTON / EDIT) owned by `parent`.
    let child = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(ex_style),
            PCWSTR(c.as_ptr()),
            PCWSTR(t.as_ptr()),
            WINDOW_STYLE(WS_CHILD.0 | WS_VISIBLE.0 | style),
            rect.x,
            rect.y,
            rect.width,
            rect.height,
            Some(parent.raw()),
            Some(HMENU(ctl.id as *mut _)),
            None,
            None,
        )
    }
    .ok()?;
    // SAFETY: sending WM_SETFONT to our newly created child control.
    unsafe {
        let _ = SendMessageW(child, WM_SETFONT, Some(WPARAM(font.obj().0 as usize)), Some(LPARAM(0)));
    }
    Some(Hwnd::from_raw(child))
}

impl DialogHost {
    fn new(def: DialogDef, logic: Rc<dyn DialogLogic>, dpi: u32) -> Self {
        // SAFETY: CreateSolidBrush has no preconditions; brushes are deleted in Drop.
        let (bg_brush, edit_brush) = unsafe { (CreateSolidBrush(DARK_BG), CreateSolidBrush(DARK_EDIT_BG)) };
        DialogHost {
            def,
            logic,
            controls: RefCell::new(Vec::new()),
            font: RefCell::new(None),
            dpi: Cell::new(dpi),
            line_height: Cell::new(dialog_layout::scale(16, layout_dpi(dpi))),
            dark: Cell::new(false),
            bg_brush,
            edit_brush,
        }
    }

    /// Lays the dialog out at `dpi` with `font` (measuring all texts with it). Pure query: returns
    /// `(layout, line_height)` without mutating host state (safe for `WM_GETDPISCALEDSIZE`).
    fn layout(&self, font: &Font, dpi: u32) -> (FormLayout, i32) {
        let measurer = Measurer::new(font);
        let fallback_line = dialog_layout::scale(16, dpi);
        let line = measurer.as_ref().map(|m| m.line_height()).filter(|&h| h > 0).unwrap_or(fallback_line);
        let width_of = |text: &str| match &measurer {
            Some(m) => m.text_width(text),
            None => text.chars().count() as i32 * dialog_layout::scale(7, dpi),
        };
        let height_of = |text: &str, w: i32| match &measurer {
            Some(m) => m.wrapped_height(text, w),
            None => {
                let per_line = (w / dialog_layout::scale(7, dpi)).max(1) as usize;
                let lines: usize = text.lines().map(|l| l.chars().count().div_ceil(per_line).max(1)).sum();
                lines as i32 * line
            }
        };
        let ctl = |id: Option<usize>| id.and_then(|id| self.def.controls.iter().find(|c| c.id == id));
        let label_width = self
            .def
            .controls
            .iter()
            .filter(|c| c.kind == CtlKind::Label)
            .map(|c| width_of(c.measure_text()))
            .max();
        let button_widths: Vec<i32> = self
            .def
            .form
            .buttons
            .iter()
            .map(|&id| ctl(Some(id)).map_or(0, |c| width_of(c.measure_text())))
            .collect();
        let message = ctl(self.def.form.message).map(|c| c.measure_text());
        let status = ctl(self.def.form.status).map(|c| c.measure_text());
        let message_height = |w: i32| message.map_or(0, |t| height_of(t, w));
        let status_height = |w: i32| status.map_or(0, |t| height_of(t, w));
        let m = FormMeasure {
            dpi,
            line_height: line,
            label_width: label_width.unwrap_or(0),
            button_text_widths: &button_widths,
            message_height: &message_height,
            status_height: &status_height,
        };
        (layout_form(&self.def.form, &m), line)
    }

    fn control(&self, id: usize) -> Hwnd {
        self.controls.borrow().iter().find(|(i, _, _)| *i == id).map_or(Hwnd::NULL, |&(_, _, h)| h)
    }

    fn set_text(&self, id: usize, text: &str) {
        let h = self.control(id);
        if !h.is_null() {
            let t = wide(text);
            // SAFETY: updating our own child control with a NUL-terminated UTF-16 string.
            let _ = unsafe { SetWindowTextW(h.raw(), PCWSTR(t.as_ptr())) };
        }
    }

    fn set_enabled(&self, id: usize, enabled: bool) {
        let h = self.control(id);
        if !h.is_null() {
            // SAFETY: enabling/disabling our own child control.
            let _ = unsafe { EnableWindow(h.raw(), enabled) };
        }
    }

    /// Creates the child controls for the initial layout.
    fn create_controls(&self, hwnd: Hwnd, font: &Font, layout: &FormLayout) {
        let mut created = Vec::new();
        for c in &self.def.controls {
            let rect = layout.rect(c.id).unwrap_or_default();
            if let Some(h) = create_child(hwnd, c, rect, font) {
                created.push((c.id, c.kind, h));
            }
        }
        *self.controls.borrow_mut() = created;
    }

    /// Vertically centres text inside every edit control via `EM_SETRECT`. Call after creating
    /// controls, after `WM_SETFONT`/resize, and after `SetWindowTheme` (which resets the edit
    /// formatting rectangle). Holds no `RefCell` borrows across `SendMessageW`.
    fn center_edit_controls(&self, dpi: u32) {
        let line = self.line_height.get().max(1);
        let h_pad = dialog_layout::scale(dialog_layout::EDIT_HPAD_DIP, dpi);
        let controls = self.controls.borrow().clone();
        for (_, kind, h) in controls {
            if kind != CtlKind::Edit {
                continue;
            }
            let mut client = RECT::default();
            // SAFETY: valid RECT out-pointer for our own child edit control.
            if unsafe { GetClientRect(h.raw(), &mut client) }.is_err() {
                continue;
            }
            let r = dialog_layout::edit_text_rect(
                client.right - client.left,
                client.bottom - client.top,
                line,
                h_pad,
            );
            let fmt = RECT { left: r.x, top: r.y, right: r.x + r.width, bottom: r.y + r.height };
            // SAFETY: EM_SETRECT reads `fmt` synchronously during SendMessageW.
            unsafe {
                let _ = SendMessageW(
                    h.raw(),
                    EM_SETRECT,
                    Some(WPARAM(0)),
                    Some(LPARAM(&fmt as *const RECT as isize)),
                );
            }
        }
    }

    /// Gives initial keyboard focus to the first edit box (selecting its text) or, for
    /// button-only dialogs (Keep/Go Back, Discard), to the default button.
    fn focus_initial(&self) {
        let default_btn = self
            .def
            .controls
            .iter()
            .find(|c| matches!(c.kind, CtlKind::Button { default: true }))
            .map(|c| c.id);
        let Some(id) = dialog_layout::initial_focus_control(&self.def.form, default_btn) else {
            return;
        };
        let target = self.controls.borrow().iter().find(|(i, _, _)| *i == id).map(|&(_, kind, h)| (kind, h));
        if let Some((kind, h)) = target {
            crate::window::set_focus(h);
            if kind == CtlKind::Edit {
                // SAFETY: EM_SETSEL on our own edit control selects all text for quick overtyping.
                unsafe {
                    let _ = SendMessageW(h.raw(), EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
                }
            }
        }
    }

    /// Re-lays the dialog out for `dpi`: new font, new child rects, new outer size. Placed at
    /// `origin` (WM_DPICHANGED suggestion) or re-centred on the current position.
    fn relayout(&self, hwnd: Hwnd, dpi: u32, origin: Option<(i32, i32)>) {
        let ld = layout_dpi(dpi);
        let font = Font::for_dpi(ld);
        let (layout, line) = self.layout(&font, ld);
        self.line_height.set(line);
        let controls = self.controls.borrow().clone();
        for (id, _, h) in controls {
            let r = layout.rect(id).unwrap_or_default();
            // SAFETY: moving and re-fonting our own child controls.
            unsafe {
                let _ =
                    SetWindowPos(h.raw(), None, r.x, r.y, r.width, r.height, SWP_NOZORDER | SWP_NOACTIVATE);
                let _ =
                    SendMessageW(h.raw(), WM_SETFONT, Some(WPARAM(font.obj().0 as usize)), Some(LPARAM(1)));
            }
        }
        self.center_edit_controls(ld);
        let (w, h) = outer_size(&layout, dpi);
        let (x, y) = origin.unwrap_or_else(|| {
            let mut cur = RECT::default();
            // SAFETY: valid out-pointer for our own window.
            let _ = unsafe { GetWindowRect(hwnd.raw(), &mut cur) };
            let cx = (cur.left + cur.right) / 2;
            let cy = (cur.top + cur.bottom) / 2;
            (cx - w / 2, cy - h / 2)
        });
        // Update `dpi` and swap/drop the previous font BEFORE the outer `SetWindowPos`, because
        // moving/resizing the top-level window can synchronously re-enter `WM_DPICHANGED`; doing
        // this afterwards would overwrite the newer DPI and drop the font the inner relayout just
        // installed on the controls. No RefCell borrows are held across SetWindowPos.
        self.dpi.set(dpi);
        let old = self.font.replace(Some(font));
        drop(old);
        // SAFETY: resizing our own top-level window.
        let _ = unsafe { SetWindowPos(hwnd.raw(), None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE) };
        crate::window::invalidate(hwnd);
    }

    /// Applies light or dark colours: immersive dark caption, dark-mode control themes, and the
    /// WM_CTLCOLOR*/WM_ERASEBKGND colours. Light mode uses the standard system colours.
    fn apply_theme(&self, hwnd: Hwnd, dark: bool, initial: bool) {
        let was_dark = self.dark.replace(dark);
        if initial && !dark {
            return; // standard look: nothing to override
        }
        if !initial && was_dark == dark {
            return;
        }
        let flag = BOOL::from(dark);
        let size = std::mem::size_of::<BOOL>() as u32;
        // SAFETY: setting a documented DWM attribute on our own window; attribute 19 is the
        // pre-20H1 id of DWMWA_USE_IMMERSIVE_DARK_MODE. Failure keeps the default caption.
        unsafe {
            let p = &flag as *const BOOL as *const core::ffi::c_void;
            if DwmSetWindowAttribute(hwnd.raw(), DWMWA_USE_IMMERSIVE_DARK_MODE, p, size).is_err() {
                let _ = DwmSetWindowAttribute(hwnd.raw(), DWMWINDOWATTRIBUTE(19), p, size);
            }
        }
        let controls = self.controls.borrow().clone();
        for (_, kind, h) in controls {
            let theme = match (dark, kind) {
                (true, CtlKind::Button { .. }) => Some(wide("DarkMode_Explorer")),
                (true, CtlKind::Edit) => Some(wide("DarkMode_CFD")),
                _ => None,
            };
            let name = theme.as_ref().map_or(PCWSTR::null(), |t| PCWSTR(t.as_ptr()));
            // SAFETY: (re)theming our own control; NULL restores the default theme.
            let _ = unsafe { SetWindowTheme(h.raw(), name, PCWSTR::null()) };
        }
        self.center_edit_controls(layout_dpi(self.dpi.get()));
        // SAFETY: repaint our own window, frame and children with the new colours.
        let _ = unsafe {
            RedrawWindow(
                Some(hwnd.raw()),
                None,
                None,
                RDW_INVALIDATE | RDW_ERASE | RDW_FRAME | RDW_ALLCHILDREN,
            )
        };
    }

    /// Runs the logic's deadline work and arms [`TIMER_POLL`] for the next deadline. Returns the
    /// delay until the next deadline (`None` = none, or the dialog is gone).
    fn poll(&self, hwnd: Hwnd) -> Option<u64> {
        let next = self.logic.clone().poll(self, hwnd);
        if self.logic.done() || !crate::window::is_window(hwnd) {
            return None;
        }
        // Dialogs without a deadline never arm the timer; a finished one is destroyed (and the
        // Keep dialog kills it in `finish`).
        if let Some(ms) = next {
            set_timer(hwnd, TIMER_POLL, u32::try_from(ms.max(1)).unwrap_or(u32::MAX));
        }
        next
    }

    fn ctl_color(&self, hdc: usize, edit: bool) -> isize {
        let hdc = HDC(hdc as *mut _);
        let (bg, brush) = if edit { (DARK_EDIT_BG, self.edit_brush) } else { (DARK_BG, self.bg_brush) };
        // SAFETY: the HDC passed with WM_CTLCOLOR* is valid for the duration of the message.
        unsafe {
            SetTextColor(hdc, DARK_TEXT);
            SetBkColor(hdc, bg);
        }
        brush.0 as isize
    }
}

impl WindowHandler for DialogHost {
    fn on_message(&self, hwnd: Hwnd, msg: u32, wparam: usize, lparam: isize) -> Option<isize> {
        match msg {
            WM_GETDPISCALEDSIZE => {
                // Tell Windows our exact size at the new DPI so the WM_DPICHANGED suggestion
                // already fits the re-laid-out content (no clipping, no DPI ping-pong).
                let dpi = wparam as u32;
                let font = Font::for_dpi(layout_dpi(dpi));
                let (layout, _) = self.layout(&font, layout_dpi(dpi));
                let (w, h) = outer_size(&layout, dpi);
                let size = lparam as *mut SIZE;
                // SAFETY: for WM_GETDPISCALEDSIZE lParam points to a writable SIZE.
                match unsafe { size.as_mut() } {
                    Some(size) => {
                        size.cx = w;
                        size.cy = h;
                        Some(1)
                    }
                    None => Some(0),
                }
            }
            WM_DPICHANGED => {
                let dpi = u32::from(hiword(wparam)).max(1);
                let suggested = lparam as *const RECT;
                // SAFETY: for WM_DPICHANGED lParam points to the suggested window RECT.
                let origin = unsafe { suggested.as_ref() }.map(|r| (r.left, r.top));
                self.relayout(hwnd, dpi, origin);
                Some(0)
            }
            WM_CTLCOLORSTATIC | WM_CTLCOLORBTN if self.dark.get() => Some(self.ctl_color(wparam, false)),
            WM_CTLCOLOREDIT if self.dark.get() => Some(self.ctl_color(wparam, true)),
            WM_ERASEBKGND if self.dark.get() => {
                let mut r = RECT::default();
                // SAFETY: wParam is the HDC to erase; we fill our own client rectangle.
                unsafe {
                    let _ = GetClientRect(hwnd.raw(), &mut r);
                    FillRect(HDC(wparam as *mut _), &r, self.bg_brush);
                }
                Some(1)
            }
            WM_SETTINGCHANGE | WM_THEMECHANGED => {
                self.apply_theme(hwnd, !crate::theme::is_app_light_theme(), false);
                None
            }
            WM_COMMAND => {
                let id = wparam & 0xffff;
                if hiword(wparam) == EN_CHANGE as u16 {
                    self.logic.clone().edit_changed(self, hwnd, id);
                } else {
                    self.logic.clone().command(self, hwnd, id);
                }
                Some(0)
            }
            WM_TIMER if wparam == TIMER_POLL => {
                self.poll(hwnd);
                Some(0)
            }
            WM_ENDSESSION => {
                if wparam != 0 {
                    self.logic.clone().session_ending(self, hwnd);
                }
                Some(0)
            }
            WM_CLOSE => {
                self.logic.clone().close(self, hwnd);
                Some(0)
            }
            _ => None,
        }
    }
}

/// Creates, lays out and shows a dialog on the owner's (or primary) monitor at that monitor's
/// DPI. Returns `None` when the window cannot be created.
fn open_dialog(def: DialogDef, logic: Rc<dyn DialogLogic>) -> Option<(Hwnd, Rc<DialogHost>)> {
    let (work, dpi) = placement_monitor(def.owner);
    let owner = def.owner;
    let class_name = def.class_name;
    let title = def.title.clone();
    let host = Rc::new(DialogHost::new(def, logic, dpi));
    let font = Font::for_dpi(layout_dpi(dpi));
    let (layout, line) = host.layout(&font, layout_dpi(dpi));
    host.line_height.set(line);
    let (w, h) = outer_size(&layout, dpi);
    let pos = dialog_layout::center_in(work, w, h);
    let spec = WindowSpec {
        class_name,
        title: &title,
        style: DIALOG_STYLE.0,
        ex_style: DIALOG_EX_STYLE.0,
        x: pos.x,
        y: pos.y,
        width: w,
        height: h,
        parent: owner,
        message_only: false,
        background: ClassBackground::ButtonFace,
        icon: None,
    };
    let hwnd = {
        let _ctx = ActivationScope::enter();
        let hwnd = create_window(&spec, host.clone()).ok()?;
        host.create_controls(hwnd, &font, &layout);
        hwnd
    };
    *host.font.borrow_mut() = Some(font);
    // A window straddling monitors can get a different DPI than the one we measured for.
    // SAFETY: GetDpiForWindow accepts any window handle.
    let actual = unsafe { GetDpiForWindow(hwnd.raw()) };
    if actual != 0 && actual != dpi {
        host.relayout(hwnd, actual, None);
    }
    host.apply_theme(hwnd, !crate::theme::is_app_light_theme(), true);
    host.center_edit_controls(layout_dpi(host.dpi.get()));
    host.logic.clone().on_open(&host, hwnd);
    show(hwnd, SW_SHOW.0);
    // SAFETY: bring the dialog to the front so it can be clicked/typed into right away.
    let _ = unsafe { SetForegroundWindow(hwnd.raw()) };
    host.focus_initial();
    Some((hwnd, host))
}

/// Modal message loop until `logic.done()` or the window is gone; destroys the window.
///
/// Waits with `MsgWaitForMultipleObjectsEx` until the next message or the logic's next deadline
/// (see [`DialogLogic::poll`]), so a deadline is met on time even when the queue is busy (a
/// `WM_TIMER` is only generated once no other message is pending).
fn run_modal(hwnd: Hwnd, host: &DialogHost) {
    let logic = host.logic.clone();
    let mut msg = MSG::default();
    let mut next_deadline = host.poll(hwnd);
    'modal: while !logic.done() && crate::window::is_window(hwnd) {
        let timeout = next_deadline.map_or(INFINITE, |ms| u32::try_from(ms).unwrap_or(INFINITE - 1));
        // SAFETY: no handles; wakes on any queued or new input, or after `timeout` ms.
        let woke = unsafe { MsgWaitForMultipleObjectsEx(None, timeout, QS_ALLINPUT, MWMO_INPUTAVAILABLE) };
        if woke == WAIT_FAILED {
            log::warn!("dialog: MsgWaitForMultipleObjectsEx failed; closing the dialog");
            break;
        }
        let mut polled = false;
        // SAFETY: drains this thread's queue (PM_REMOVE also delivers inbound sent messages).
        while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
            if msg.message == WM_QUIT {
                // Re-post WM_QUIT so the outer app loop observes it.
                // SAFETY: re-posting WM_QUIT with the original exit code.
                unsafe { PostQuitMessage(msg.wParam.0 as i32) };
                break 'modal;
            }
            // SAFETY: standard dialog keyboard handling (Tab / Enter / Esc).
            if !unsafe { IsDialogMessageW(hwnd.raw(), &msg) }.as_bool() {
                // SAFETY: standard translate/dispatch.
                unsafe {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            if logic.done() || !crate::window::is_window(hwnd) {
                break 'modal;
            }
            // Poll deadlines inside the drain loop too so a continuous message stream cannot
            // starve the Keep/Go Back revert deadline.
            next_deadline = host.poll(hwnd);
            polled = true;
            if logic.done() || !crate::window::is_window(hwnd) {
                break 'modal;
            }
        }
        if !polled {
            next_deadline = host.poll(hwnd);
        }
    }
    destroy(hwnd);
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

const ID_OK: usize = 1; // IDOK: Return
const ID_CANCEL: usize = 2; // IDCANCEL: Esc
const ID_DISCARD: usize = 3;
const ID_MESSAGE: usize = 100;
const ID_LABEL_BASE: usize = 200;
const ID_STATUS: usize = 250;
const ID_EDIT_BASE: usize = 300;

/// Outcome of the 15-second Keep/Revert confirmation dialog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeepRevertChoice {
    Keep,
    Revert,
    /// The Windows session ended while the dialog was open; the `on_session_end` undo already
    /// ran (synchronously, inside `WM_ENDSESSION`), so there is nothing left to do.
    SessionEnded,
}

const ID_KEEP: usize = ID_OK; // Return activates Keep Arrangement
const ID_REVERT: usize = ID_CANCEL; // Esc activates Go Back

struct KeepRevertLogic {
    heading: String,
    countdown: KeepCountdown,
    /// Seconds currently shown (the text is only rewritten when it changes).
    shown_secs: Cell<u64>,
    /// Undoes the change synchronously when the session ends with the dialog open.
    on_session_end: RefCell<Option<Box<dyn FnOnce()>>>,
    choice: Cell<Option<KeepRevertChoice>>,
}

impl KeepRevertLogic {
    fn finish(&self, hwnd: Hwnd, choice: KeepRevertChoice) {
        if self.choice.get().is_some() {
            return;
        }
        self.choice.set(Some(choice));
        kill_timer(hwnd, TIMER_POLL);
        destroy(hwnd);
    }
}

impl DialogLogic for KeepRevertLogic {
    fn command(&self, _host: &DialogHost, hwnd: Hwnd, id: usize) {
        match id {
            ID_KEEP => self.finish(hwnd, KeepRevertChoice::Keep),
            ID_REVERT => self.finish(hwnd, KeepRevertChoice::Revert),
            _ => {}
        }
    }

    fn poll(&self, host: &DialogHost, hwnd: Hwnd) -> Option<u64> {
        if self.choice.get().is_some() {
            return None;
        }
        let now = now_ms();
        match self.countdown.tick(now) {
            CountdownState::Remaining(secs) => {
                if self.shown_secs.replace(secs) != secs {
                    host.set_text(ID_MESSAGE, &format!("{}\n{}", self.heading, keep_dialog_countdown(secs)));
                }
                Some(self.countdown.next_change_in_ms(now))
            }
            CountdownState::Revert => {
                self.finish(hwnd, KeepRevertChoice::Revert);
                None
            }
        }
    }

    fn session_ending(&self, _host: &DialogHost, hwnd: Hwnd) {
        if self.choice.get().is_some() {
            return;
        }
        log::info!("session ending with the Keep dialog open: going back");
        // Drop the RefMut borrow before invoking `undo` (SetDisplayConfig can pump messages).
        let undo = self.on_session_end.borrow_mut().take();
        if let Some(undo) = undo {
            undo();
        }
        self.finish(hwnd, KeepRevertChoice::SessionEnded);
    }

    fn close(&self, _host: &DialogHost, hwnd: Hwnd) {
        self.finish(hwnd, KeepRevertChoice::Revert);
    }

    fn done(&self) -> bool {
        self.choice.get().is_some()
    }
}

/// Shows a topmost 15-second Keep / Go Back dialog on the primary display (Mac wording and button
/// order: "Go Back" on the left / Esc, "Keep Arrangement" on the right / Return). Automatically
/// returns [`KeepRevertChoice::Revert`] when the countdown reaches 0 or if the window is closed.
/// If the session ends (sign-out, restart, shutdown) while it is open, `on_session_end` runs
/// synchronously inside `WM_ENDSESSION`, before Windows may terminate the process, and the result
/// is [`KeepRevertChoice::SessionEnded`].
pub fn show_keep_revert_dialog(
    preset_title: &str,
    on_session_end: impl FnOnce() + 'static,
) -> KeepRevertChoice {
    let _modal = crate::diagnostics::ModalScope::enter();
    let heading = keep_dialog_title(preset_title);
    let initial = format!("{heading}\n{}", keep_dialog_countdown(KeepCountdown::SECONDS));
    let logic = Rc::new(KeepRevertLogic {
        heading: heading.clone(),
        countdown: KeepCountdown::start(now_ms()),
        shown_secs: Cell::new(KeepCountdown::SECONDS),
        on_session_end: RefCell::new(Some(Box::new(on_session_end))),
        choice: Cell::new(None),
    });
    let def = DialogDef {
        class_name: "NewborgWinUtils.KeepRevert",
        title: heading,
        owner: Hwnd::NULL,
        form: FormSpec {
            min_content_width_dip: 368,
            message: Some(ID_MESSAGE),
            fields: vec![],
            status: None,
            buttons: vec![ID_REVERT, ID_KEEP],
            align: ButtonAlign::FirstLeft,
        },
        controls: vec![
            // Sized for the widest countdown text (the initial one has the most digits).
            CtlDef::new(ID_MESSAGE, CtlKind::Message, &initial),
            CtlDef::new(ID_REVERT, CtlKind::Button { default: false }, KEEP_DIALOG_GO_BACK),
            CtlDef::new(ID_KEEP, CtlKind::Button { default: true }, KEEP_DIALOG_KEEP),
        ],
    };
    let Some((hwnd, host)) = open_dialog(def, logic.clone()) else {
        return KeepRevertChoice::Revert;
    };
    run_modal(hwnd, &host);
    logic.choice.get().unwrap_or(KeepRevertChoice::Revert)
}

struct RectEditLogic {
    result: Cell<Option<Option<PixelRect>>>,
}

impl DialogLogic for RectEditLogic {
    fn command(&self, host: &DialogHost, hwnd: Hwnd, id: usize) {
        match id {
            ID_OK => {
                let v = |i: usize| read_control_i32(host.control(ID_EDIT_BASE + i));
                if let (Some(x), Some(y), Some(w), Some(h)) = (v(0), v(1), v(2), v(3)) {
                    self.result.set(Some(Some(PixelRect::new(x, y, w, h))));
                    destroy(hwnd);
                }
            }
            ID_CANCEL => self.close(host, hwnd),
            _ => {}
        }
    }

    fn close(&self, _host: &DialogHost, hwnd: Hwnd) {
        self.result.set(Some(None));
        destroy(hwnd);
    }

    fn done(&self) -> bool {
        self.result.get().is_some()
    }
}

/// Label/edit rows plus Apply/Cancel, shared by the zone rectangle and custom size dialogs.
fn field_controls(fields: &[(&str, i32)]) -> (Vec<(usize, usize)>, Vec<CtlDef>) {
    let mut rows = Vec::new();
    let mut controls = Vec::new();
    for (i, (label, value)) in fields.iter().enumerate() {
        rows.push((ID_LABEL_BASE + i, ID_EDIT_BASE + i));
        controls.push(CtlDef::new(ID_LABEL_BASE + i, CtlKind::Label, label));
        controls.push(CtlDef::new(ID_EDIT_BASE + i, CtlKind::Edit, &value.to_string()));
    }
    (rows, controls)
}

fn apply_cancel_buttons() -> [CtlDef; 2] {
    [
        CtlDef::new(ID_OK, CtlKind::Button { default: true }, "Apply"),
        CtlDef::new(ID_CANCEL, CtlKind::Button { default: false }, "Cancel"),
    ]
}

/// Modal numeric entry dialog for editing `(x, y, width, height)` in pixels of a selected zone.
pub fn edit_zone_rect_dialog(owner: Hwnd, current: PixelRect) -> Option<PixelRect> {
    let _modal = crate::diagnostics::ModalScope::enter();
    let logic = Rc::new(RectEditLogic { result: Cell::new(None) });
    let (rows, mut controls) = field_controls(&[
        ("X:", current.x),
        ("Y:", current.y),
        ("Width:", current.width),
        ("Height:", current.height),
    ]);
    controls.extend(apply_cancel_buttons());
    let def = DialogDef {
        class_name: "NewborgWinUtils.RectEdit",
        title: "Zone position & size (px)".into(),
        owner,
        form: FormSpec {
            min_content_width_dip: 268,
            message: None,
            fields: rows,
            status: None,
            buttons: vec![ID_OK, ID_CANCEL],
            align: ButtonAlign::Right,
        },
        controls,
    };
    let (hwnd, host) = open_dialog(def, logic.clone())?;
    run_modal(hwnd, &host);
    logic.result.get().flatten()
}

struct DiscardLogic {
    result: Cell<Option<bool>>,
}

impl DialogLogic for DiscardLogic {
    fn command(&self, _host: &DialogHost, hwnd: Hwnd, id: usize) {
        let discard = match id {
            // Default button (Return) and Esc/Cancel = Keep Editing (do not discard).
            ID_OK | ID_CANCEL => false,
            ID_DISCARD => true,
            _ => return,
        };
        self.result.set(Some(discard));
        destroy(hwnd);
    }

    fn close(&self, _host: &DialogHost, hwnd: Hwnd) {
        self.result.set(Some(false));
        destroy(hwnd);
    }

    fn done(&self) -> bool {
        self.result.get().is_some()
    }
}

/// Topmost modal confirmation with custom button labels (used on Esc in the full-screen layout
/// editor: "Discard" / "Keep Editing"). Returns `true` only when the user clicks `discard_label`.
pub fn confirm_discard(owner: Hwnd, title: &str, text: &str, discard_label: &str, keep_label: &str) -> bool {
    let _modal = crate::diagnostics::ModalScope::enter();
    let logic = Rc::new(DiscardLogic { result: Cell::new(None) });
    let def = DialogDef {
        class_name: "NewborgWinUtils.DiscardConfirm",
        title: title.to_string(),
        owner,
        form: FormSpec {
            min_content_width_dip: 348,
            message: Some(ID_MESSAGE),
            fields: vec![],
            status: None,
            buttons: vec![ID_DISCARD, ID_OK],
            align: ButtonAlign::Right,
        },
        controls: vec![
            CtlDef::new(ID_MESSAGE, CtlKind::Message, text),
            CtlDef::new(ID_DISCARD, CtlKind::Button { default: false }, discard_label),
            CtlDef::new(ID_OK, CtlKind::Button { default: true }, keep_label),
        ],
    };
    let Some((hwnd, host)) = open_dialog(def, logic.clone()) else {
        return confirm_yes_no(owner, title, text);
    };
    run_modal(hwnd, &host);
    logic.result.get().unwrap_or(false)
}

struct CustomSizeLogic {
    result: Cell<Option<Option<(i32, i32)>>>,
}

impl CustomSizeLogic {
    fn sync_validity(&self, host: &DialogHost) {
        let w_txt = read_control_text(host.control(ID_EDIT_BASE));
        let h_txt = read_control_text(host.control(ID_EDIT_BASE + 1));
        let hint = custom_size_hint(&w_txt, &h_txt);
        host.set_enabled(ID_OK, hint.is_none());
        host.set_text(ID_STATUS, hint.unwrap_or(""));
    }
}

impl DialogLogic for CustomSizeLogic {
    fn on_open(&self, host: &DialogHost, _hwnd: Hwnd) {
        self.sync_validity(host);
    }

    fn edit_changed(&self, host: &DialogHost, _hwnd: Hwnd, id: usize) {
        if id == ID_EDIT_BASE || id == ID_EDIT_BASE + 1 {
            self.sync_validity(host);
        }
    }

    fn command(&self, host: &DialogHost, hwnd: Hwnd, id: usize) {
        match id {
            ID_OK => {
                let w_txt = read_control_text(host.control(ID_EDIT_BASE));
                let h_txt = read_control_text(host.control(ID_EDIT_BASE + 1));
                if let Some(size) = parse_custom_size(&w_txt, &h_txt) {
                    self.result.set(Some(Some(size)));
                    destroy(hwnd);
                } else {
                    self.sync_validity(host);
                }
            }
            ID_CANCEL => self.close(host, hwnd),
            _ => {}
        }
    }

    fn close(&self, _host: &DialogHost, hwnd: Hwnd) {
        self.result.set(Some(None));
        destroy(hwnd);
    }

    fn done(&self) -> bool {
        self.result.get().is_some()
    }
}

/// Modal numeric entry dialog for resizing a window to a custom width × height in pixels
/// (minimum 50 px each side). Returns `None` on Cancel.
pub fn custom_size_dialog(owner: Hwnd, initial: (i32, i32)) -> Option<(i32, i32)> {
    let _modal = crate::diagnostics::ModalScope::enter();
    let logic = Rc::new(CustomSizeLogic { result: Cell::new(None) });
    let (rows, mut controls) = field_controls(&[("Width (px):", initial.0), ("Height (px):", initial.1)]);
    // Space for the validation message is reserved up front, sized for its wrapped text.
    controls.push(CtlDef::new(ID_STATUS, CtlKind::Status, "").measured_by(CUSTOM_SIZE_INVALID));
    controls.extend(apply_cancel_buttons());
    let def = DialogDef {
        class_name: "NewborgWinUtils.CustomSize",
        title: "Custom size (pixels)".into(),
        owner,
        form: FormSpec {
            min_content_width_dip: 288,
            message: None,
            fields: rows,
            status: Some(ID_STATUS),
            buttons: vec![ID_OK, ID_CANCEL],
            align: ButtonAlign::Right,
        },
        controls,
    };
    let (hwnd, host) = open_dialog(def, logic.clone())?;
    run_modal(hwnd, &host);
    logic.result.get().flatten()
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
