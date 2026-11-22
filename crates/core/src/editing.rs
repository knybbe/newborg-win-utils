//! The pure layout geometry engine shared by the editor, the drag preview and the final snap
//! (port of Mac `LayoutEditing.swift` and `EdgeSnapping.swift`). All operations return a new
//! layout or an error; they never partially apply.

use crate::display::DisplayLayoutKey;
use crate::geometry::PixelRect;
use crate::layout::{Zone, ZoneLayout};
use crate::selection::ZoneSelector;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Axis {
    Horizontal,
    Vertical,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ZoneEdge {
    Left,
    Right,
    Top,
    Bottom,
}

impl ZoneEdge {
    pub const ALL: [ZoneEdge; 4] = [ZoneEdge::Left, ZoneEdge::Right, ZoneEdge::Top, ZoneEdge::Bottom];

    pub fn opposite(self) -> ZoneEdge {
        match self {
            ZoneEdge::Left => ZoneEdge::Right,
            ZoneEdge::Right => ZoneEdge::Left,
            ZoneEdge::Top => ZoneEdge::Bottom,
            ZoneEdge::Bottom => ZoneEdge::Top,
        }
    }

    /// Horizontal for left/right edges (they move along x), vertical for top/bottom.
    pub fn axis(self) -> Axis {
        match self {
            ZoneEdge::Left | ZoneEdge::Right => Axis::Horizontal,
            ZoneEdge::Top | ZoneEdge::Bottom => Axis::Vertical,
        }
    }

    pub fn value(self, r: &PixelRect) -> i32 {
        match self {
            ZoneEdge::Left => r.min_x(),
            ZoneEdge::Right => r.max_x(),
            ZoneEdge::Top => r.min_y(),
            ZoneEdge::Bottom => r.max_y(),
        }
    }

    pub fn setting(self, v: i32, r: &PixelRect) -> PixelRect {
        match self {
            ZoneEdge::Left => PixelRect::from_edges(v, r.min_y(), r.max_x(), r.max_y()),
            ZoneEdge::Right => PixelRect::from_edges(r.min_x(), r.min_y(), v, r.max_y()),
            ZoneEdge::Top => PixelRect::from_edges(r.min_x(), v, r.max_x(), r.max_y()),
            ZoneEdge::Bottom => PixelRect::from_edges(r.min_x(), r.min_y(), r.max_x(), v),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LayoutEditError {
    UnknownZone,
    NotRectangular,
    NotAGrid,
    LinkedNeighborConflict,
    TooSmall,
    OutOfBounds,
    Overlap,
    NeedsTwoZones,
}

impl LayoutEditError {
    pub fn message(self) -> &'static str {
        match self {
            Self::UnknownZone => "That zone no longer exists.",
            Self::NotRectangular => "Only zones that together form a rectangle can be merged.",
            Self::NotAGrid => "Select zones that line up in rows or columns.",
            Self::LinkedNeighborConflict => "A neighbouring zone would become too small or overlap.",
            Self::TooSmall => "Zones can’t be smaller than the minimum size.",
            Self::OutOfBounds => "Zones must stay inside the usable desktop.",
            Self::Overlap => "Zones can’t overlap.",
            Self::NeedsTwoZones => "Select at least two zones.",
        }
    }
}

impl fmt::Display for LayoutEditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for LayoutEditError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LayoutEditor {
    pub min_size: i32,
}

fn perpendicular_overlap(a: &PixelRect, b: &PixelRect, axis: Axis) -> bool {
    match axis {
        Axis::Horizontal => a.min_y() < b.max_y() && b.min_y() < a.max_y(),
        Axis::Vertical => a.min_x() < b.max_x() && b.min_x() < a.max_x(),
    }
}

impl LayoutEditor {
    pub fn new(min_size: i32) -> Self {
        LayoutEditor { min_size }
    }

    /// The (zone, edge) pairs that form one linked divider with the given edge.
    pub fn linked_edges(&self, edge: ZoneEdge, id: &str, layout: &ZoneLayout) -> Vec<(String, ZoneEdge)> {
        let Some(start) = layout.zone(id) else { return Vec::new() };
        let coord = edge.value(&start.rect);
        let mut result = vec![(id.to_string(), edge)];
        let mut seen: HashSet<(String, ZoneEdge)> = HashSet::from([(id.to_string(), edge)]);
        let mut queue: Vec<(&Zone, ZoneEdge)> = vec![(start, edge)];
        while let Some((z, e)) = queue.pop() {
            for other in layout.zones.iter().filter(|o| o.id != z.id) {
                let oe = e.opposite();
                if oe.value(&other.rect) != coord || !perpendicular_overlap(&z.rect, &other.rect, e.axis()) {
                    continue;
                }
                if seen.insert((other.id.clone(), oe)) {
                    result.push((other.id.clone(), oe));
                    queue.push((other, oe));
                }
            }
        }
        result
    }

    pub fn move_edge(
        &self,
        edge: ZoneEdge,
        id: &str,
        value: i32,
        layout: &ZoneLayout,
    ) -> Result<ZoneLayout, LayoutEditError> {
        if layout.zone(id).is_none() {
            return Err(LayoutEditError::UnknownZone);
        }
        let mut out = layout.clone();
        for (zid, e) in self.linked_edges(edge, id, layout) {
            if let Some(i) = out.zone_index(&zid) {
                out.zones[i].rect = e.setting(value, &out.zones[i].rect);
            }
        }
        self.check(&out)?;
        Ok(out)
    }

    /// Splits a zone in two; `vertically` = side by side (a vertical divider). The remainder
    /// pixel goes to the first half.
    pub fn split(
        &self,
        id: &str,
        vertically: bool,
        layout: &ZoneLayout,
    ) -> Result<ZoneLayout, LayoutEditError> {
        let i = layout.zone_index(id).ok_or(LayoutEditError::UnknownZone)?;
        let r = layout.zones[i].rect;
        let (a, b) = if vertically {
            let w1 = (r.width + 1) / 2;
            (PixelRect::new(r.x, r.y, w1, r.height), PixelRect::new(r.x + w1, r.y, r.width - w1, r.height))
        } else {
            let h1 = (r.height + 1) / 2;
            (PixelRect::new(r.x, r.y, r.width, h1), PixelRect::new(r.x, r.y + h1, r.width, r.height - h1))
        };
        let mut out = layout.clone();
        out.zones[i].rect = a;
        out.zones.insert(i + 1, Zone::new(layout.next_zone_id(), b));
        self.check(&out)?;
        Ok(out)
    }

    pub fn merge(&self, ids: &[String], layout: &ZoneLayout) -> Result<ZoneLayout, LayoutEditError> {
        let picked: Vec<&Zone> = layout.zones.iter().filter(|z| ids.contains(&z.id)).collect();
        if picked.len() < 2 {
            return Err(LayoutEditError::NeedsTwoZones);
        }
        let union = ZoneSelector::rectangular_union(&picked).ok_or(LayoutEditError::NotRectangular)?;
        let keep = picked.iter().map(|z| z.id.as_str()).min().unwrap_or_default().to_string();
        let mut out = layout.clone();
        out.zones = layout
            .zones
            .iter()
            .filter_map(|z| {
                if z.id == keep {
                    Some(Zone::new(keep.clone(), union))
                } else if ids.contains(&z.id) {
                    None
                } else {
                    Some(z.clone())
                }
            })
            .collect();
        self.check(&out)?;
        Ok(out)
    }

    pub fn delete(&self, ids: &[String], layout: &ZoneLayout) -> ZoneLayout {
        let mut out = layout.clone();
        out.zones.retain(|z| !ids.contains(&z.id));
        out
    }

    pub fn set_rect(
        &self,
        rect: PixelRect,
        id: &str,
        layout: &ZoneLayout,
    ) -> Result<ZoneLayout, LayoutEditError> {
        let i = layout.zone_index(id).ok_or(LayoutEditError::UnknownZone)?;
        let mut out = layout.clone();
        out.zones[i].rect = rect;
        self.check(&out)?;
        Ok(out)
    }

    pub fn add(&self, rect: PixelRect, layout: &ZoneLayout) -> Result<ZoneLayout, LayoutEditError> {
        let mut out = layout.clone();
        out.zones.push(Zone::new(layout.next_zone_id(), rect));
        self.check(&out)?;
        Ok(out)
    }

    /// Makes the selected zones' columns (horizontal) or rows (vertical) equal within the
    /// selection's outer span. Remainder pixels go to the first columns/rows. Unselected zones
    /// that share a moved divider with the selection move with it.
    pub fn equalize(
        &self,
        ids: &[String],
        axis: Axis,
        layout: &ZoneLayout,
    ) -> Result<ZoneLayout, LayoutEditError> {
        let selected: Vec<&Zone> = layout.zones.iter().filter(|z| ids.contains(&z.id)).collect();
        if selected.len() < 2 {
            return Err(LayoutEditError::NeedsTwoZones);
        }
        let lo = if axis == Axis::Horizontal { ZoneEdge::Left } else { ZoneEdge::Top };
        let hi = lo.opposite();

        let edges: Vec<i32> = selected
            .iter()
            .flat_map(|z| [lo.value(&z.rect), hi.value(&z.rect)])
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let n = edges.len().saturating_sub(1);
        if n < 1 {
            return Ok(layout.clone());
        }
        let mut covered = HashSet::new();
        for z in &selected {
            let k = edges.iter().position(|&e| e == lo.value(&z.rect)).ok_or(LayoutEditError::NotAGrid)?;
            if edges.get(k + 1) != Some(&hi.value(&z.rect)) {
                return Err(LayoutEditError::NotAGrid);
            }
            covered.insert(k);
        }
        if covered.len() != n {
            return Err(LayoutEditError::NotAGrid);
        }
        if n == 1 {
            return Ok(layout.clone());
        }

        let total = edges[n] - edges[0];
        let count = n as i32;
        let (base, rem) = (total / count, total % count);
        let mut mapped: HashMap<i32, i32> = HashMap::new();
        let mut pos = edges[0];
        for (k, &e) in edges.iter().enumerate() {
            mapped.insert(e, pos);
            if k < n {
                pos += base + i32::from((k as i32) < rem);
            }
        }

        // Moving pairs: every selected edge, then any unselected zone linked to a moving divider.
        let mut moving: BTreeMap<String, BTreeSet<ZoneEdge>> = BTreeMap::new();
        for z in &selected {
            moving.insert(z.id.clone(), BTreeSet::from([lo, hi]));
        }
        let mut linked: HashSet<String> = HashSet::new();
        let mut changed = true;
        while changed {
            changed = false;
            for z in &layout.zones {
                for e in [lo, hi] {
                    if moving.get(&z.id).is_some_and(|s| s.contains(&e)) {
                        continue;
                    }
                    let v = e.value(&z.rect);
                    match mapped.get(&v) {
                        Some(&nv) if nv != v => {}
                        _ => continue,
                    }
                    let touches = layout.zones.iter().any(|m| {
                        moving.get(&m.id).is_some_and(|s| s.contains(&e.opposite()))
                            && e.opposite().value(&m.rect) == v
                            && perpendicular_overlap(&m.rect, &z.rect, axis)
                    });
                    if touches {
                        moving.entry(z.id.clone()).or_default().insert(e);
                        if !ids.contains(&z.id) {
                            linked.insert(z.id.clone());
                        }
                        changed = true;
                    }
                }
            }
        }

        let mut out = layout.clone();
        for (i, z) in out.zones.iter_mut().enumerate() {
            let Some(es) = moving.get(&z.id) else { continue };
            let original = layout.zones[i].rect;
            let mut r = z.rect;
            for &e in es {
                let v = e.value(&original);
                r = e.setting(mapped.get(&v).copied().unwrap_or(v), &r);
            }
            z.rect = r;
        }
        match self.check(&out) {
            Ok(()) => Ok(out),
            Err(e) if linked.is_empty() => Err(e),
            Err(_) => Err(LayoutEditError::LinkedNeighborConflict),
        }
    }

    pub fn check(&self, layout: &ZoneLayout) -> Result<(), LayoutEditError> {
        for z in &layout.zones {
            if z.rect.width < self.min_size || z.rect.height < self.min_size {
                return Err(LayoutEditError::TooSmall);
            }
            if !layout.usable_rect.contains_rect(&z.rect) {
                return Err(LayoutEditError::OutOfBounds);
            }
        }
        for (i, a) in layout.zones.iter().enumerate() {
            if layout.zones[i + 1..].iter().any(|b| a.rect.intersects(&b.rect)) {
                return Err(LayoutEditError::Overlap);
            }
        }
        Ok(())
    }
}

/// Magnetic snapping of a dragged edge to nearby candidate edges (zones or existing windows).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EdgeSnapper {
    pub threshold: i32,
}

impl EdgeSnapper {
    pub fn new(threshold: i32) -> Self {
        EdgeSnapper { threshold }
    }

    /// The closest candidate within the threshold (ties: the smaller value), else `value`.
    pub fn snap(&self, value: i32, candidates: &[i32]) -> i32 {
        let mut best: Option<i32> = None;
        for &c in candidates {
            if (c - value).abs() > self.threshold {
                continue;
            }
            best = match best {
                Some(b) => {
                    let (dc, db) = ((c - value).abs(), (b - value).abs());
                    if dc < db || (dc == db && c < b) {
                        Some(c)
                    } else {
                        Some(b)
                    }
                }
                None => Some(c),
            };
        }
        best.unwrap_or(value)
    }
}

/// Starter layouts, computed in exact integer pixels for the target usable rectangle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LayoutTemplate {
    Full,
    TwoColumns,
    ThreeColumns,
    FourColumns,
    MainAndSide,
    TwoRows,
    Grid2x2,
    Grid3x2,
}

impl LayoutTemplate {
    pub const ALL: [LayoutTemplate; 8] = [
        LayoutTemplate::Full,
        LayoutTemplate::TwoColumns,
        LayoutTemplate::ThreeColumns,
        LayoutTemplate::FourColumns,
        LayoutTemplate::MainAndSide,
        LayoutTemplate::TwoRows,
        LayoutTemplate::Grid2x2,
        LayoutTemplate::Grid3x2,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::Full => "Full",
            Self::TwoColumns => "2 Columns",
            Self::ThreeColumns => "3 Columns",
            Self::FourColumns => "4 Columns",
            Self::MainAndSide => "Main + Side",
            Self::TwoRows => "2 Rows",
            Self::Grid2x2 => "2 × 2 Grid",
            Self::Grid3x2 => "3 × 2 Grid",
        }
    }

    pub fn splits(total: i32, n: i32) -> Vec<i32> {
        let n = n.max(1);
        (0..n).map(|i| total / n + i32::from(i < total % n)).collect()
    }

    fn grid(u: &PixelRect, cols: &[i32], rows: &[i32]) -> Vec<Zone> {
        let mut zones = Vec::with_capacity(cols.len() * rows.len());
        let mut y = u.y;
        for &h in rows {
            let mut x = u.x;
            for &w in cols {
                zones.push(Zone::new(format!("zone-{}", zones.len() + 1), PixelRect::new(x, y, w, h)));
                x += w;
            }
            y += h;
        }
        zones
    }

    pub fn zones(self, u: &PixelRect) -> Vec<Zone> {
        let s = Self::splits;
        match self {
            Self::Full => Self::grid(u, &[u.width], &[u.height]),
            Self::TwoColumns => Self::grid(u, &s(u.width, 2), &[u.height]),
            Self::ThreeColumns => Self::grid(u, &s(u.width, 3), &[u.height]),
            Self::FourColumns => Self::grid(u, &s(u.width, 4), &[u.height]),
            Self::MainAndSide => {
                let main = u.width * 2 / 3;
                Self::grid(u, &[main, u.width - main], &[u.height])
            }
            Self::TwoRows => Self::grid(u, &[u.width], &s(u.height, 2)),
            Self::Grid2x2 => Self::grid(u, &s(u.width, 2), &s(u.height, 2)),
            Self::Grid3x2 => Self::grid(u, &s(u.width, 3), &s(u.height, 2)),
        }
    }

    pub fn make_layout(self, name: &str, key: DisplayLayoutKey, usable: PixelRect) -> ZoneLayout {
        ZoneLayout::new(name, key, usable, self.zones(&usable))
    }

    /// The starter layout for a monitor without one: three columns on ultrawide (≥ 21:9),
    /// two rows on portrait, otherwise two columns (the Mac editor's default).
    pub fn default_for(usable: &PixelRect) -> LayoutTemplate {
        let (w, h) = (i64::from(usable.width), i64::from(usable.height));
        if h > w {
            Self::TwoRows
        } else if w * 9 >= h * 21 {
            Self::ThreeColumns
        } else {
            Self::TwoColumns
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key() -> DisplayLayoutKey {
        DisplayLayoutKey::for_monitor(1234, 5678, 3840, 2160, 100, 0, "")
    }

    fn columns(widths: &[i32], height: i32) -> ZoneLayout {
        let mut x = 0;
        let mut zones = vec![];
        for (i, w) in widths.iter().enumerate() {
            zones.push(Zone::new(format!("c{i}"), PixelRect::new(x, 0, *w, height)));
            x += w;
        }
        ZoneLayout::new("Cols", key(), PixelRect::new(0, 0, x, height), zones)
    }

    #[test]
    fn shared_divider_moves_both() {
        let e = LayoutEditor::new(64);
        let l = e.move_edge(ZoneEdge::Right, "c0", 1500, &columns(&[1920, 1920], 2160)).unwrap();
        assert_eq!(l.zone("c0").unwrap().rect, PixelRect::new(0, 0, 1500, 2160));
        assert_eq!(l.zone("c1").unwrap().rect, PixelRect::new(1500, 0, 2340, 2160));
    }

    #[test]
    fn edge_errors() {
        let e = LayoutEditor::new(64);
        let l = columns(&[1920, 1920], 2160);
        assert_eq!(e.move_edge(ZoneEdge::Right, "c1", 3900, &l), Err(LayoutEditError::OutOfBounds));
        assert_eq!(e.move_edge(ZoneEdge::Right, "c0", 3800, &l), Err(LayoutEditError::TooSmall));
        assert_eq!(e.move_edge(ZoneEdge::Right, "zz", 3800, &l), Err(LayoutEditError::UnknownZone));
    }

    #[test]
    fn equalize_remainder() {
        let e = LayoutEditor::new(64);
        let ids: Vec<String> = ["c0", "c1", "c2"].iter().map(|s| s.to_string()).collect();
        let l = e.equalize(&ids, Axis::Horizontal, &columns(&[300, 400, 301], 2160)).unwrap();
        assert_eq!(l.zones.iter().map(|z| z.rect.width).collect::<Vec<_>>(), [334, 334, 333]);
    }

    #[test]
    fn snapper() {
        let s = EdgeSnapper::new(16);
        assert_eq!(s.snap(1910, &[1920, 1000]), 1920);
        assert_eq!(s.snap(1900, &[1920]), 1900);
        assert_eq!(s.snap(1915, &[1905, 1925]), 1905);
    }

    #[test]
    fn templates_valid() {
        let u = PixelRect::new(0, 50, 3024, 1914);
        for t in LayoutTemplate::ALL {
            let l = t.make_layout(t.title(), key(), u);
            assert!(l.validate(64).is_ok(), "{}", t.title());
            assert!(ZoneSelector::rectangular_union_owned(&l.zones).is_some());
        }
    }

    #[test]
    fn default_template() {
        assert_eq!(
            LayoutTemplate::default_for(&PixelRect::new(0, 0, 1920, 1032)),
            LayoutTemplate::TwoColumns
        );
        assert_eq!(
            LayoutTemplate::default_for(&PixelRect::new(0, 0, 3440, 1392)),
            LayoutTemplate::ThreeColumns
        );
        assert_eq!(LayoutTemplate::default_for(&PixelRect::new(0, 0, 1080, 1872)), LayoutTemplate::TwoRows);
    }
}
