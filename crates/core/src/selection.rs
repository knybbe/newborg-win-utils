//! Combined-zone hover selection (port of Mac `ZoneSelection.swift`).
//!
//! Inside a zone the zone is selected; within `band` pixels of where zones meet all touching
//! zones are selected (two at an edge, three or four at a junction) as long as their union is an
//! exact rectangle. `hysteresis` keeps a previous selection a little longer to avoid flicker.
//! Ties resolve by zone id.

use crate::geometry::{PixelPoint, PixelRect};
use crate::layout::Zone;
use serde::{Deserialize, Serialize};

/// The zones a drag would snap into and the exact rectangle the window would receive.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ZoneSelection {
    pub zone_ids: Vec<String>,
    pub rect: PixelRect,
}

#[derive(Clone, Debug, Default)]
pub struct ZoneSelector {
    pub band: i32,
    pub hysteresis: i32,
    previous: Option<ZoneSelection>,
}

impl ZoneSelector {
    pub fn new(band: i32, hysteresis: i32) -> Self {
        ZoneSelector { band, hysteresis, previous: None }
    }

    pub fn previous(&self) -> Option<&ZoneSelection> {
        self.previous.as_ref()
    }

    pub fn reset(&mut self) {
        self.previous = None;
    }

    pub fn select(&mut self, p: PixelPoint, zones: &[Zone]) -> Option<ZoneSelection> {
        let Some(hovered) = Self::hovered_zone(p, zones) else {
            self.previous = None;
            return None;
        };
        let prev_ids: &[String] = self.previous.as_ref().map(|s| s.zone_ids.as_slice()).unwrap_or(&[]);
        let mut candidates: Vec<&Zone> = zones
            .iter()
            .filter(|z| {
                let reach = self.band + if prev_ids.contains(&z.id) { self.hysteresis } else { 0 };
                z.id == hovered.id || z.rect.expanded(reach).contains_point(p)
            })
            .collect();
        candidates.sort_by(|a, b| a.id.cmp(&b.id));

        let union = if candidates.len() > 1 { Self::rectangular_union(&candidates) } else { None };
        let result = match union {
            Some(rect) => ZoneSelection { zone_ids: candidates.iter().map(|z| z.id.clone()).collect(), rect },
            None => ZoneSelection { zone_ids: vec![hovered.id.clone()], rect: hovered.rect },
        };
        self.previous = Some(result.clone());
        Some(result)
    }

    /// The zone containing the point, or the nearest one when the point is in a gap.
    pub fn hovered_zone(p: PixelPoint, zones: &[Zone]) -> Option<&Zone> {
        if let Some(inside) = zones.iter().filter(|z| z.rect.contains_point(p)).min_by(|a, b| a.id.cmp(&b.id))
        {
            return Some(inside);
        }
        zones.iter().min_by(|a, b| {
            let da = a.rect.distance_squared(p);
            let db = b.rect.distance_squared(p);
            da.cmp(&db).then_with(|| a.id.cmp(&b.id))
        })
    }

    /// The bounding rectangle when the zones tile it exactly (no holes, no overlaps), else `None`.
    pub fn rectangular_union(zones: &[&Zone]) -> Option<PixelRect> {
        let first = zones.first()?;
        let bounds = zones[1..].iter().fold(first.rect, |acc, z| acc.union(&z.rect));
        let area: i64 = zones.iter().map(|z| z.rect.area()).sum();
        if area != bounds.area() {
            return None;
        }
        for (i, a) in zones.iter().enumerate() {
            if zones[i + 1..].iter().any(|b| a.rect.intersects(&b.rect)) {
                return None;
            }
        }
        Some(bounds)
    }

    /// Convenience for owned slices.
    pub fn rectangular_union_owned(zones: &[Zone]) -> Option<PixelRect> {
        let refs: Vec<&Zone> = zones.iter().collect();
        Self::rectangular_union(&refs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid() -> Vec<Zone> {
        vec![
            Zone::new("a", PixelRect::new(0, 0, 200, 100)),
            Zone::new("b", PixelRect::new(200, 0, 200, 100)),
            Zone::new("c", PixelRect::new(0, 100, 200, 100)),
            Zone::new("d", PixelRect::new(200, 100, 200, 100)),
        ]
    }

    fn ids(s: Option<ZoneSelection>) -> Vec<String> {
        s.map(|s| s.zone_ids).unwrap_or_default()
    }

    #[test]
    fn interior_boundary_junction() {
        let g = grid();
        let mut s = ZoneSelector::new(12, 3);
        assert_eq!(
            s.select(PixelPoint::new(50, 50), &g),
            Some(ZoneSelection { zone_ids: vec!["a".into()], rect: g[0].rect })
        );
        let mut s = ZoneSelector::new(12, 3);
        assert_eq!(
            s.select(PixelPoint::new(195, 50), &g),
            Some(ZoneSelection {
                zone_ids: vec!["a".into(), "b".into()],
                rect: PixelRect::new(0, 0, 400, 100)
            })
        );
        let mut s = ZoneSelector::new(12, 3);
        assert_eq!(ids(s.select(PixelPoint::new(201, 99), &g)), ["a", "b", "c", "d"]);
    }

    #[test]
    fn hysteresis() {
        let g = grid();
        let mut s = ZoneSelector::new(12, 3);
        assert_eq!(ids(s.select(PixelPoint::new(195, 50), &g)), ["a", "b"]);
        assert_eq!(ids(s.select(PixelPoint::new(186, 50), &g)), ["a", "b"]);
        assert_eq!(ids(s.select(PixelPoint::new(184, 50), &g)), ["a"]);
        let mut fresh = ZoneSelector::new(12, 3);
        assert_eq!(ids(fresh.select(PixelPoint::new(186, 50), &g)), ["a"]);
    }

    #[test]
    fn empty() {
        let mut s = ZoneSelector::new(12, 3);
        assert_eq!(s.select(PixelPoint::new(1, 1), &[]), None);
    }
}
