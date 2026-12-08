//! Click-through per-monitor snap overlays (`UpdateLayeredWindow` + `newborg_core::raster::Canvas`)
//! and a lightweight non-activating confirmation toast flyout.

use newborg_core::display::MonitorInfo;
use newborg_core::geometry::{scale_px, PixelPoint, PixelRect};
use newborg_core::layout::Zone;
use newborg_core::raster::{Canvas, Color};
use newborg_core::selection::ZoneSelection;
use newborg_platform::gdi::{draw_text_on_canvas, TextAlign};
use newborg_platform::layered::{create_clickthrough_overlay, LayeredSurface};
use newborg_platform::window::wm::{SW_HIDE, SW_SHOWNOACTIVATE};
use newborg_platform::{window, Hwnd};

struct MonitorOverlay {
    device: String,
    hwnd: Hwnd,
    surface: LayeredSurface,
    canvas: Canvas,
    visible: bool,
}

#[derive(Default)]
pub struct SnapOverlays {
    items: Vec<MonitorOverlay>,
    last_signature: Option<(String, Vec<String>, bool)>,
}

impl SnapOverlays {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn hwnds(&self) -> Vec<Hwnd> {
        self.items.iter().map(|m| m.hwnd).collect()
    }

    fn get_or_create(&mut self, monitor: &MonitorInfo) -> Option<&mut MonitorOverlay> {
        if let Some(pos) =
            self.items.iter().position(|o| o.device == monitor.device && window::is_window(o.hwnd))
        {
            return self.items.get_mut(pos);
        }
        self.items.retain(|o| o.device != monitor.device);
        let hwnd = match create_clickthrough_overlay(
            "NewborgWinUtils.SnapOverlay",
            monitor.bounds.x,
            monitor.bounds.y,
            monitor.bounds.width,
            monitor.bounds.height,
        ) {
            Ok(h) => h,
            Err(e) => {
                log::error!("failed to create snap overlay for {}: {e}", monitor.device);
                return None;
            }
        };
        self.items.push(MonitorOverlay {
            device: monitor.device.clone(),
            hwnd,
            surface: LayeredSurface::new(),
            canvas: Canvas::new(monitor.bounds.width, monitor.bounds.height),
            visible: false,
        });
        self.items.last_mut()
    }

    /// Shows the overlay on `monitor` (hiding overlays on all other monitors) and highlights
    /// `selection` if any. Skips repainting when nothing changed.
    pub fn show_for(
        &mut self,
        monitor: &MonitorInfo,
        zones: &[Zone],
        selection: Option<&ZoneSelection>,
        accent: Color,
        show_numbers: bool,
    ) {
        let sel_ids: Vec<String> = selection.map(|s| s.zone_ids.clone()).unwrap_or_default();
        let sig = (monitor.device.clone(), sel_ids.clone(), show_numbers);
        if self.last_signature.as_ref() == Some(&sig) {
            return;
        }
        self.last_signature = Some(sig);

        for o in &mut self.items {
            if o.device != monitor.device && o.visible {
                window::show(o.hwnd, SW_HIDE.0);
                o.visible = false;
            }
        }

        let Some(ov) = self.get_or_create(monitor) else { return };
        ov.canvas.resize(monitor.bounds.width, monitor.bounds.height);

        let gap = scale_px(6, monitor.scale_percent).max(3);
        let radius = scale_px(10, monitor.scale_percent).max(4) as f32;
        let stroke = scale_px(2, monitor.scale_percent).max(1) as f32;
        let active_stroke = scale_px(3, monitor.scale_percent).max(2) as f32;

        let zone_fill = Color::rgba(28, 32, 40, 128);
        let zone_border = Color::rgba(255, 255, 255, 110);
        let sel_fill = accent.with_alpha(115);
        let sel_border = Color::rgba(255, 255, 255, 220);

        for (i, z) in zones.iter().enumerate() {
            let inset = z.rect.expanded(-gap);
            if !inset.is_positive() {
                continue;
            }
            let is_part = sel_ids.contains(&z.id);
            ov.canvas.fill_rounded_rect(&inset, radius, if is_part { sel_fill } else { zone_fill });
            ov.canvas.stroke_rounded_rect(
                &inset,
                radius,
                stroke,
                if is_part { accent.with_alpha(230) } else { zone_border },
            );
            if show_numbers && !is_part {
                let num = format!("{}", i + 1);
                let pill_r = PixelRect::new(inset.center().x - 24, inset.center().y - 18, 48, 36);
                ov.canvas.fill_rounded_rect(&pill_r, 14.0, Color::rgba(20, 22, 28, 175));
                draw_text_on_canvas(
                    &mut ov.canvas,
                    &num,
                    &pill_r,
                    scale_px(18, monitor.scale_percent),
                    true,
                    TextAlign::Center,
                    Color::WHITE,
                );
            }
        }

        if let Some(sel) = selection {
            let inset = sel.rect.expanded(-gap);
            if inset.is_positive() {
                ov.canvas.fill_rounded_rect(&inset, radius, accent.with_alpha(95));
                ov.canvas.stroke_rounded_rect(&inset, radius, active_stroke, sel_border);
                if show_numbers {
                    let label = if sel.zone_ids.len() > 1 {
                        format!("{} zones · {} × {} px", sel.zone_ids.len(), sel.rect.width, sel.rect.height)
                    } else {
                        format!("{} × {} px", sel.rect.width, sel.rect.height)
                    };
                    let pw = scale_px(210, monitor.scale_percent);
                    let ph = scale_px(36, monitor.scale_percent);
                    let pill = PixelRect::new(inset.center().x - pw / 2, inset.center().y - ph / 2, pw, ph);
                    ov.canvas.fill_rounded_rect(&pill, (ph / 2) as f32, Color::rgba(16, 18, 24, 215));
                    draw_text_on_canvas(
                        &mut ov.canvas,
                        &label,
                        &pill,
                        scale_px(16, monitor.scale_percent),
                        true,
                        TextAlign::Center,
                        Color::WHITE,
                    );
                }
            }
        }

        let origin = PixelPoint::new(monitor.bounds.x, monitor.bounds.y);
        if let Err(e) = ov.surface.present(ov.hwnd, origin, &ov.canvas) {
            log::warn!("snap overlay present failed: {e}");
            return;
        }
        LayeredSurface::show_topmost_noactivate(ov.hwnd);
        ov.visible = true;
    }

    pub fn hide_all(&mut self) {
        self.last_signature = None;
        for o in &mut self.items {
            if o.visible {
                window::show(o.hwnd, SW_HIDE.0);
                o.visible = false;
            }
        }
    }

    pub fn destroy_all(&mut self) {
        for o in self.items.drain(..) {
            window::destroy(o.hwnd);
        }
        self.last_signature = None;
    }
}

/// Tiny non-activating confirmation toast shown briefly after screenshots or actions.
#[derive(Default)]
pub struct ToastFlyout {
    hwnd: Option<Hwnd>,
    surface: LayeredSurface,
    canvas: Canvas,
}

impl ToastFlyout {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn hwnd(&self) -> Option<Hwnd> {
        self.hwnd.filter(|&h| window::is_window(h))
    }

    fn toast_size(text: &str, monitor: &MonitorInfo) -> (i32, i32) {
        let chars = text.chars().count() as i32;
        let est_epx = (chars * 8 + 44).clamp(240, 560);
        let max_w = (monitor.work.width - 32).max(240);
        let w = scale_px(est_epx, monitor.scale_percent).min(max_w);
        let h = scale_px(44, monitor.scale_percent);
        (w, h)
    }

    pub fn show(&mut self, text: &str, monitor: &MonitorInfo, accent: Color, owner: Hwnd, timer_id: usize) {
        let (w, h) = Self::toast_size(text, monitor);
        let margin = scale_px(20, monitor.scale_percent);
        let x = monitor.work.max_x() - w - margin;
        let y = monitor.work.max_y() - h - margin;
        self.show_at(text, x, y, w, h, monitor, accent, owner, timer_id);
    }

    /// Shows the toast near `anchor` (e.g. pointer position after a clamped/failed Snap drag),
    /// clamped inside `monitor.work`.
    pub fn show_near_point(
        &mut self,
        text: &str,
        anchor: PixelPoint,
        monitor: &MonitorInfo,
        accent: Color,
        owner: Hwnd,
        timer_id: usize,
    ) {
        let (w, h) = Self::toast_size(text, monitor);
        let pad = scale_px(12, monitor.scale_percent);
        let gap = scale_px(20, monitor.scale_percent);
        let min_x = monitor.work.min_x() + pad;
        let max_x = (monitor.work.max_x() - w - pad).max(min_x);
        let x = (anchor.x - w / 2).clamp(min_x, max_x);
        let min_y = monitor.work.min_y() + pad;
        let max_y = (monitor.work.max_y() - h - pad).max(min_y);
        let preferred_y = anchor.y - h - gap;
        let y = if preferred_y >= min_y { preferred_y } else { (anchor.y + gap).clamp(min_y, max_y) };
        self.show_at(text, x, y, w, h, monitor, accent, owner, timer_id);
    }

    #[allow(clippy::too_many_arguments)]
    fn show_at(
        &mut self,
        text: &str,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        monitor: &MonitorInfo,
        accent: Color,
        owner: Hwnd,
        timer_id: usize,
    ) {
        let hwnd = match self.hwnd() {
            Some(h) => h,
            None => match create_clickthrough_overlay("NewborgWinUtils.Toast", x, y, w, h) {
                Ok(h) => {
                    self.hwnd = Some(h);
                    h
                }
                Err(e) => {
                    log::warn!("toast creation failed: {e}");
                    return;
                }
            },
        };

        self.canvas.resize(w, h);
        let bg = PixelRect::new(0, 0, w, h);
        self.canvas.fill_rounded_rect(&bg, 10.0, Color::rgba(28, 28, 32, 235));
        self.canvas.stroke_rounded_rect(&bg, 10.0, 1.5, accent.with_alpha(200));
        let text_r = PixelRect::new(14, 0, w - 28, h);
        draw_text_on_canvas(
            &mut self.canvas,
            text,
            &text_r,
            scale_px(14, monitor.scale_percent),
            false,
            TextAlign::Center,
            Color::WHITE,
        );

        if self.surface.present(hwnd, PixelPoint::new(x, y), &self.canvas).is_ok() {
            window::show(hwnd, SW_SHOWNOACTIVATE.0);
            LayeredSurface::show_topmost_noactivate(hwnd);
            window::set_timer(owner, timer_id, newborg_core::feedback::TOAST_MS);
        }
    }

    pub fn hide(&mut self) {
        if let Some(h) = self.hwnd() {
            window::show(h, SW_HIDE.0);
        }
    }

    pub fn destroy(&mut self) {
        if let Some(h) = self.hwnd.take() {
            window::destroy(h);
        }
    }
}
