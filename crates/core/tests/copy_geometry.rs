//! 0.1.16: copying / pasting a Snap grid between screens must tile the target exactly like the
//! source — no overlap, no gap, shared edges stay shared — for every resolution, aspect, scale and
//! orientation. Mirrors `Tests/SnapModuleTests/CopyGeometryTests.swift` in Newborg Mac Utils.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use newborg_core::display::{DisplayLayoutKey, MonitorInfo};
use newborg_core::geometry::PixelRect;
use newborg_core::gridtransfer::{
    decode, fit_zones, plan_import, scale_zones, GridTransfer, GridTransferError,
};
use newborg_core::layout::{Zone, ZoneLayout};
use newborg_core::placement::FrameInsets;

/// SplitMix64, same as the Swift tests' `SeededRNG`.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: i32) -> i32 {
        (self.next() % n as u64) as i32
    }
}

struct Screen {
    name: &'static str,
    w: i32,
    h: i32,
    scale: u32,
}

const SCREENS: &[Screen] = &[
    Screen { name: "4K 150%", w: 3840, h: 2160, scale: 150 },
    Screen { name: "4K 100%", w: 3840, h: 2160, scale: 100 },
    Screen { name: "4K 200%", w: 3840, h: 2160, scale: 200 },
    Screen { name: "QHD 125%", w: 2560, h: 1440, scale: 125 },
    Screen { name: "QHD 100%", w: 2560, h: 1440, scale: 100 },
    Screen { name: "4K portrait 150%", w: 2160, h: 3840, scale: 150 },
    Screen { name: "FHD portrait", w: 1080, h: 1920, scale: 100 },
    Screen { name: "FHD", w: 1920, h: 1080, scale: 100 },
    Screen { name: "Ultrawide", w: 3440, h: 1440, scale: 100 },
    Screen { name: "Laptop 1366", w: 1366, h: 768, scale: 100 },
    Screen { name: "Laptop 2560x1600 150%", w: 2560, h: 1600, scale: 150 },
];

impl Screen {
    fn key(&self) -> DisplayLayoutKey {
        DisplayLayoutKey::for_monitor(1, 2, self.w, self.h, self.scale, 0, self.name)
    }
    fn full(&self) -> PixelRect {
        PixelRect::new(0, 0, self.w, self.h)
    }
    /// Full screen, taskbar bottom/top/left/right (48 px at 100 %, scaled), Mac menu bar (+ Dock).
    fn usable_areas(&self) -> Vec<PixelRect> {
        let bar = (48 * self.scale as i32) / 100;
        let menu = (self.h / 43).max(1);
        let dock = (self.h / 14).max(1);
        vec![
            self.full(),
            PixelRect::new(0, 0, self.w, self.h - bar),
            PixelRect::new(0, bar, self.w, self.h - bar),
            PixelRect::new(bar, 0, self.w - bar, self.h),
            PixelRect::new(0, 0, self.w - bar, self.h),
            PixelRect::new(0, menu, self.w, self.h - menu),
            PixelRect::new(0, menu, self.w, self.h - menu - dock),
            PixelRect::new(dock, menu, self.w - dock, self.h - menu),
        ]
    }
    fn monitor(&self, origin_x: i32, origin_y: i32, usable: &PixelRect) -> MonitorInfo {
        MonitorInfo {
            device: format!("\\\\.\\DISPLAY{}", self.w),
            name: self.name.into(),
            key: self.key(),
            bounds: PixelRect::new(origin_x, origin_y, self.w, self.h),
            work: usable.translated(origin_x, origin_y),
            scale_percent: self.scale,
            is_primary: false,
        }
    }
}

fn random_tiling(area: &PixelRect, count: i32, min: i32, rng: &mut Rng) -> Vec<Zone> {
    let mut rects = vec![*area];
    let mut attempts = 0;
    while (rects.len() as i32) < count && attempts < count * 20 {
        attempts += 1;
        let i = rng.below(rects.len() as i32) as usize;
        let r = rects[i];
        let vertical = rng.next() & 1 == 0;
        let span = if vertical { r.width } else { r.height };
        if span < 2 * min {
            continue;
        }
        let cut = min + rng.below(span - 2 * min + 1);
        if vertical {
            rects[i] = PixelRect::new(r.x, r.y, cut, r.height);
            rects.push(PixelRect::new(r.x + cut, r.y, r.width - cut, r.height));
        } else {
            rects[i] = PixelRect::new(r.x, r.y, r.width, cut);
            rects.push(PixelRect::new(r.x, r.y + cut, r.width, r.height - cut));
        }
    }
    rects.into_iter().enumerate().map(|(i, r)| Zone::new(format!("zone-{}", i + 1), r)).collect()
}

fn assert_tiles(zones: &[Zone], area: &PixelRect, ctx: &str) {
    for (i, a) in zones.iter().enumerate() {
        assert!(area.contains_rect(&a.rect), "{ctx}: {} {} outside {area}", a.id, a.rect);
        for b in &zones[i + 1..] {
            assert!(!a.rect.intersects(&b.rect), "{ctx}: {} overlaps {}", a.id, b.id);
        }
    }
    let total: i64 = zones.iter().map(|z| z.rect.area()).sum();
    assert_eq!(total, area.area(), "{ctx}: gap in {area}");
}

fn assert_edges_line_up(src: &[Zone], s: &PixelRect, copy: &[Zone], t: &PixelRect, ctx: &str) {
    assert_eq!(src.len(), copy.len());
    for (a, b) in src.iter().zip(copy) {
        assert_eq!(a.id, b.id);
        if a.rect.min_x() == s.min_x() {
            assert_eq!(b.rect.min_x(), t.min_x(), "{ctx}");
        }
        if a.rect.max_x() == s.max_x() {
            assert_eq!(b.rect.max_x(), t.max_x(), "{ctx}");
        }
        if a.rect.min_y() == s.min_y() {
            assert_eq!(b.rect.min_y(), t.min_y(), "{ctx}");
        }
        if a.rect.max_y() == s.max_y() {
            assert_eq!(b.rect.max_y(), t.max_y(), "{ctx}");
        }
    }
    for i in 0..src.len() {
        for j in 0..src.len() {
            if i == j {
                continue;
            }
            let (a, b, ca, cb) = (&src[i].rect, &src[j].rect, &copy[i].rect, &copy[j].rect);
            if a.max_x() == b.min_x() {
                assert_eq!(ca.max_x(), cb.min_x(), "{ctx}: shared x edge");
            }
            if a.max_y() == b.min_y() {
                assert_eq!(ca.max_y(), cb.min_y(), "{ctx}: shared y edge");
            }
        }
    }
}

/// Zones → the virtual-screen window rectangles Snap requests (monitor origin + DWM insets that
/// differ per DPI): the *visible* frames of neighbouring windows share edges and never overlap.
fn assert_window_frames_line_up(zones: &[Zone], monitor: &MonitorInfo, ctx: &str) {
    let border = (7 * monitor.scale_percent as i32) / 100;
    let insets = FrameInsets { left: border, top: 0, right: border, bottom: border };
    let visible: Vec<PixelRect> = zones
        .iter()
        .map(|z| {
            let g = monitor.to_global(&z.rect);
            let outer = insets.outer_for_visible(&g);
            // What DWM shows for that outer rectangle.
            PixelRect::from_edges(
                outer.min_x() + insets.left,
                outer.min_y() + insets.top,
                outer.max_x() - insets.right,
                outer.max_y() - insets.bottom,
            )
        })
        .collect();
    for (i, a) in visible.iter().enumerate() {
        assert!(monitor.work.contains_rect(a), "{ctx}: window {a} outside work area {}", monitor.work);
        for b in &visible[i + 1..] {
            assert!(!a.intersects(b), "{ctx}: windows {a} and {b} overlap");
        }
    }
    let total: i64 = visible.iter().map(|r| r.area()).sum();
    assert_eq!(total, monitor.work.area(), "{ctx}: windows leave a gap");
}

#[test]
fn same_pixel_size_copies_tile_the_target_exactly() {
    let mut rng = Rng(0x0116);
    for src in SCREENS {
        for dst in SCREENS.iter().filter(|d| d.w == src.w && d.h == src.h) {
            for s in src.usable_areas() {
                let zones = random_tiling(&s, 1 + rng.below(9), 64, &mut rng);
                let layout = ZoneLayout::new("Grid", src.key(), s, zones.clone());
                layout.validate(1).unwrap();
                let grid = GridTransfer::from_layout(&layout, src.name);
                let pasted = decode(&grid.encode()).unwrap();
                for t in dst.usable_areas() {
                    let ctx = format!("{} {s} -> {} {t}", src.name, dst.name);
                    let plan = plan_import(&pasted, &dst.key(), dst.name, &t, None).unwrap();
                    assert_eq!(plan.adjusted, s != t, "{ctx}");
                    assert_tiles(&plan.layout.zones, &t, &ctx);
                    assert_edges_line_up(&zones, &s, &plan.layout.zones, &t, &ctx);
                    let m = dst.monitor(-dst.w, 120, &t);
                    assert_eq!(m.usable_local(), t);
                    assert_window_frames_line_up(&plan.layout.zones, &m, &ctx);
                }
            }
        }
    }
}

#[test]
fn edge_scaling_across_resolutions_aspects_and_orientations() {
    let mut rng = Rng(0xC0FFEE);
    for src in SCREENS {
        let areas = src.usable_areas();
        let s = areas[rng.below(areas.len() as i32) as usize];
        let zones = random_tiling(&s, 2 + rng.below(8), 160, &mut rng);
        for dst in SCREENS {
            for t in dst.usable_areas() {
                let ctx = format!("{} {s} -> {} {t}", src.name, dst.name);
                let copy = scale_zones(&zones, &s, &t).unwrap();
                assert_tiles(&copy, &t, &ctx);
                assert_edges_line_up(&zones, &s, &copy, &t, &ctx);
                let (fitted, _) = fit_zones("x", &zones, &s, &t).unwrap();
                assert_tiles(&fitted, &t, &ctx);
            }
        }
    }
}

#[test]
fn different_pixel_size_is_still_refused() {
    let (a, b) = (&SCREENS[0], &SCREENS[3]);
    let layout = ZoneLayout::new(
        "Two",
        a.key(),
        a.full(),
        vec![
            Zone::new("l", PixelRect::new(0, 0, 1920, 2160)),
            Zone::new("r", PixelRect::new(1920, 0, 1920, 2160)),
        ],
    );
    let grid = GridTransfer::from_layout(&layout, a.name);
    let err = plan_import(&grid, &b.key(), b.name, &b.full(), None).unwrap_err();
    assert!(matches!(err, GridTransferError::PixelMismatch { .. }), "{err:?}");
}
