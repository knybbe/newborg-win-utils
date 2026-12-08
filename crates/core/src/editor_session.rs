//! State of one full-screen layout editing session (port of Mac `EditorModel.swift`) plus the
//! direct-manipulation logic (hit testing, linked edge drags with magnetic snapping) so the
//! native editor window only renders and forwards input.

use crate::display::DisplayLayoutKey;
use crate::editing::{Axis, EdgeSnapper, LayoutEditError, LayoutEditor, LayoutTemplate, ZoneEdge};
use crate::geometry::{scale_px, PixelPoint, PixelRect};
use crate::layout::{LayoutValidationError, Zone, ZoneLayout};

const MAX_UNDO: usize = 200;

/// Longest layout name typed in the editor.
pub const MAX_NAME_CHARS: usize = 60;
/// Placeholder of the empty name field (Mac `TextField("Layout name")`).
pub const NAME_PLACEHOLDER: &str = "Layout name";
/// Discard prompt (Mac `LayoutEditorController.requestCancel`).
pub const DISCARD_TITLE: &str = "Discard your layout changes?";
pub const DISCARD_TEXT: &str = "The last saved layout stays in place.";
pub const DISCARD_BUTTON: &str = "Discard";
pub const KEEP_EDITING_BUTTON: &str = "Keep Editing";
/// Template menu button (Mac "Start From").
pub const START_FROM: &str = "Start From ▾";

/// An edge drag in progress.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EdgeDrag {
    pub zone: String,
    pub edge: ZoneEdge,
    /// Layout when the drag started; every move is computed from it (no drift).
    start: ZoneLayout,
    /// Pointer offset from the edge at grab time.
    grab_offset: i32,
    /// Candidate values for magnetic snapping on the drag axis.
    candidates: Vec<i32>,
}

#[derive(Clone, Debug)]
pub struct EditorSession {
    layout: ZoneLayout,
    pub selection: Vec<String>,
    pub message: Option<String>,
    pub name: String,
    pub saved: Option<ZoneLayout>,
    pub engine: LayoutEditor,
    pub snapper: EdgeSnapper,
    /// Edge last dragged or clicked, for keyboard nudging.
    pub active_edge: Option<(String, ZoneEdge)>,
    usable: PixelRect,
    undo: Vec<ZoneLayout>,
    redo: Vec<ZoneLayout>,
    drag: Option<EdgeDrag>,
    /// Edges of existing windows (monitor-local) used as extra snap candidates.
    pub window_edges_x: Vec<i32>,
    pub window_edges_y: Vec<i32>,
}

impl EditorSession {
    /// `usable` is the current work area relative to the monitor; `scale_percent` sizes the
    /// minimum zone (32 effective px) and the snap threshold (8 effective px).
    pub fn new(
        key: DisplayLayoutKey,
        usable: PixelRect,
        saved: Option<ZoneLayout>,
        scale_percent: u32,
    ) -> Self {
        let engine = LayoutEditor::new(scale_px(32, scale_percent).max(1));
        let snapper = EdgeSnapper::new(scale_px(8, scale_percent).max(1));
        let mut message = None;
        let mut start = match &saved {
            Some(l) => l.clone(),
            None => LayoutTemplate::default_for(&usable).make_layout("My Layout", key, usable),
        };
        if saved.is_some() {
            if start.fits(&usable) {
                start.usable_rect = usable;
            } else {
                message = Some(
                    "The taskbar has changed size; some zones now overlap it. Adjust them before saving."
                        .into(),
                );
            }
        }
        let name = start.name.clone();
        EditorSession {
            layout: start,
            selection: Vec::new(),
            message,
            name,
            saved,
            engine,
            snapper,
            active_edge: None,
            usable,
            undo: Vec::new(),
            redo: Vec::new(),
            drag: None,
            window_edges_x: Vec::new(),
            window_edges_y: Vec::new(),
        }
    }

    pub fn layout(&self) -> &ZoneLayout {
        &self.layout
    }

    pub fn usable(&self) -> PixelRect {
        self.usable
    }

    pub fn is_dirty(&self) -> bool {
        match &self.saved {
            Some(s) => &self.layout != s || self.name != s.name,
            None => true,
        }
    }

    /// Types one character into the layout name field (control characters are ignored).
    /// Returns true when the name changed.
    pub fn type_name_char(&mut self, c: char) -> bool {
        if c.is_control() || self.name.chars().count() >= MAX_NAME_CHARS {
            return false;
        }
        self.name.push(c);
        true
    }

    /// Backspace in the layout name field.
    pub fn name_backspace(&mut self) -> bool {
        self.name.pop().is_some()
    }

    /// The hint line under the toolbar (Mac `EditorToolbar`, Windows keys).
    pub fn hint(&self) -> String {
        match self.selection.len() {
            0 => "Click a zone to select it, Ctrl-click to select more. Drag edges to resize; hold Alt to turn off magnetic snapping.".into(),
            1 => "Exact size… sets x, y, width and height in px · arrows nudge the last edge, Shift for 10 px".into(),
            n => format!("{n} zones selected"),
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn single_selected(&self) -> Option<&Zone> {
        match self.selection.as_slice() {
            [one] => self.layout.zone(one),
            _ => None,
        }
    }

    fn push_undo(&mut self) {
        self.undo.push(self.layout.clone());
        if self.undo.len() > MAX_UNDO {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    /// Applies an engine operation as one undoable step; on failure shows the reason and
    /// changes nothing. Returns true on success.
    pub fn perform(
        &mut self,
        op: impl FnOnce(&LayoutEditor, &ZoneLayout) -> Result<ZoneLayout, LayoutEditError>,
    ) -> bool {
        match op(&self.engine, &self.layout) {
            Ok(next) => {
                if next != self.layout {
                    self.push_undo();
                    self.layout = next;
                    let l = &self.layout;
                    self.selection.retain(|id| l.zone(id).is_some());
                }
                self.message = None;
                true
            }
            Err(e) => {
                self.message = Some(e.message().to_string());
                false
            }
        }
    }

    pub fn undo(&mut self) {
        if let Some(prev) = self.undo.pop() {
            self.redo.push(std::mem::replace(&mut self.layout, prev));
            let l = &self.layout;
            self.selection.retain(|id| l.zone(id).is_some());
        }
    }

    pub fn redo(&mut self) {
        if let Some(next) = self.redo.pop() {
            self.undo.push(std::mem::replace(&mut self.layout, next));
            let l = &self.layout;
            self.selection.retain(|id| l.zone(id).is_some());
        }
    }

    // MARK: Commands

    pub fn apply_template(&mut self, t: LayoutTemplate) {
        let usable = self.usable;
        self.perform(|_, cur| {
            let mut l = t.make_layout(&cur.name, cur.display_key.clone(), usable);
            l.id = cur.id;
            Ok(l)
        });
        self.selection.clear();
    }

    /// Resets to the monitor's default starter layout.
    pub fn reset_to_default(&mut self) {
        self.apply_template(LayoutTemplate::default_for(&self.usable));
    }

    pub fn split(&mut self, vertically: bool) {
        let Some(id) = self.single_selected().map(|z| z.id.clone()) else {
            self.message = Some("Select one zone to split.".into());
            return;
        };
        self.perform(|e, l| e.split(&id, vertically, l));
    }

    pub fn merge(&mut self) {
        let sel = self.selection.clone();
        if self.perform(|e, l| e.merge(&sel, l)) {
            if let Some(first) = sel.iter().min() {
                self.selection = vec![first.clone()];
            }
        }
    }

    pub fn equalize(&mut self, axis: Axis) {
        let sel = self.selection.clone();
        self.perform(|e, l| e.equalize(&sel, axis, l));
    }

    pub fn delete_selection(&mut self) {
        if self.selection.is_empty() {
            return;
        }
        if self.layout.zones.len().saturating_sub(self.selection.len()) < 1 {
            self.message = Some("A layout needs at least one zone.".into());
            return;
        }
        let sel = self.selection.clone();
        self.perform(|e, l| Ok(e.delete(&sel, l)));
        self.selection.clear();
    }

    pub fn set_rect(&mut self, r: PixelRect) -> bool {
        let Some(id) = self.single_selected().map(|z| z.id.clone()) else {
            self.message = Some("Select one zone to edit its size.".into());
            return false;
        };
        self.perform(|e, l| e.set_rect(r, &id, l))
    }

    pub fn nudge(&mut self, by: i32) {
        let Some((zone, edge)) = self.active_edge.clone() else { return };
        let Some(z) = self.layout.zone(&zone) else { return };
        let v = edge.value(&z.rect) + by;
        self.perform(|e, l| e.move_edge(edge, &zone, v, l));
    }

    /// Click selection: plain click selects one zone, `extend` (Ctrl/Shift) toggles.
    pub fn click_zone(&mut self, p: PixelPoint, extend: bool) {
        let hit = self.layout.zones.iter().find(|z| z.rect.contains_point(p)).map(|z| z.id.clone());
        match (hit, extend) {
            (Some(id), true) => {
                if let Some(i) = self.selection.iter().position(|s| s == &id) {
                    self.selection.remove(i);
                } else {
                    self.selection.push(id);
                }
            }
            (Some(id), false) => self.selection = vec![id],
            (None, false) => self.selection.clear(),
            (None, true) => {}
        }
    }

    // MARK: Direct manipulation

    /// The draggable edge under the pointer: an edge whose coordinate is within `tolerance` and
    /// whose span covers the pointer. Shared dividers are preferred over outer edges; edges on
    /// the usable bounds are still draggable (zones may leave gaps).
    pub fn hit_edge(&self, p: PixelPoint, tolerance: i32) -> Option<(String, ZoneEdge)> {
        let mut best: Option<(i32, bool, String, ZoneEdge)> = None;
        for z in &self.layout.zones {
            for edge in ZoneEdge::ALL {
                let v = edge.value(&z.rect);
                let (d, along, lo, hi) = match edge.axis() {
                    Axis::Horizontal => ((p.x - v).abs(), p.y, z.rect.min_y(), z.rect.max_y()),
                    Axis::Vertical => ((p.y - v).abs(), p.x, z.rect.min_x(), z.rect.max_x()),
                };
                if d > tolerance || along < lo || along >= hi {
                    continue;
                }
                let shared = self.engine.linked_edges(edge, &z.id, &self.layout).len() > 1;
                let better = match &best {
                    None => true,
                    Some((bd, bs, bid, _)) => (d, !shared, z.id.as_str()) < (*bd, !*bs, bid.as_str()),
                };
                if better {
                    best = Some((d, shared, z.id.clone(), edge));
                }
            }
        }
        best.map(|(_, _, id, e)| (id, e))
    }

    /// Starts dragging an edge grabbed at pointer `p`. Records one undo step for the whole drag.
    pub fn begin_edge_drag(&mut self, zone: &str, edge: ZoneEdge, p: PixelPoint) -> bool {
        let Some(z) = self.layout.zone(zone) else { return false };
        let v = edge.value(&z.rect);
        let pointer = if edge.axis() == Axis::Horizontal { p.x } else { p.y };
        let linked = self.engine.linked_edges(edge, zone, &self.layout);
        let mut candidates: Vec<i32> = Vec::new();
        for other in &self.layout.zones {
            for e in ZoneEdge::ALL.into_iter().filter(|e| e.axis() == edge.axis()) {
                if linked.iter().any(|(id, le)| id == &other.id && *le == e) {
                    continue;
                }
                candidates.push(e.value(&other.rect));
            }
        }
        let u = self.usable;
        match edge.axis() {
            Axis::Horizontal => {
                candidates.extend([u.min_x(), u.max_x(), u.min_x() + u.width / 2]);
                candidates.extend(self.window_edges_x.iter().copied());
            }
            Axis::Vertical => {
                candidates.extend([u.min_y(), u.max_y(), u.min_y() + u.height / 2]);
                candidates.extend(self.window_edges_y.iter().copied());
            }
        }
        candidates.sort_unstable();
        candidates.dedup();
        self.push_undo();
        self.drag = Some(EdgeDrag {
            zone: zone.to_string(),
            edge,
            start: self.layout.clone(),
            grab_offset: pointer - v,
            candidates,
        });
        self.active_edge = Some((zone.to_string(), edge));
        true
    }

    pub fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }

    /// Live edge drag; `snap` enables magnetic snapping (hold Alt to disable in the UI).
    /// Invalid positions are ignored (the last valid layout stays).
    pub fn drag_edge_to(&mut self, p: PixelPoint, snap: bool) {
        let Some(d) = &self.drag else { return };
        let pointer = if d.edge.axis() == Axis::Horizontal { p.x } else { p.y };
        let raw = pointer - d.grab_offset;
        let v = if snap { self.snapper.snap(raw, &d.candidates) } else { raw };
        match self.engine.move_edge(d.edge, &d.zone, v, &d.start) {
            Ok(next) => {
                self.layout = next;
                self.message = None;
            }
            Err(e) => self.message = Some(e.message().to_string()),
        }
    }

    pub fn end_edge_drag(&mut self) {
        if let Some(d) = self.drag.take() {
            // A drag that changed nothing must not leave an empty undo step.
            if self.layout == d.start {
                self.undo.pop();
            }
        }
    }

    /// The layout to save (trimmed name, validated with the editor's minimum zone size).
    pub fn final_layout(&self) -> Result<ZoneLayout, LayoutValidationError> {
        let mut l = self.layout.clone();
        l.name = self.name.trim().to_string();
        l.validate(self.engine.min_size)?;
        Ok(l)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session() -> EditorSession {
        let key = DisplayLayoutKey::for_monitor(1, 2, 1920, 1080, 100, 0, "");
        EditorSession::new(key, PixelRect::new(0, 0, 1920, 1032), None, 100)
    }

    #[test]
    fn default_is_two_columns_and_dirty() {
        let s = session();
        assert_eq!(s.layout().zones.len(), 2);
        assert!(s.is_dirty());
    }

    #[test]
    fn edge_drag_snaps_and_undoes_in_one_step() {
        let mut s = session();
        let hit = s.hit_edge(PixelPoint::new(962, 500), 6).unwrap();
        assert_eq!(hit, ("zone-1".to_string(), ZoneEdge::Right));
        assert!(s.begin_edge_drag(&hit.0, hit.1, PixelPoint::new(962, 500)));
        s.window_edges_x.push(700);
        s.drag_edge_to(PixelPoint::new(1302, 500), true);
        assert_eq!(s.layout().zones[0].rect.width, 1300);
        s.drag_edge_to(PixelPoint::new(962 + 330, 500), true); // 1290: no candidate within 8
        assert_eq!(s.layout().zones[0].rect.width, 1290);
        s.end_edge_drag();
        assert_eq!(s.layout().zones[1].rect.x, 1290);
        s.undo();
        assert_eq!(s.layout().zones[0].rect.width, 960);
        assert!(!s.can_undo());
        s.redo();
        assert_eq!(s.layout().zones[0].rect.width, 1290);
    }

    #[test]
    fn snapping_to_window_edge_and_centre() {
        let mut s = session();
        s.split(true); // nothing selected
        assert!(s.message.is_some());
        s.selection = vec!["zone-2".into()];
        s.split(true);
        assert_eq!(s.layout().zones.len(), 3);
        // zone-1 | zone-2 | zone-3 : 960 | 480 | 480
        s.begin_edge_drag("zone-1", ZoneEdge::Right, PixelPoint::new(960, 10));
        // 1435 snaps to 1440 (zone-2's right edge), which would leave zone-2 with zero width.
        s.drag_edge_to(PixelPoint::new(1435, 10), true);
        assert_eq!(s.message.as_deref(), Some(LayoutEditError::TooSmall.message()));
        s.end_edge_drag();
    }

    #[test]
    fn noop_drag_leaves_no_undo() {
        let mut s = session();
        s.begin_edge_drag("zone-1", ZoneEdge::Right, PixelPoint::new(960, 10));
        s.end_edge_drag();
        assert!(!s.can_undo());
    }

    #[test]
    fn merge_and_delete() {
        let mut s = session();
        s.selection = vec!["zone-1".into(), "zone-2".into()];
        s.merge();
        assert_eq!(s.layout().zones.len(), 1);
        assert_eq!(s.selection, vec!["zone-1".to_string()]);
        s.delete_selection();
        assert_eq!(s.message.as_deref(), Some("A layout needs at least one zone."));
    }

    #[test]
    fn click_selection() {
        let mut s = session();
        s.click_zone(PixelPoint::new(10, 10), false);
        assert_eq!(s.selection, vec!["zone-1".to_string()]);
        s.click_zone(PixelPoint::new(1000, 10), true);
        assert_eq!(s.selection.len(), 2);
        s.click_zone(PixelPoint::new(1000, 10), true);
        assert_eq!(s.selection.len(), 1);
    }

    #[test]
    fn name_field_editing_and_hint() {
        let mut s = session();
        s.name = String::new();
        assert!(s.type_name_char('W'));
        assert!(!s.type_name_char('\r'));
        assert!(!s.type_name_char('\u{8}'));
        assert!(s.type_name_char('ö'));
        assert_eq!(s.name, "Wö");
        assert!(s.name_backspace());
        assert_eq!(s.name, "W");
        for _ in 0..100 {
            s.type_name_char('x');
        }
        assert_eq!(s.name.chars().count(), MAX_NAME_CHARS);
        assert!(s.is_dirty());
        s.selection.clear();
        assert!(s.hint().starts_with("Click a zone to select it, Ctrl-click"));
        s.selection = vec!["a".into(), "b".into()];
        assert_eq!(s.hint(), "2 zones selected");
    }

    #[test]
    fn final_layout_validates_name() {
        let mut s = session();
        s.name = "   ".into();
        assert_eq!(s.final_layout(), Err(LayoutValidationError::EmptyName));
        s.name = " Work ".into();
        assert_eq!(s.final_layout().unwrap().name, "Work");
    }

    #[test]
    fn saved_layout_not_fitting_warns() {
        let key = DisplayLayoutKey::for_monitor(1, 2, 1920, 1080, 100, 0, "");
        let saved =
            LayoutTemplate::TwoColumns.make_layout("A", key.clone(), PixelRect::new(0, 0, 1920, 1080));
        let s = EditorSession::new(key, PixelRect::new(0, 0, 1920, 1032), Some(saved), 100);
        assert!(s.message.is_some());
    }
}
