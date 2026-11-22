//! Screenshot module: window capture, full virtual-screen region capture overlay with aspect
//! ratio lock and live pixel size readout, resize presets, clipboard output, and optional file save.

use crate::state::AppState;
use newborg_core::display::monitor_for_rect;
use newborg_core::geometry::{scale_px, PixelPoint, PixelRect};
use newborg_core::raster::{Canvas, Color};
use newborg_core::screenshot::{
    calculate_adjusted_frame, region_rect, screenshot_file_name, AspectRatio, RectF, WindowSizePreset,
};
use newborg_platform::capture::CapturedImage;
use newborg_platform::gdi::{draw_text_on_canvas, TextAlign};
use newborg_platform::layered::{create_interactive_layered, LayeredSurface};
use newborg_platform::util::lparam_point;
use newborg_platform::window::wm::{
    SW_SHOW, WM_CLOSE, WM_DESTROY, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_RBUTTONDOWN,
    WM_SETCURSOR,
};
use newborg_platform::window::{
    destroy, release_capture, set_capture, set_cursor, set_focus, show, vk, CursorKind, WindowHandler,
};
use newborg_platform::{capture, clipboard, monitors, paths, png, winpos, Hwnd};
use std::cell::RefCell;
use std::rc::Rc;

pub const TIMER_TOAST_HIDE: usize = 20;

fn deliver_capture(st: &mut AppState, img: CapturedImage) {
    let png_bytes = match png::encode_bgra(img.width, img.height, &img.bgra) {
        Ok(b) => b,
        Err(e) => {
            log::error!("PNG encode failed: {e}");
            return;
        }
    };
    if let Err(e) = clipboard::set_image(st.controller, img.width, img.height, &img.bgra, &png_bytes) {
        log::error!("clipboard copy failed: {e}");
    }
    let mut message = format!("Copied {} × {} px", img.width, img.height);
    if st.settings.value.screenshot.save_to_pictures {
        let dir = paths::screenshots_dir();
        let (y, mo, d, h, mi, s) = paths::local_time_ymd_hms();
        let path = dir.join(screenshot_file_name(y, mo, d, h, mi, s));
        if std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&path, &png_bytes)).is_ok() {
            message = format!("Saved & copied {} × {} px", img.width, img.height);
        } else {
            log::error!("failed to save screenshot to {}", path.display());
        }
    }
    if st.settings.value.screenshot.show_confirmation {
        if let Some(primary) = st.monitors.first().cloned() {
            st.toast.show(&message, &primary, st.accent, st.controller, TIMER_TOAST_HIDE);
        }
    }
}

/// Captures a specific window (tight visible frame, WGC + GDI/PrintWindow fallback).
pub fn capture_window(st: &mut AppState, target: Hwnd) {
    if !st.settings.value.screenshot.enabled {
        return;
    }
    let skip = st.own_overlay_hwnds();
    match capture::capture_window(target, &skip) {
        Ok(img) => deliver_capture(st, img),
        Err(e) => log::warn!("window capture failed for {:?}: {e}", target),
    }
}

/// Captures the current foreground window.
pub fn capture_foreground_window(st: &mut AppState) {
    let fg = winpos::foreground_window();
    if fg.is_null() {
        log::info!("no foreground window to capture");
        return;
    }
    capture_window(st, fg);
}

/// Resizes `target`'s visible frame to a named preset (clamped inside its monitor's work area),
/// and optionally captures it if `settings.screenshot.capture_after_resize` is enabled.
pub fn resize_window_to_preset(st: &mut AppState, target: Hwnd, preset_id: &str) {
    let Some(preset) = WindowSizePreset::by_id(preset_id) else { return };
    let Some(cur) = winpos::visible_frame(target) else { return };
    let Some(mon) = monitor_for_rect(&st.monitors, &cur).cloned() else { return };
    let adj = calculate_adjusted_frame(
        &RectF::from_px(&cur),
        f64::from(preset.width),
        f64::from(preset.height),
        None,
        &RectF::from_px(&mon.work),
    )
    .to_px();
    if let Err(e) = winpos::place_visible(target, &adj) {
        log::warn!("resize_window_to_preset failed: {e}");
        return;
    }
    if st.settings.value.screenshot.capture_after_resize {
        std::thread::sleep(std::time::Duration::from_millis(80));
        capture_window(st, target);
    }
}

const ASPECT_CYCLE: [Option<&str>; 6] =
    [None, Some("16:9"), Some("4:3"), Some("1:1"), Some("16:10"), Some("9:16")];

struct RegionState {
    virtual_rect: PixelRect,
    scale_percent: u32,
    accent: Color,
    surface: LayeredSurface,
    canvas: Canvas,
    anchor: Option<PixelPoint>,
    current: Option<PixelPoint>,
    aspect_index: usize,
    pending_capture: Option<PixelRect>,
}

impl RegionState {
    fn aspect(&self) -> Option<AspectRatio> {
        ASPECT_CYCLE.get(self.aspect_index).copied().flatten().and_then(AspectRatio::by_id)
    }

    fn selected_local(&self) -> Option<PixelRect> {
        let (a, c) = (self.anchor?, self.current?);
        let bounds = PixelRect::new(0, 0, self.virtual_rect.width, self.virtual_rect.height);
        let r = region_rect(a, c, self.aspect().as_ref(), &bounds);
        (r.width >= 2 && r.height >= 2).then_some(r)
    }

    fn present(&mut self, hwnd: Hwnd) {
        let (w, h) = (self.virtual_rect.width, self.virtual_rect.height);
        self.canvas.resize(w, h);
        // Dim the entire virtual screen
        self.canvas.clear(Color::rgba(0, 0, 0, 120));

        if let Some(sel) = self.selected_local() {
            // Punch clear cutout (alpha = 1 so hit-testing still reaches our layered window)
            self.canvas.fill_rect_replace(&sel, Color::rgba(0, 0, 0, 1));
            self.canvas.stroke_rounded_rect(&sel, 2.0, 2.0, self.accent);

            let aspect_lbl = self.aspect().map(|a| format!("  ·  {}", a.display_label())).unwrap_or_default();
            let text = format!("{} × {} px{aspect_lbl}", sel.width, sel.height);
            let pw = scale_px(190, self.scale_percent);
            let ph = scale_px(30, self.scale_percent);
            let py = if sel.y > ph + 12 { sel.y - ph - 8 } else { sel.y + 8 };
            let px = sel.x.clamp(8, (w - pw - 8).max(8));
            let pill = PixelRect::new(px, py, pw, ph);
            self.canvas.fill_rounded_rect(&pill, 8.0, Color::rgba(18, 20, 26, 225));
            draw_text_on_canvas(
                &mut self.canvas,
                &text,
                &pill,
                scale_px(13, self.scale_percent),
                true,
                TextAlign::Center,
                Color::WHITE,
            );
        } else {
            let aspect_lbl = self.aspect().map(|a| a.display_label()).unwrap_or_else(|| "Free".into());
            let hint = format!(
                "Drag to capture region · Aspect: {aspect_lbl} (press A or right-click) · Esc cancels"
            );
            let pw = scale_px(560, self.scale_percent).min(w - 24);
            let ph = scale_px(38, self.scale_percent);
            let pill = PixelRect::new((w - pw) / 2, scale_px(36, self.scale_percent), pw, ph);
            self.canvas.fill_rounded_rect(&pill, 10.0, Color::rgba(20, 22, 28, 230));
            draw_text_on_canvas(
                &mut self.canvas,
                &hint,
                &pill,
                scale_px(14, self.scale_percent),
                false,
                TextAlign::Center,
                Color::WHITE,
            );
        }

        let origin = PixelPoint::new(self.virtual_rect.x, self.virtual_rect.y);
        let _ = self.surface.present(hwnd, origin, &self.canvas);
    }
}

struct RegionHandler {
    inner: RefCell<RegionState>,
    app: Rc<RefCell<AppState>>,
}

impl WindowHandler for RegionHandler {
    fn on_message(&self, hwnd: Hwnd, msg: u32, wparam: usize, lparam: isize) -> Option<isize> {
        match msg {
            WM_SETCURSOR => {
                set_cursor(CursorKind::Cross);
                Some(1)
            }
            WM_LBUTTONDOWN => {
                let p = lparam_point(lparam);
                let mut g = self.inner.borrow_mut();
                g.anchor = Some(p);
                g.current = Some(p);
                g.present(hwnd);
                drop(g);
                set_capture(hwnd);
                Some(0)
            }
            WM_MOUSEMOVE => {
                let mut g = self.inner.borrow_mut();
                if g.anchor.is_some() {
                    g.current = Some(lparam_point(lparam));
                    g.present(hwnd);
                }
                Some(0)
            }
            WM_LBUTTONUP => {
                release_capture();
                let rect = {
                    let mut g = self.inner.borrow_mut();
                    g.current = Some(lparam_point(lparam));
                    let local = g.selected_local();
                    let global = local.map(|r| r.translated(g.virtual_rect.x, g.virtual_rect.y));
                    g.pending_capture = global;
                    global
                };
                destroy(hwnd);
                if let Some(r) = rect {
                    // Brief pause so DWM removes our dim overlay before BitBlt/WGC grabs the region.
                    std::thread::sleep(std::time::Duration::from_millis(45));
                    match capture::capture_region(&r) {
                        Ok(img) => deliver_capture(&mut self.app.borrow_mut(), img),
                        Err(e) => log::warn!("region capture failed: {e}"),
                    }
                }
                Some(0)
            }
            WM_RBUTTONDOWN => {
                let mut g = self.inner.borrow_mut();
                g.aspect_index = (g.aspect_index + 1) % ASPECT_CYCLE.len();
                g.present(hwnd);
                Some(0)
            }
            WM_KEYDOWN => {
                if wparam == vk::ESCAPE {
                    release_capture();
                    destroy(hwnd);
                    return Some(0);
                }
                if wparam == vk::KEY_A {
                    let mut g = self.inner.borrow_mut();
                    g.aspect_index = (g.aspect_index + 1) % ASPECT_CYCLE.len();
                    g.present(hwnd);
                    return Some(0);
                }
                Some(0)
            }
            WM_CLOSE => {
                destroy(hwnd);
                Some(0)
            }
            WM_DESTROY => {
                self.app.borrow_mut().region_open = false;
                Some(0)
            }
            _ => None,
        }
    }
}

/// Opens the full virtual-screen dim overlay for interactive region capture.
pub fn open_region_capture(app: &Rc<RefCell<AppState>>) {
    let (vrect, scale, accent, aspect_idx) = {
        let mut st = app.borrow_mut();
        if !st.settings.value.screenshot.enabled || st.region_open {
            return;
        }
        st.region_open = true;
        st.refresh_monitors();
        let vrect = monitors::virtual_screen(&st.monitors);
        let scale = st.monitors.first().map(|m| m.scale_percent).unwrap_or(100);
        let saved_aspect = st.settings.value.screenshot.region_aspect.as_deref();
        let idx = ASPECT_CYCLE.iter().position(|&a| a == saved_aspect).unwrap_or(0);
        (vrect, scale, st.accent, idx)
    };
    if !vrect.is_positive() {
        app.borrow_mut().region_open = false;
        return;
    }

    let handler = Rc::new(RegionHandler {
        inner: RefCell::new(RegionState {
            virtual_rect: vrect,
            scale_percent: scale,
            accent,
            surface: LayeredSurface::new(),
            canvas: Canvas::new(vrect.width, vrect.height),
            anchor: None,
            current: None,
            aspect_index: aspect_idx,
            pending_capture: None,
        }),
        app: Rc::clone(app),
    });

    match create_interactive_layered(
        "NewborgWinUtils.RegionCapture",
        "Newborg Region Capture",
        vrect.x,
        vrect.y,
        vrect.width,
        vrect.height,
        handler.clone(),
    ) {
        Ok(hwnd) => {
            handler.inner.borrow_mut().present(hwnd);
            show(hwnd, SW_SHOW.0);
            let _ = winpos::activate(hwnd);
            set_focus(hwnd);
        }
        Err(e) => {
            log::error!("failed to open region capture overlay: {e}");
            app.borrow_mut().region_open = false;
        }
    }
}
