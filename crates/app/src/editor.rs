//! Native full-screen layout editor on a chosen monitor: direct manipulation (linked edge drags
//! with magnetic snapping to zones & existing windows), click/Ctrl-click multi-select, floating
//! Fluent toolbar, numeric (x, y, w, h) entry dialog, template picker, and clickable Esc discard
//! confirmation.

use crate::state::AppState;
use newborg_core::display::MonitorInfo;
use newborg_core::editing::{Axis, LayoutTemplate, ZoneEdge};
use newborg_core::editor_session::EditorSession;
use newborg_core::geometry::{scale_px, PixelPoint, PixelRect};
use newborg_core::layout::ZoneLayout;
use newborg_core::raster::{Canvas, Color};
use newborg_core::window_menu::MenuItem;
use newborg_platform::gdi::{draw_text_on_canvas, paint_canvas_to_window, TextAlign};
use newborg_platform::input::{modifier_down, ModifierKey};
use newborg_platform::util::lparam_point;
use newborg_platform::window::wm::{
    SW_SHOW, WM_CLOSE, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_PAINT, WM_SETCURSOR, WS_POPUP, WS_VISIBLE,
};
use newborg_platform::window::{
    create_window, destroy, invalidate, release_capture, set_capture, set_cursor, set_focus, show, vk,
    CursorKind, WindowHandler, WindowSpec,
};
use newborg_platform::{dialogs, menu, window, winpos, Hwnd};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ToolAction {
    SplitV,
    SplitH,
    Merge,
    EqW,
    EqH,
    Size,
    Delete,
    Undo,
    Redo,
    Template,
    Reset,
    Save,
    Cancel,
}

struct ToolBtn {
    action: ToolAction,
    label: &'static str,
    rect: PixelRect,
    primary: bool,
}

struct EditorInner {
    monitor: MonitorInfo,
    session: EditorSession,
    accent: Color,
    canvas: Canvas,
    toolbar_rect: PixelRect,
    buttons: Vec<ToolBtn>,
    hovered_btn: Option<ToolAction>,
    hovered_edge: Option<(String, ZoneEdge)>,
    cursor: CursorKind,
}

impl EditorInner {
    fn new(monitor: MonitorInfo, saved: Option<ZoneLayout>, accent: Color) -> Self {
        let mut session =
            EditorSession::new(monitor.key.clone(), monitor.usable_local(), saved, monitor.scale_percent);
        // Populate existing visible windows' edges (monitor-local) as magnetic snap candidates.
        for (_, r) in winpos::visible_windows(&[]) {
            if monitor.bounds.intersects(&r) {
                let local = r.translated(-monitor.bounds.x, -monitor.bounds.y);
                session.window_edges_x.push(local.min_x());
                session.window_edges_x.push(local.max_x());
                session.window_edges_y.push(local.min_y());
                session.window_edges_y.push(local.max_y());
            }
        }
        let mut inner = EditorInner {
            canvas: Canvas::new(monitor.bounds.width, monitor.bounds.height),
            monitor,
            session,
            accent,
            toolbar_rect: PixelRect::default(),
            buttons: Vec::new(),
            hovered_btn: None,
            hovered_edge: None,
            cursor: CursorKind::Arrow,
        };
        inner.layout_toolbar();
        inner
    }

    fn layout_toolbar(&mut self) {
        let s = self.monitor.scale_percent;
        let items: [(ToolAction, &'static str, i32, bool); 13] = [
            (ToolAction::SplitV, "Split ↔", 70, false),
            (ToolAction::SplitH, "Split ↕", 70, false),
            (ToolAction::Merge, "Merge", 60, false),
            (ToolAction::EqW, "Equal widths", 98, false),
            (ToolAction::EqH, "Equal heights", 104, false),
            (ToolAction::Size, "Exact size…", 90, false),
            (ToolAction::Delete, "Delete", 62, false),
            (ToolAction::Undo, "Undo", 54, false),
            (ToolAction::Redo, "Redo", 54, false),
            (ToolAction::Template, "Template ▾", 86, false),
            (ToolAction::Reset, "Reset", 56, false),
            (ToolAction::Save, "Save", 62, true),
            (ToolAction::Cancel, "Cancel", 64, false),
        ];
        let pad = scale_px(10, s);
        let gap = scale_px(6, s);
        let btn_h = scale_px(30, s);
        let header_h = scale_px(24, s);
        let total_btn_w: i32 =
            items.iter().map(|(_, _, w, _)| scale_px(*w, s)).sum::<i32>() + gap * (items.len() as i32 - 1);
        let tb_w = (total_btn_w + 2 * pad).min(self.monitor.bounds.width - 24);
        let tb_h = pad + header_h + scale_px(8, s) + btn_h + pad;
        let tb_x = (self.monitor.bounds.width - tb_w) / 2;
        let tb_y = self.monitor.usable_local().min_y() + scale_px(16, s);
        self.toolbar_rect = PixelRect::new(tb_x, tb_y, tb_w, tb_h);

        self.buttons.clear();
        let mut bx = tb_x + pad;
        let by = tb_y + pad + header_h + scale_px(8, s);
        for (action, label, w_epx, primary) in items {
            let bw = scale_px(w_epx, s);
            self.buttons.push(ToolBtn { action, label, rect: PixelRect::new(bx, by, bw, btn_h), primary });
            bx += bw + gap;
        }
    }

    fn hit_button(&self, p: PixelPoint) -> Option<ToolAction> {
        self.buttons.iter().find(|b| b.rect.contains_point(p)).map(|b| b.action)
    }

    fn render(&mut self) {
        let s = self.monitor.scale_percent;
        let w = self.monitor.bounds.width;
        let h = self.monitor.bounds.height;
        self.canvas.resize(w, h);
        // Dark translucent-feeling workspace backdrop
        self.canvas.clear(Color::rgba(22, 24, 30, 255));

        // Usable work area frame
        let u = self.session.usable();
        self.canvas.fill_rect(&u, Color::rgba(30, 34, 42, 255));
        self.canvas.stroke_rounded_rect(&u, 4.0, 1.5, Color::rgba(255, 255, 255, 40));

        let gap = scale_px(4, s).max(2);
        let rad = scale_px(8, s) as f32;
        let stroke = scale_px(2, s).max(1) as f32;
        let layout = self.session.layout().clone();

        for (i, z) in layout.zones.iter().enumerate() {
            let sel = self.session.selection.contains(&z.id);
            let inset = z.rect.expanded(-gap);
            if !inset.is_positive() {
                continue;
            }
            let fill = if sel { self.accent.with_alpha(95) } else { Color::rgba(46, 52, 64, 230) };
            let border = if sel { self.accent } else { Color::rgba(190, 200, 220, 120) };
            self.canvas.fill_rounded_rect(&inset, rad, fill);
            self.canvas.stroke_rounded_rect(&inset, rad, if sel { stroke + 1.0 } else { stroke }, border);

            let title = format!("Zone {}", i + 1);
            let dims = format!("{} × {} px", z.rect.width, z.rect.height);
            let c = inset.center();
            let title_r =
                PixelRect::new(inset.x + 8, c.y - scale_px(24, s), inset.width - 16, scale_px(24, s));
            let dims_r = PixelRect::new(inset.x + 8, c.y + scale_px(2, s), inset.width - 16, scale_px(20, s));
            draw_text_on_canvas(
                &mut self.canvas,
                &title,
                &title_r,
                scale_px(18, s),
                true,
                TextAlign::Center,
                Color::WHITE,
            );
            draw_text_on_canvas(
                &mut self.canvas,
                &dims,
                &dims_r,
                scale_px(13, s),
                false,
                TextAlign::Center,
                Color::rgba(210, 218, 232, 230),
            );
            if sel {
                let pos = format!("x {}, y {}", z.rect.x, z.rect.y);
                let pos_r =
                    PixelRect::new(inset.x + 8, c.y + scale_px(24, s), inset.width - 16, scale_px(18, s));
                draw_text_on_canvas(
                    &mut self.canvas,
                    &pos,
                    &pos_r,
                    scale_px(12, s),
                    false,
                    TextAlign::Center,
                    Color::rgba(180, 210, 255, 220),
                );
            }
        }

        // Highlight hovered/active linked divider
        if let Some((zid, edge)) = self.hovered_edge.clone() {
            for (lid, le) in self.session.engine.linked_edges(edge, &zid, &layout) {
                if let Some(z) = layout.zone(&lid) {
                    let bar = match le {
                        ZoneEdge::Left => {
                            PixelRect::new(z.rect.min_x() - 2, z.rect.min_y(), 4, z.rect.height)
                        }
                        ZoneEdge::Right => {
                            PixelRect::new(z.rect.max_x() - 2, z.rect.min_y(), 4, z.rect.height)
                        }
                        ZoneEdge::Top => PixelRect::new(z.rect.min_x(), z.rect.min_y() - 2, z.rect.width, 4),
                        ZoneEdge::Bottom => {
                            PixelRect::new(z.rect.min_x(), z.rect.max_y() - 2, z.rect.width, 4)
                        }
                    };
                    self.canvas.fill_rect(&bar, self.accent);
                }
            }
        }

        // Floating Fluent toolbar
        let tb = self.toolbar_rect;
        self.canvas.fill_rounded_rect(&tb, 10.0, Color::rgba(36, 38, 46, 245));
        self.canvas.stroke_rounded_rect(&tb, 10.0, 1.5, Color::rgba(255, 255, 255, 50));

        let header = format!(
            "{}  ·  {}  ·  Drag borders to resize (Alt disables snap) · Click/Ctrl+Click to select",
            self.monitor.name,
            self.monitor.key.size_label()
        );
        let pad = scale_px(10, s);
        let header_r = PixelRect::new(tb.x + pad, tb.y + pad, tb.width - 2 * pad, scale_px(22, s));
        draw_text_on_canvas(
            &mut self.canvas,
            &header,
            &header_r,
            scale_px(13, s),
            true,
            TextAlign::Left,
            Color::rgba(235, 240, 248, 240),
        );

        for b in &self.buttons {
            let hovered = self.hovered_btn == Some(b.action);
            let bg = if b.primary {
                if hovered {
                    self.accent
                } else {
                    self.accent.with_alpha(220)
                }
            } else if hovered {
                Color::rgba(80, 86, 102, 240)
            } else {
                Color::rgba(54, 58, 70, 235)
            };
            self.canvas.fill_rounded_rect(&b.rect, 6.0, bg);
            self.canvas.stroke_rounded_rect(&b.rect, 6.0, 1.0, Color::rgba(255, 255, 255, 35));
            draw_text_on_canvas(
                &mut self.canvas,
                b.label,
                &b.rect,
                scale_px(13, s),
                b.primary,
                TextAlign::Center,
                Color::WHITE,
            );
        }

        // Optional status / error pill below toolbar
        if let Some(msg) = &self.session.message {
            let bw = scale_px(560, s).min(w - 40);
            let bh = scale_px(34, s);
            let br = PixelRect::new((w - bw) / 2, tb.max_y() + scale_px(10, s), bw, bh);
            self.canvas.fill_rounded_rect(&br, 8.0, Color::rgba(140, 36, 36, 235));
            self.canvas.stroke_rounded_rect(&br, 8.0, 1.0, Color::rgba(255, 160, 160, 180));
            draw_text_on_canvas(
                &mut self.canvas,
                msg,
                &br,
                scale_px(13, s),
                false,
                TextAlign::Center,
                Color::WHITE,
            );
        }
    }
}

struct EditorHandler {
    inner: RefCell<EditorInner>,
    app: Rc<RefCell<AppState>>,
    closing: Cell<bool>,
}

impl EditorHandler {
    fn run_action(&self, hwnd: Hwnd, action: ToolAction) {
        match action {
            ToolAction::SplitV => self.inner.borrow_mut().session.split(true),
            ToolAction::SplitH => self.inner.borrow_mut().session.split(false),
            ToolAction::Merge => self.inner.borrow_mut().session.merge(),
            ToolAction::EqW => self.inner.borrow_mut().session.equalize(Axis::Horizontal),
            ToolAction::EqH => self.inner.borrow_mut().session.equalize(Axis::Vertical),
            ToolAction::Delete => self.inner.borrow_mut().session.delete_selection(),
            ToolAction::Undo => self.inner.borrow_mut().session.undo(),
            ToolAction::Redo => self.inner.borrow_mut().session.redo(),
            ToolAction::Reset => self.inner.borrow_mut().session.reset_to_default(),
            ToolAction::Size => {
                let cur = self.inner.borrow().session.single_selected().map(|z| z.rect);
                if let Some(rect) = cur {
                    if let Some(new_r) = dialogs::edit_zone_rect_dialog(hwnd, rect) {
                        self.inner.borrow_mut().session.set_rect(new_r);
                    }
                } else {
                    self.inner.borrow_mut().session.message =
                        Some("Select one zone first to edit its exact size.".into());
                }
            }
            ToolAction::Template => {
                let items: Vec<MenuItem> = LayoutTemplate::ALL
                    .iter()
                    .enumerate()
                    .map(|(i, t)| MenuItem::Command {
                        id: (i + 1) as u32,
                        label: t.title().to_string(),
                        checked: false,
                        enabled: true,
                    })
                    .collect();
                let anchor = {
                    let g = self.inner.borrow();
                    let btn = g.buttons.iter().find(|b| b.action == ToolAction::Template);
                    match btn {
                        Some(b) => PixelPoint::new(
                            g.monitor.bounds.x + b.rect.x,
                            g.monitor.bounds.y + b.rect.max_y(),
                        ),
                        None => PixelPoint::new(g.monitor.bounds.x + 200, g.monitor.bounds.y + 80),
                    }
                };
                if let Some(id) = menu::show_popup(hwnd, anchor, &items) {
                    if let Some(&tpl) = LayoutTemplate::ALL.get((id as usize).saturating_sub(1)) {
                        self.inner.borrow_mut().session.apply_template(tpl);
                    }
                }
            }
            ToolAction::Save => {
                let res = self.inner.borrow().session.final_layout();
                match res {
                    Ok(layout) => {
                        {
                            let mut st = self.app.borrow_mut();
                            if let Err(e) = st.library.save_and_activate(layout) {
                                log::error!("failed to activate edited layout: {e}");
                            } else {
                                st.save_library();
                            }
                        }
                        self.closing.set(true);
                        destroy(hwnd);
                        return;
                    }
                    Err(e) => {
                        self.inner.borrow_mut().session.message = Some(e.to_string());
                    }
                }
            }
            ToolAction::Cancel => {
                self.try_close(hwnd);
                return;
            }
        }
        self.inner.borrow_mut().render();
        invalidate(hwnd);
    }

    fn try_close(&self, hwnd: Hwnd) {
        if self.closing.get() {
            return;
        }
        let dirty = self.inner.borrow().session.is_dirty();
        if dirty
            && !dialogs::confirm_yes_no(
                hwnd,
                "Discard changes?",
                "You have unsaved layout edits. Discard them?",
            )
        {
            set_focus(hwnd);
            return;
        }
        self.closing.set(true);
        destroy(hwnd);
    }
}

impl WindowHandler for EditorHandler {
    fn on_message(&self, hwnd: Hwnd, msg: u32, wparam: usize, lparam: isize) -> Option<isize> {
        match msg {
            WM_ERASEBKGND => Some(1),
            WM_PAINT => {
                let g = self.inner.borrow();
                paint_canvas_to_window(hwnd, &g.canvas);
                Some(0)
            }
            WM_SETCURSOR => {
                set_cursor(self.inner.borrow().cursor);
                Some(1)
            }
            WM_MOUSEMOVE => {
                let p = lparam_point(lparam);
                let mut g = self.inner.borrow_mut();
                if g.session.is_dragging() {
                    let snap = !modifier_down(ModifierKey::Alt);
                    g.session.drag_edge_to(p, snap);
                    g.render();
                    drop(g);
                    invalidate(hwnd);
                    return Some(0);
                }
                let old_btn = g.hovered_btn;
                let old_edge = g.hovered_edge.clone();
                if g.toolbar_rect.contains_point(p) {
                    g.hovered_btn = g.hit_button(p);
                    g.hovered_edge = None;
                    g.cursor = if g.hovered_btn.is_some() { CursorKind::Hand } else { CursorKind::Arrow };
                } else {
                    g.hovered_btn = None;
                    let tol = scale_px(8, g.monitor.scale_percent).max(5);
                    g.hovered_edge = g.session.hit_edge(p, tol);
                    g.cursor = match &g.hovered_edge {
                        Some((_, e)) if e.axis() == Axis::Horizontal => CursorKind::SizeWe,
                        Some(_) => CursorKind::SizeNs,
                        None => CursorKind::Arrow,
                    };
                }
                let changed = g.hovered_btn != old_btn || g.hovered_edge != old_edge;
                if changed {
                    g.render();
                    drop(g);
                    invalidate(hwnd);
                }
                Some(0)
            }
            WM_LBUTTONDOWN => {
                let p = lparam_point(lparam);
                if let Some(action) = self.inner.borrow().hit_button(p) {
                    self.run_action(hwnd, action);
                    return Some(0);
                }
                let mut g = self.inner.borrow_mut();
                if g.toolbar_rect.contains_point(p) {
                    return Some(0);
                }
                let tol = scale_px(8, g.monitor.scale_percent).max(5);
                if let Some((zid, edge)) = g.session.hit_edge(p, tol) {
                    if g.session.begin_edge_drag(&zid, edge, p) {
                        g.hovered_edge = Some((zid, edge));
                        drop(g);
                        set_capture(hwnd);
                        return Some(0);
                    }
                }
                let extend = modifier_down(ModifierKey::Ctrl) || modifier_down(ModifierKey::Shift);
                g.session.click_zone(p, extend);
                g.render();
                drop(g);
                invalidate(hwnd);
                Some(0)
            }
            WM_LBUTTONUP => {
                let mut g = self.inner.borrow_mut();
                if g.session.is_dragging() {
                    g.session.end_edge_drag();
                    g.render();
                    drop(g);
                    release_capture();
                    invalidate(hwnd);
                }
                Some(0)
            }
            WM_KEYDOWN => {
                let ctrl = modifier_down(ModifierKey::Ctrl);
                let shift = modifier_down(ModifierKey::Shift);
                let step = if shift { 10 } else { 1 };
                match wparam {
                    vk::ESCAPE => {
                        self.try_close(hwnd);
                        return Some(0);
                    }
                    vk::KEY_S if ctrl => {
                        self.run_action(hwnd, ToolAction::Save);
                        return Some(0);
                    }
                    vk::KEY_Z if ctrl => {
                        self.run_action(hwnd, ToolAction::Undo);
                        return Some(0);
                    }
                    vk::KEY_Y if ctrl => {
                        self.run_action(hwnd, ToolAction::Redo);
                        return Some(0);
                    }
                    vk::DELETE | vk::BACK => {
                        self.run_action(hwnd, ToolAction::Delete);
                        return Some(0);
                    }
                    vk::LEFT | vk::UP => {
                        let mut g = self.inner.borrow_mut();
                        g.session.nudge(-step);
                        g.render();
                        drop(g);
                        invalidate(hwnd);
                        return Some(0);
                    }
                    vk::RIGHT | vk::DOWN => {
                        let mut g = self.inner.borrow_mut();
                        g.session.nudge(step);
                        g.render();
                        drop(g);
                        invalidate(hwnd);
                        return Some(0);
                    }
                    _ => {}
                }
                Some(0)
            }
            WM_CLOSE => {
                self.try_close(hwnd);
                Some(0)
            }
            WM_DESTROY => {
                self.app.borrow_mut().editor_open = false;
                Some(0)
            }
            _ => None,
        }
    }
}

/// Opens the native full-screen layout editor on `monitor` (no-op if an editor is already open).
pub fn open_for_monitor(app: &Rc<RefCell<AppState>>, monitor: MonitorInfo) {
    let (saved, accent) = {
        let mut st = app.borrow_mut();
        if st.editor_open {
            return;
        }
        st.editor_open = true;
        st.overlays.hide_all();
        let saved = st.library.active_layout(&monitor.key).cloned();
        (saved, st.accent)
    };

    let mut inner = EditorInner::new(monitor.clone(), saved, accent);
    inner.render();
    let handler =
        Rc::new(EditorHandler { inner: RefCell::new(inner), app: Rc::clone(app), closing: Cell::new(false) });

    let spec = WindowSpec {
        class_name: "NewborgWinUtils.LayoutEditor",
        title: "Newborg Layout Editor",
        style: (WS_POPUP | WS_VISIBLE).0,
        ex_style: 0x0000_0008, // WS_EX_TOPMOST
        x: monitor.bounds.x,
        y: monitor.bounds.y,
        width: monitor.bounds.width,
        height: monitor.bounds.height,
        parent: Hwnd::NULL,
        message_only: false,
        black_background: true,
        icon: None,
    };

    match create_window(&spec, handler) {
        Ok(hwnd) => {
            show(hwnd, SW_SHOW.0);
            let _ = winpos::activate(hwnd);
            set_focus(hwnd);
            window::invalidate(hwnd);
        }
        Err(e) => {
            log::error!("failed to open layout editor: {e}");
            app.borrow_mut().editor_open = false;
        }
    }
}
