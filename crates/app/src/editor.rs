//! Native full-screen layout editor on a chosen monitor: direct manipulation (linked edge drags
//! with magnetic snapping to zones & existing windows), click/Ctrl-click multi-select, floating
//! Fluent toolbar, numeric (x, y, w, h) entry dialog, template picker, and clickable Esc discard
//! confirmation.

use crate::state::AppState;
use newborg_core::display::MonitorInfo;
use newborg_core::editing::{Axis, LayoutTemplate, ZoneEdge};
use newborg_core::editor_session::{
    EditorSession, DISCARD_BUTTON, DISCARD_TEXT, DISCARD_TITLE, KEEP_EDITING_BUTTON, NAME_PLACEHOLDER,
    START_FROM,
};
use newborg_core::geometry::PixelPoint as Origin;
use newborg_core::geometry::{scale_px, PixelPoint, PixelRect};
use newborg_core::layout::ZoneLayout;
use newborg_core::raster::{Canvas, Color};
use newborg_core::snap_style::editor as style;
use newborg_core::window_menu::MenuItem;
use newborg_platform::gdi::{draw_text_on_canvas, TextAlign};
use newborg_platform::input::{modifier_down, ModifierKey};
use newborg_platform::layered::LayeredSurface;
use newborg_platform::util::lparam_point;
use newborg_platform::window::wm::{
    SW_SHOW, WM_CHAR, WM_CLOSE, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_PAINT, WM_SETCURSOR, WS_POPUP, WS_VISIBLE,
};
use newborg_platform::window::{
    create_window, destroy, release_capture, set_capture, set_cursor, set_focus, show, vk, ClassBackground,
    CursorKind, WindowHandler, WindowSpec,
};
use newborg_platform::{dialogs, menu, winpos, Hwnd};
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
    name_rect: PixelRect,
    editing_name: bool,
    buttons: Vec<ToolBtn>,
    hovered_btn: Option<ToolAction>,
    hovered_edge: Option<(String, ZoneEdge)>,
    cursor: CursorKind,
    /// Per-pixel-alpha presentation (`UpdateLayeredWindow`): the editor is translucent like the
    /// Mac's, so the desktop and windows show through the zones.
    surface: LayeredSurface,
}

impl EditorInner {
    /// `window_rects` are the virtual-screen frames of existing windows; their edges on this
    /// monitor become magnetic snap candidates.
    fn new(
        monitor: MonitorInfo,
        saved: Option<ZoneLayout>,
        accent: Color,
        window_rects: &[PixelRect],
    ) -> Self {
        let mut session =
            EditorSession::new(monitor.key.clone(), monitor.usable_local(), saved, monitor.scale_percent);
        for r in window_rects {
            if monitor.bounds.intersects(r) {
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
            name_rect: PixelRect::default(),
            editing_name: false,
            buttons: Vec::new(),
            hovered_btn: None,
            hovered_edge: None,
            cursor: CursorKind::Arrow,
            surface: LayeredSurface::new(),
        };
        inner.layout_toolbar();
        inner
    }

    fn layout_toolbar(&mut self) {
        let s = self.monitor.scale_percent;
        let items: [(ToolAction, &'static str, i32, bool); 13] = [
            (ToolAction::Template, START_FROM, 96, false),
            (ToolAction::SplitV, "Split ↔", 68, false),
            (ToolAction::SplitH, "Split ↕", 68, false),
            (ToolAction::Merge, "Merge", 58, false),
            (ToolAction::EqW, "Equal widths", 96, false),
            (ToolAction::EqH, "Equal heights", 102, false),
            (ToolAction::Size, "Exact size…", 88, false),
            (ToolAction::Delete, "Delete", 60, false),
            (ToolAction::Undo, "Undo", 52, false),
            (ToolAction::Redo, "Redo", 52, false),
            (ToolAction::Reset, "Reset", 54, false),
            (ToolAction::Cancel, "Cancel", 62, false),
            (ToolAction::Save, "Save", 60, true),
        ];
        let pad = scale_px(10, s);
        let gap = scale_px(6, s);
        let btn_h = scale_px(30, s);
        let header_h = scale_px(28, s);
        let hint_h = scale_px(20, s);
        let row_gap = scale_px(8, s);
        let total_btn_w: i32 =
            items.iter().map(|(_, _, w, _)| scale_px(*w, s)).sum::<i32>() + gap * (items.len() as i32 - 1);
        let tb_w = (total_btn_w + 2 * pad).min(self.monitor.bounds.width - 24);
        let tb_h = pad + header_h + row_gap + btn_h + scale_px(6, s) + hint_h + pad;
        let tb_x = (self.monitor.bounds.width - tb_w) / 2;
        let tb_y = self.monitor.usable_local().min_y() + scale_px(16, s);
        self.toolbar_rect = PixelRect::new(tb_x, tb_y, tb_w, tb_h);
        let name_w = scale_px(210, s).min((tb_w - 2 * pad) / 2);
        self.name_rect = PixelRect::new(tb_x + pad, tb_y + pad, name_w, header_h);

        self.buttons.clear();
        let mut bx = tb_x + pad;
        let by = tb_y + pad + header_h + row_gap;
        for (action, label, w_epx, primary) in items {
            let bw = scale_px(w_epx, s);
            self.buttons.push(ToolBtn { action, label, rect: PixelRect::new(bx, by, bw, btn_h), primary });
            bx += bw + gap;
        }
    }

    fn hit_button(&self, p: PixelPoint) -> Option<ToolAction> {
        self.buttons.iter().find(|b| b.rect.contains_point(p)).map(|b| b.action)
    }

    /// Hands the canvas to the layered window (no WM_PAINT: layered windows updated with
    /// `UpdateLayeredWindow` are composed by DWM).
    fn present(&mut self, hwnd: Hwnd) {
        if hwnd.is_null() {
            return;
        }
        let origin = Origin::new(self.monitor.bounds.x, self.monitor.bounds.y);
        if let Err(e) = self.surface.present(hwnd, origin, &self.canvas) {
            log::warn!("layout editor present failed: {e}");
        }
    }

    fn render(&mut self) {
        let s = self.monitor.scale_percent;
        let w = self.monitor.bounds.width;
        let h = self.monitor.bounds.height;
        self.canvas.resize(w, h);
        // Translucent backdrop and zones (Mac `EditorCanvasView.draw`, see `snap_style`).
        self.canvas.clear(style::BACKDROP);

        // Usable work area outline
        let u = self.session.usable();
        self.canvas.stroke_rounded_rect(&u, 0.0, scale_px(1, s).max(1) as f32, style::USABLE_BORDER);

        let gap = scale_px(style::ZONE_INSET, s).max(2);
        let rad = scale_px(style::ZONE_RADIUS, s) as f32;
        let thin = (style::ZONE_STROKE * s as f32 / 100.0).max(1.0);
        let thick = (style::SELECTED_STROKE * s as f32 / 100.0).max(2.0);
        let layout = self.session.layout().clone();

        for z in &layout.zones {
            let sel = self.session.selection.contains(&z.id);
            let inset = z.rect.expanded(-gap);
            if !inset.is_positive() {
                continue;
            }
            let fill =
                if sel { self.accent.with_alpha(style::SELECTED_FILL_ALPHA) } else { style::ZONE_FILL };
            let border = if sel { self.accent.with_alpha(255) } else { style::ZONE_BORDER };
            self.canvas.fill_rounded_rect(&inset, rad, fill);
            self.canvas.stroke_rounded_rect(&inset, rad, if sel { thick } else { thin }, border);

            // "W × H" big, "px · x, y" small (Mac wording); hidden when the zone is too small.
            let (big, small) = style::labels(&z.rect);
            let big_px = scale_px(style::label_size(inset.width * 100 / s.max(1) as i32), s);
            let small_px = scale_px(style::SUB_LABEL_SIZE, s);
            let big_h = big_px * 3 / 2;
            let small_h = small_px * 3 / 2;
            if inset.height < big_h + small_h + 8 || inset.width < big_px * 4 {
                continue;
            }
            let c = inset.center();
            let big_r = PixelRect::new(inset.x + 8, c.y - big_h + scale_px(2, s), inset.width - 16, big_h);
            let small_r = PixelRect::new(inset.x + 8, c.y + scale_px(2, s), inset.width - 16, small_h);
            draw_text_on_canvas(
                &mut self.canvas,
                &big,
                &big_r,
                big_px,
                true,
                TextAlign::Center,
                style::LABEL,
            );
            draw_text_on_canvas(
                &mut self.canvas,
                &small,
                &small_r,
                small_px,
                false,
                TextAlign::Center,
                style::SUB_LABEL,
            );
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

        // Layout name field (click to type; Enter saves)
        let nr = self.name_rect;
        let name_bg =
            if self.editing_name { Color::rgba(22, 24, 30, 255) } else { Color::rgba(28, 30, 38, 240) };
        let name_border = if self.editing_name { self.accent } else { Color::rgba(255, 255, 255, 60) };
        self.canvas.fill_rounded_rect(&nr, 6.0, name_bg);
        self.canvas.stroke_rounded_rect(&nr, 6.0, if self.editing_name { 1.5 } else { 1.0 }, name_border);
        let (name_display, name_color) = if self.session.name.is_empty() && !self.editing_name {
            (NAME_PLACEHOLDER.to_string(), Color::rgba(155, 162, 178, 210))
        } else if self.editing_name {
            (format!("{}|", self.session.name), Color::WHITE)
        } else {
            (self.session.name.clone(), Color::WHITE)
        };
        let name_text_r =
            PixelRect::new(nr.x + scale_px(8, s), nr.y, (nr.width - scale_px(16, s)).max(1), nr.height);
        draw_text_on_canvas(
            &mut self.canvas,
            &name_display,
            &name_text_r,
            scale_px(13, s),
            false,
            TextAlign::Left,
            name_color,
        );

        let pad = scale_px(10, s);
        let info_x = nr.max_x() + scale_px(12, s);
        let header = format!(
            "{}  ·  {}  ·  Enter to save, Esc to cancel",
            self.monitor.name,
            self.monitor.key.looks_like_label()
        );
        let header_r = PixelRect::new(info_x, tb.y + pad, (tb.max_x() - pad - info_x).max(1), nr.height);
        draw_text_on_canvas(
            &mut self.canvas,
            &header,
            &header_r,
            scale_px(13, s),
            true,
            TextAlign::Left,
            Color::rgba(215, 222, 234, 230),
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

        // Hint line under buttons (Mac EditorToolbar wording)
        let hint_y = tb.max_y() - pad - scale_px(20, s);
        let hint_r = PixelRect::new(tb.x + pad, hint_y, (tb.width - 2 * pad).max(1), scale_px(20, s));
        draw_text_on_canvas(
            &mut self.canvas,
            &self.session.hint(),
            &hint_r,
            scale_px(12, s),
            false,
            TextAlign::Left,
            Color::rgba(190, 198, 212, 215),
        );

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

/// The modal UI the editor opens (each call runs a nested message loop that dispatches messages
/// back into [`EditorHandler::on_message`]). Behind a trait so tests can simulate that
/// re-entrancy without real dialogs.
trait EditorModals {
    /// Exact size dialog; `None` when cancelled.
    fn edit_zone_rect(&self, owner: Hwnd, current: PixelRect) -> Option<PixelRect>;
    /// Template popup menu anchored at virtual-screen `anchor`; `None` when dismissed.
    fn pick_template(&self, owner: Hwnd, anchor: PixelPoint) -> Option<LayoutTemplate>;
    /// "Discard changes?" confirmation; true = discard.
    fn confirm_discard(&self, owner: Hwnd) -> bool;
}

/// The real dialogs and menus.
struct NativeModals;

impl EditorModals for NativeModals {
    fn edit_zone_rect(&self, owner: Hwnd, current: PixelRect) -> Option<PixelRect> {
        dialogs::edit_zone_rect_dialog(owner, current)
    }

    fn pick_template(&self, owner: Hwnd, anchor: PixelPoint) -> Option<LayoutTemplate> {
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
        let id = menu::show_popup(owner, anchor, &items)?;
        LayoutTemplate::ALL.get((id as usize).checked_sub(1)?).copied()
    }

    fn confirm_discard(&self, owner: Hwnd) -> bool {
        dialogs::confirm_discard(owner, DISCARD_TITLE, DISCARD_TEXT, DISCARD_BUTTON, KEEP_EDITING_BUTTON)
    }
}

/// Borrow discipline (the editor is re-entrant: modal dialogs, popup menus, `DestroyWindow`,
/// `SetCapture`/`SetFocus` all dispatch messages back into `on_message` synchronously):
/// a `RefCell` guard on `inner` or `app` is only ever held across pure computation and
/// painting, never across a call that can dispatch window messages. Take what is needed, drop
/// the guard, then call. In particular never write `if let ... = self.inner.borrow()...` around
/// such a call: in edition 2021 the scrutinee's guard lives until the end of the whole block.
struct EditorHandler {
    inner: RefCell<EditorInner>,
    app: Rc<RefCell<AppState>>,
    closing: Cell<bool>,
    modals: Box<dyn EditorModals>,
}

impl EditorHandler {
    fn new(inner: EditorInner, app: Rc<RefCell<AppState>>, modals: Box<dyn EditorModals>) -> Self {
        EditorHandler { inner: RefCell::new(inner), app, closing: Cell::new(false), modals }
    }

    /// Debug-only tripwire before a modal call: no editor guard may be alive here. Release
    /// builds rely on the structure above; the window procedure's `catch_unwind` stays as the
    /// last line of defence only.
    fn debug_assert_unborrowed(&self) {
        debug_assert!(
            self.inner.try_borrow_mut().is_ok(),
            "layout editor state is borrowed across a call that dispatches window messages"
        );
    }

    /// Re-renders the canvas and requests a repaint.
    fn redraw(&self, hwnd: Hwnd) {
        let mut g = self.inner.borrow_mut();
        g.render();
        g.present(hwnd);
    }

    /// Presents the already rendered canvas.
    fn present(&self, hwnd: Hwnd) {
        self.inner.borrow_mut().present(hwnd);
    }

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
                let current = self.inner.borrow().session.single_selected().map(|z| z.rect);
                match current {
                    Some(rect) => {
                        self.debug_assert_unborrowed();
                        let chosen = self.modals.edit_zone_rect(hwnd, rect);
                        if let Some(new_r) = chosen {
                            self.inner.borrow_mut().session.set_rect(new_r);
                        }
                    }
                    None => {
                        self.inner.borrow_mut().session.message =
                            Some("Select one zone first to edit its exact size.".into());
                    }
                }
            }
            ToolAction::Template => {
                let anchor = {
                    let g = self.inner.borrow();
                    match g.buttons.iter().find(|b| b.action == ToolAction::Template) {
                        Some(b) => PixelPoint::new(
                            g.monitor.bounds.x + b.rect.x,
                            g.monitor.bounds.y + b.rect.max_y(),
                        ),
                        None => PixelPoint::new(g.monitor.bounds.x + 200, g.monitor.bounds.y + 80),
                    }
                };
                self.debug_assert_unborrowed();
                let chosen = self.modals.pick_template(hwnd, anchor);
                if let Some(tpl) = chosen {
                    self.inner.borrow_mut().session.apply_template(tpl);
                }
            }
            ToolAction::Save => {
                let res = self.inner.borrow().session.final_layout();
                match res {
                    Ok(layout) => {
                        let saved = match self.app.try_borrow_mut() {
                            Ok(mut st) => {
                                match st.library.save_and_activate(layout) {
                                    Ok(_) => st.save_library(),
                                    Err(e) => log::error!("failed to activate edited layout: {e}"),
                                }
                                true
                            }
                            Err(_) => false,
                        };
                        if saved {
                            self.closing.set(true);
                            // WM_DESTROY is dispatched synchronously: no guard is alive here.
                            destroy(hwnd);
                            return;
                        }
                        log::warn!("layout editor: app state busy; save deferred to the user");
                        self.inner.borrow_mut().session.message =
                            Some("Newborg is busy right now. Click Save again.".into());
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
        self.redraw(hwnd);
    }

    fn try_close(&self, hwnd: Hwnd) {
        if self.closing.get() {
            return;
        }
        let dirty = self.inner.borrow().session.is_dirty();
        if dirty {
            self.debug_assert_unborrowed();
            if !self.modals.confirm_discard(hwnd) {
                set_focus(hwnd);
                return;
            }
        }
        self.closing.set(true);
        destroy(hwnd);
    }
}

impl WindowHandler for EditorHandler {
    fn on_message(&self, hwnd: Hwnd, msg: u32, wparam: usize, lparam: isize) -> Option<isize> {
        match msg {
            WM_ERASEBKGND => Some(1),
            // Layered (UpdateLayeredWindow) windows are composed by DWM, not painted;
            // DefWindowProc validates any stray WM_PAINT.
            WM_PAINT => None,
            WM_SETCURSOR => {
                let cursor = self.inner.borrow().cursor;
                set_cursor(cursor);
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
                    self.present(hwnd);
                    return Some(0);
                }
                let old_btn = g.hovered_btn;
                let old_edge = g.hovered_edge.clone();
                if g.toolbar_rect.contains_point(p) {
                    g.hovered_btn = g.hit_button(p);
                    g.hovered_edge = None;
                    g.cursor = if g.name_rect.contains_point(p) {
                        CursorKind::IBeam
                    } else if g.hovered_btn.is_some() {
                        CursorKind::Hand
                    } else {
                        CursorKind::Arrow
                    };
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
                    self.present(hwnd);
                }
                Some(0)
            }
            WM_LBUTTONDOWN => {
                let p = lparam_point(lparam);
                // Clicking the layout name field focuses inline text editing.
                let hit_name = self.inner.borrow().name_rect.contains_point(p);
                if hit_name {
                    let mut g = self.inner.borrow_mut();
                    g.editing_name = true;
                    g.render();
                    drop(g);
                    self.present(hwnd);
                    return Some(0);
                }
                // Bind first: an `if let` on `self.inner.borrow()...` would keep the shared
                // borrow alive for the whole `run_action` (edition 2021 scrutinee temporaries),
                // so every action's `borrow_mut` - and every WM_MOUSEMOVE dispatched by the
                // Size dialog / Template menu modal loop - would panic.
                let hit = {
                    let mut g = self.inner.borrow_mut();
                    if g.editing_name {
                        g.editing_name = false;
                        g.render();
                    }
                    g.hit_button(p)
                };
                if let Some(action) = hit {
                    self.run_action(hwnd, action);
                    return Some(0);
                }
                let mut g = self.inner.borrow_mut();
                if g.toolbar_rect.contains_point(p) {
                    drop(g);
                    self.present(hwnd);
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
                self.present(hwnd);
                Some(0)
            }
            WM_LBUTTONUP => {
                let mut g = self.inner.borrow_mut();
                if g.session.is_dragging() {
                    g.session.end_edge_drag();
                    g.render();
                    drop(g);
                    release_capture();
                    self.present(hwnd);
                }
                Some(0)
            }
            WM_CHAR => {
                if let Some(ch) = char::from_u32(wparam as u32) {
                    let mut g = self.inner.borrow_mut();
                    if g.editing_name && g.session.type_name_char(ch) {
                        g.render();
                        drop(g);
                        self.present(hwnd);
                    }
                }
                Some(0)
            }
            WM_KEYDOWN => {
                let ctrl = modifier_down(ModifierKey::Ctrl);
                let shift = modifier_down(ModifierKey::Shift);
                let editing_name = self.inner.borrow().editing_name;
                if wparam == vk::RETURN {
                    self.run_action(hwnd, ToolAction::Save);
                    return Some(0);
                }
                if editing_name {
                    match wparam {
                        vk::ESCAPE => {
                            let mut g = self.inner.borrow_mut();
                            g.editing_name = false;
                            g.render();
                            drop(g);
                            self.present(hwnd);
                        }
                        vk::BACK => {
                            let mut g = self.inner.borrow_mut();
                            if g.session.name_backspace() {
                                g.render();
                                drop(g);
                                self.present(hwnd);
                            }
                        }
                        vk::KEY_S if ctrl => {
                            self.run_action(hwnd, ToolAction::Save);
                        }
                        _ => {}
                    }
                    return Some(0);
                }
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
                    vk::KEY_Z if ctrl && shift => {
                        self.run_action(hwnd, ToolAction::Redo);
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
                        self.present(hwnd);
                        return Some(0);
                    }
                    vk::RIGHT | vk::DOWN => {
                        let mut g = self.inner.borrow_mut();
                        g.session.nudge(step);
                        g.render();
                        drop(g);
                        self.present(hwnd);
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
                match self.app.try_borrow_mut() {
                    Ok(mut st) => st.editor_open = false,
                    Err(_) => log::error!("layout editor closed while app state was borrowed"),
                }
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

    let window_rects: Vec<PixelRect> = winpos::visible_windows(&[]).into_iter().map(|(_, r)| r).collect();
    let mut inner = EditorInner::new(monitor.clone(), saved, accent, &window_rects);
    inner.render();
    let handler = Rc::new(EditorHandler::new(inner, Rc::clone(app), Box::new(NativeModals)));

    let spec = WindowSpec {
        class_name: "NewborgWinUtils.LayoutEditor",
        title: "Newborg Layout Editor",
        style: (WS_POPUP | WS_VISIBLE).0,
        // WS_EX_LAYERED | WS_EX_TOPMOST: per-pixel alpha via UpdateLayeredWindow (translucent
        // zones like the Mac). The backdrop is never fully transparent, so every pixel is clickable.
        ex_style: 0x0008_0000 | 0x0000_0008,
        x: monitor.bounds.x,
        y: monitor.bounds.y,
        width: monitor.bounds.width,
        height: monitor.bounds.height,
        parent: Hwnd::NULL,
        message_only: false,
        background: ClassBackground::Black,
        icon: None,
    };

    match create_window(&spec, Rc::clone(&handler) as Rc<dyn WindowHandler>) {
        Ok(hwnd) => {
            // First frame before showing: a layered window has no content until then.
            handler.present(hwnd);
            show(hwnd, SW_SHOW.0);
            let _ = winpos::activate(hwnd);
            set_focus(hwnd);
        }
        Err(e) => {
            log::error!("failed to open layout editor: {e}");
            app.borrow_mut().editor_open = false;
        }
    }
}

/// Regression tests for the "RefCell already borrowed" re-entrancy bug. They drive
/// `EditorHandler::on_message` directly (no window: `Hwnd::NULL`, which the paint/invalidate/
/// capture/focus helpers ignore), so a nested borrow panics the test instead of being swallowed
/// by the window procedure's `catch_unwind`.
#[cfg(test)]
mod tests {
    use super::*;
    use newborg_core::display::DisplayLayoutKey;
    use std::rc::Weak;

    const W: i32 = 2560;
    const H: i32 = 1600;
    const WORK_H: i32 = 1520;

    fn monitor() -> MonitorInfo {
        MonitorInfo {
            device: r"\\.\DISPLAY_TEST".into(),
            name: "Test display".into(),
            key: DisplayLayoutKey::for_monitor(1, 2, W, H, 150, 0, "Test display"),
            bounds: PixelRect::new(0, 0, W, H),
            work: PixelRect::new(0, 0, W, WORK_H),
            scale_percent: 150,
            is_primary: true,
        }
    }

    fn lp(p: PixelPoint) -> isize {
        (((p.y as u16 as u32) << 16) | (p.x as u16 as u32)) as isize
    }

    /// Fake modal UI. With `reenter`, each call simulates a modal message loop by dispatching
    /// mouse-move, set-cursor and paint messages back into the editor before returning.
    struct FakeModals {
        handler: Weak<EditorHandler>,
        reenter: bool,
        rect: Option<PixelRect>,
        template: Option<LayoutTemplate>,
        discard: bool,
        calls: Rc<Cell<u32>>,
    }

    impl FakeModals {
        fn modal_loop(&self) {
            self.calls.set(self.calls.get() + 1);
            if !self.reenter {
                return;
            }
            let h = self.handler.upgrade().expect("editor handler alive during modal");
            for i in 0..8 {
                // Alternate between the toolbar (hover changes) and the zones / divider.
                let p = if i % 2 == 0 {
                    PixelPoint::new(200 + i * 120, 90)
                } else {
                    PixelPoint::new(W / 2 + (i - 4), 900)
                };
                h.on_message(Hwnd::NULL, WM_MOUSEMOVE, 0, lp(p));
                h.on_message(Hwnd::NULL, WM_SETCURSOR, 0, 0);
                h.on_message(Hwnd::NULL, WM_PAINT, 0, 0);
            }
        }
    }

    impl EditorModals for FakeModals {
        fn edit_zone_rect(&self, _owner: Hwnd, _current: PixelRect) -> Option<PixelRect> {
            self.modal_loop();
            self.rect
        }
        fn pick_template(&self, _owner: Hwnd, _anchor: PixelPoint) -> Option<LayoutTemplate> {
            self.modal_loop();
            self.template
        }
        fn confirm_discard(&self, _owner: Hwnd) -> bool {
            self.modal_loop();
            self.discard
        }
    }

    struct Fixture {
        handler: Rc<EditorHandler>,
        modal_calls: Rc<Cell<u32>>,
    }

    fn fixture(reenter: bool, rect: Option<PixelRect>, template: Option<LayoutTemplate>) -> Fixture {
        let app = Rc::new(RefCell::new(AppState::load(false)));
        let mut inner = EditorInner::new(monitor(), None, Color::rgba(0, 120, 215, 255), &[]);
        inner.render();
        let calls = Rc::new(Cell::new(0));
        let modal_calls = Rc::clone(&calls);
        let handler = Rc::new_cyclic(|weak: &Weak<EditorHandler>| {
            let modals = FakeModals { handler: weak.clone(), reenter, rect, template, discard: false, calls };
            EditorHandler::new(inner, app, Box::new(modals))
        });
        Fixture { handler, modal_calls }
    }

    impl Fixture {
        fn send(&self, msg: u32, wparam: usize, p: PixelPoint) {
            self.handler.on_message(Hwnd::NULL, msg, wparam, lp(p));
        }
        fn click(&self, p: PixelPoint) {
            self.send(WM_LBUTTONDOWN, 0, p);
            self.send(WM_LBUTTONUP, 0, p);
        }
        fn button_centre(&self, action: ToolAction) -> PixelPoint {
            let g = self.handler.inner.borrow();
            let b = g.buttons.iter().find(|b| b.action == action).expect("toolbar button");
            b.rect.center()
        }
        fn click_button(&self, action: ToolAction) {
            let c = self.button_centre(action);
            assert_eq!(self.handler.inner.borrow().hit_button(c), Some(action), "hit test of {action:?}");
            self.click(c);
        }
        fn zones(&self) -> Vec<PixelRect> {
            self.handler.inner.borrow().session.layout().zones.iter().map(|z| z.rect).collect()
        }
        fn message(&self) -> Option<String> {
            self.handler.inner.borrow().session.message.clone()
        }
        fn select_all(&self) {
            let mut g = self.handler.inner.borrow_mut();
            let ids: Vec<String> = g.session.layout().zones.iter().map(|z| z.id.clone()).collect();
            g.session.selection = ids;
        }
        fn with_session(&self, f: impl FnOnce(&mut EditorSession)) {
            f(&mut self.handler.inner.borrow_mut().session);
        }
    }

    /// Centre of the left column of the default 2-column layout (below the toolbar).
    const LEFT_ZONE: PixelPoint = PixelPoint { x: W / 4, y: 900 };

    #[test]
    fn default_layout_is_two_columns_below_toolbar() {
        let f = fixture(false, None, None);
        assert_eq!(
            f.zones(),
            vec![PixelRect::new(0, 0, W / 2, WORK_H), PixelRect::new(W / 2, 0, W / 2, WORK_H)]
        );
        let tb = f.handler.inner.borrow().toolbar_rect;
        assert!(!tb.contains_point(LEFT_ZONE));
        assert!(tb.max_x() <= W);
    }

    #[test]
    fn clicking_every_toolbar_button_works() {
        let actions: Vec<ToolAction> = fixture(false, None, None)
            .handler
            .inner
            .borrow()
            .buttons
            .iter()
            .map(|b| b.action)
            .filter(|a| !matches!(a, ToolAction::Save | ToolAction::Cancel))
            .collect();
        assert_eq!(actions.len(), 11);

        let new_rect = PixelRect::new(0, 0, 1000, WORK_H);
        for action in actions {
            let f = fixture(false, Some(new_rect), Some(LayoutTemplate::Grid2x2));
            // Plain click selects the left zone.
            f.click(LEFT_ZONE);
            assert_eq!(f.handler.inner.borrow().session.selection, vec!["zone-1".to_string()]);

            match action {
                ToolAction::SplitV | ToolAction::SplitH => {
                    f.click_button(action);
                    assert_eq!(f.zones().len(), 3, "{action:?}");
                }
                ToolAction::Merge => {
                    f.select_all();
                    f.click_button(action);
                    assert_eq!(f.zones(), vec![PixelRect::new(0, 0, W, WORK_H)]);
                }
                ToolAction::EqW => {
                    f.with_session(|s| {
                        assert!(s.begin_edge_drag("zone-1", ZoneEdge::Right, PixelPoint::new(W / 2, 900)));
                        s.drag_edge_to(PixelPoint::new(900, 900), false);
                        s.end_edge_drag();
                    });
                    assert_eq!(f.zones()[0].width, 900);
                    f.select_all();
                    f.click_button(action);
                    let z = f.zones();
                    assert_eq!((z[0].width, z[1].width), (W / 2, W / 2));
                }
                ToolAction::EqH => {
                    f.with_session(|s| {
                        s.apply_template(LayoutTemplate::TwoRows);
                        assert!(s.begin_edge_drag(
                            "zone-1",
                            ZoneEdge::Bottom,
                            PixelPoint::new(900, WORK_H / 2)
                        ));
                        s.drag_edge_to(PixelPoint::new(900, 500), false);
                        s.end_edge_drag();
                    });
                    assert_eq!(f.zones()[0].height, 500);
                    f.select_all();
                    f.click_button(action);
                    let z = f.zones();
                    assert_eq!((z[0].height, z[1].height), (WORK_H / 2, WORK_H / 2));
                }
                ToolAction::Size => {
                    f.click_button(action);
                    assert_eq!(f.modal_calls.get(), 1);
                    assert_eq!(f.zones()[0], new_rect);
                }
                ToolAction::Delete => {
                    f.click_button(action);
                    assert_eq!(f.zones(), vec![PixelRect::new(W / 2, 0, W / 2, WORK_H)]);
                }
                ToolAction::Undo => {
                    f.with_session(|s| s.split(true));
                    assert_eq!(f.zones().len(), 3);
                    f.click_button(action);
                    assert_eq!(f.zones().len(), 2);
                }
                ToolAction::Redo => {
                    f.with_session(|s| {
                        s.split(true);
                        s.undo();
                    });
                    f.click_button(action);
                    assert_eq!(f.zones().len(), 3);
                }
                ToolAction::Template => {
                    f.click_button(action);
                    assert_eq!(f.modal_calls.get(), 1);
                    assert_eq!(f.zones().len(), 4);
                }
                ToolAction::Reset => {
                    f.with_session(|s| s.split(true));
                    f.click_button(action);
                    assert_eq!(f.zones().len(), 2);
                }
                ToolAction::Save | ToolAction::Cancel => unreachable!(),
            }
            assert_eq!(f.message(), None, "{action:?} reported an error");
            // The editor stays usable afterwards (no guard leaked).
            f.send(WM_MOUSEMOVE, 0, LEFT_ZONE);
            assert!(f.handler.inner.try_borrow_mut().is_ok());
        }
    }

    #[test]
    fn size_dialog_modal_loop_reentry_applies_rect() {
        let new_rect = PixelRect::new(0, 0, 1000, WORK_H);
        let f = fixture(true, Some(new_rect), None);
        f.click(LEFT_ZONE);
        f.click_button(ToolAction::Size);
        assert_eq!(f.modal_calls.get(), 1);
        assert_eq!(f.zones()[0], new_rect);
        assert_eq!(f.message(), None);
        assert!(f.handler.inner.try_borrow_mut().is_ok());
    }

    #[test]
    fn size_without_selection_explains_and_opens_nothing() {
        let f = fixture(true, Some(PixelRect::new(0, 0, 1000, WORK_H)), None);
        f.click_button(ToolAction::Size);
        assert_eq!(f.modal_calls.get(), 0);
        assert!(f.message().is_some());
    }

    #[test]
    fn template_menu_modal_loop_reentry_applies_template() {
        let f = fixture(true, None, Some(LayoutTemplate::ThreeColumns));
        f.click_button(ToolAction::Template);
        assert_eq!(f.modal_calls.get(), 1);
        let z = f.zones();
        assert_eq!(z.len(), 3);
        assert_eq!(z.iter().map(|r| r.width).sum::<i32>(), W);
        assert!(f.handler.inner.try_borrow_mut().is_ok());
    }

    #[test]
    fn discard_prompt_modal_loop_reentry_keeps_editor_open() {
        let f = fixture(true, None, None);
        // A new layout is always dirty, so Esc asks; the fake answers "keep editing".
        f.send(WM_KEYDOWN, vk::ESCAPE, PixelPoint::new(0, 0));
        assert_eq!(f.modal_calls.get(), 1);
        assert!(!f.handler.closing.get());
        f.click_button(ToolAction::Cancel);
        assert_eq!(f.modal_calls.get(), 2);
        assert!(!f.handler.closing.get());
    }

    #[test]
    fn name_field_editing_and_enter_saves() {
        let f = fixture(false, None, None);
        let name_center = f.handler.inner.borrow().name_rect.center();
        f.click(name_center);
        assert!(f.handler.inner.borrow().editing_name);
        // Clear existing name "My Layout" with backspaces, then type "Work".
        for _ in 0..12 {
            f.send(WM_KEYDOWN, vk::BACK, PixelPoint::new(0, 0));
        }
        for ch in "Work".chars() {
            f.send(WM_CHAR, ch as usize, PixelPoint::new(0, 0));
        }
        assert_eq!(f.handler.inner.borrow().session.name, "Work");
        // Enter saves and closes.
        f.send(WM_KEYDOWN, vk::RETURN, PixelPoint::new(0, 0));
        assert!(f.handler.closing.get());
    }
}
