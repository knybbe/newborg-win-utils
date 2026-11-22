//! Non-interactive self-tests:
//! * `--selftest <out.json>`: creates a real top-level test window, drives a Shift-drag via
//!   `SendInput` across the live WinEvent + WH_MOUSE_LL snap pipeline, verifies the window's DWM
//!   visible frame lands inside the target zone (±2 px), writes JSON results, and exits 0/1.
//! * `--selftest-zones <out.json>`: the same live Shift-drag, once per zone of the user's saved
//!   active layout on the primary display (loaded read-only, never written), each with a fresh
//!   test window; every visible frame must equal its zone (±1 px).
//! * `--selftest-shot <out.json>`: creates a visible test window, captures it via WGC/GDI,
//!   encodes PNG via WIC, verifies IHDR dimensions match the visible frame, writes JSON, exits 0/1.

use crate::snap::{self, TIMER_FALLBACK_POLL, TIMER_PLACEMENT_VERIFY, TIMER_SESSION};
use crate::state::AppState;
use newborg_core::display::MonitorInfo;
use newborg_core::drag::ResetReason;
use newborg_core::editing::LayoutTemplate;
use newborg_core::geometry::{PixelPoint, PixelRect};
use newborg_core::placement::frame_matches;
use newborg_core::screenshot::png_dimensions;
use newborg_core::settings::SnapModifier;
use newborg_platform::input::InputThread;
use newborg_platform::messages::{WM_NB_LL_STATUS, WM_NB_MOVESIZE, WM_NB_POINTER, WM_NB_PONG};
use newborg_platform::window::wm::{SW_SHOW, WM_CLOSE, WM_TIMER, WS_OVERLAPPEDWINDOW, WS_VISIBLE};
use newborg_platform::window::{create_window, destroy, post, show, WindowHandler, WindowSpec};
use newborg_platform::{capture, input_sim, png, winpos, Hwnd};
use serde::Serialize;
use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SnapTestReport {
    passed: bool,
    expected: Option<PixelRect>,
    actual: Option<PixelRect>,
    error: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ZoneResult {
    id: String,
    expected: PixelRect,
    actual: Option<PixelRect>,
    passed: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ZonesTestReport {
    passed: bool,
    layout_name: Option<String>,
    zones: Vec<ZoneResult>,
    error: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ShotTestReport {
    passed: bool,
    expected_width: i32,
    expected_height: i32,
    captured_width: u32,
    captured_height: u32,
    png_bytes: usize,
    error: Option<String>,
}

struct DummyWindow;
impl WindowHandler for DummyWindow {
    fn on_message(&self, _hwnd: Hwnd, msg: u32, _wparam: usize, _lparam: isize) -> Option<isize> {
        if msg == newborg_platform::window::wm::WM_DESTROY {
            newborg_platform::window::quit(0);
            return Some(0);
        }
        None
    }
}

struct SelfTestController {
    app: Rc<RefCell<AppState>>,
}

impl WindowHandler for SelfTestController {
    fn on_message(&self, _hwnd: Hwnd, msg: u32, wparam: usize, lparam: isize) -> Option<isize> {
        match msg {
            WM_NB_MOVESIZE => {
                snap::handle_movesize(&mut self.app.borrow_mut(), wparam != 0, Hwnd(lparam));
                Some(0)
            }
            WM_NB_POINTER => {
                snap::handle_pointer_message(&mut self.app.borrow_mut());
                Some(0)
            }
            WM_NB_LL_STATUS => {
                snap::handle_ll_status(&mut self.app.borrow_mut(), wparam != 0);
                Some(0)
            }
            WM_NB_PONG => {
                self.app.borrow_mut().health.pong();
                Some(0)
            }
            WM_TIMER => {
                match wparam {
                    TIMER_SESSION => snap::handle_session_tick(&mut self.app.borrow_mut()),
                    TIMER_FALLBACK_POLL => snap::handle_fallback_poll(&mut self.app.borrow_mut()),
                    TIMER_PLACEMENT_VERIFY => snap::handle_placement_verify(&mut self.app.borrow_mut()),
                    _ => {}
                }
                Some(0)
            }
            _ => None,
        }
    }
}

fn write_json<T: Serialize>(path: &Path, report: &T) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(text) = serde_json::to_string_pretty(report) {
        let _ = std::fs::write(path, text);
    }
}

/// Optional pause before releasing the mouse (for UX screenshots of the live overlay).
fn hold_ms() -> u64 {
    std::env::var("NEWBORG_SELFTEST_HOLD_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(0).min(10_000)
}

/// The live snap pipeline for the drag self-tests: a hidden controller window and the input
/// thread, wired to an `AppState` loaded with `persist = false` (nothing is ever written).
/// Snap is forced on with the Shift modifier, in memory only. Cleans up on drop.
struct SnapHarness {
    app: Rc<RefCell<AppState>>,
    ctrl_hwnd: Hwnd,
}

impl SnapHarness {
    fn start(app: &Rc<RefCell<AppState>>) -> Result<SnapHarness, String> {
        {
            let mut st = app.borrow_mut();
            st.settings.value.snap.enabled = true;
            st.settings.value.snap.modifier = SnapModifier::Shift;
        }
        let ctrl_spec =
            WindowSpec { class_name: "NewborgWinUtils.SelfTestCtrl", title: "", ..Default::default() };
        let ctrl_hwnd = create_window(&ctrl_spec, Rc::new(SelfTestController { app: Rc::clone(app) }))
            .map_err(|_| "controller failed".to_string())?;
        app.borrow_mut().controller = ctrl_hwnd;
        // From here on Drop cleans up, including on the error path below.
        let harness = SnapHarness { app: Rc::clone(app), ctrl_hwnd };
        let input_thread = InputThread::spawn(ctrl_hwnd)?;
        app.borrow_mut().input_thread = Some(input_thread);
        Ok(harness)
    }

    /// Opens a fresh topmost test window on `monitor`, Shift-drags it by its caption to `dest`
    /// (virtual-screen pixels) with real `SendInput`, waits for the snap placement, and returns
    /// the window's visible frame (`None` if it could not be read). The window is closed before
    /// returning. Never sends input when the grab point is covered by another window.
    fn drag_fresh_window_to(
        &self,
        monitor: &MonitorInfo,
        dest: PixelPoint,
        hold_ms: u64,
    ) -> Result<Option<PixelRect>, String> {
        // A real top-level test window on its own thread so Windows' modal move loop (inside
        // DefWindowProcW) never blocks our controller message loop or SendInput steps.
        let start_x = monitor.work.x + (monitor.work.width / 2).max(200);
        let start_y = monitor.work.y + 120;
        let (tx_hwnd, rx_hwnd) = std::sync::mpsc::channel::<Result<Hwnd, String>>();
        let target_thread = std::thread::Builder::new()
            .name("selftest-target".into())
            .spawn(move || {
                let test_spec = WindowSpec {
                    class_name: "NewborgWinUtils.SelfTestTarget",
                    title: "Newborg Snap Self-Test",
                    style: (WS_OVERLAPPEDWINDOW | WS_VISIBLE).0,
                    // Topmost so the synthetic drag always grabs OUR window even when another
                    // process owns the foreground (SetForegroundWindow may be refused).
                    ex_style: 0x0000_0008, // WS_EX_TOPMOST
                    x: start_x,
                    y: start_y,
                    width: 520,
                    height: 360,
                    ..Default::default()
                };
                let hwnd = match create_window(&test_spec, Rc::new(DummyWindow)) {
                    Ok(h) => h,
                    Err(e) => {
                        let _ = tx_hwnd.send(Err(e.to_string()));
                        return;
                    }
                };
                show(hwnd, SW_SHOW.0);
                let _ = winpos::activate(hwnd);
                let _ = tx_hwnd.send(Ok(hwnd));
                let _ = newborg_platform::window::run_message_loop();
            })
            .ok();

        let close_test_window = |test_hwnd: Option<Hwnd>| {
            if let Some(h) = test_hwnd {
                let _ = post(h, WM_CLOSE, 0, 0);
                destroy(h);
            }
            if let Some(t) = target_thread {
                let _ = t.join();
            }
        };

        let test_hwnd = match rx_hwnd.recv_timeout(std::time::Duration::from_secs(3)) {
            Ok(Ok(h)) => h,
            _ => {
                close_test_window(None);
                return Err("test window thread failed".into());
            }
        };
        input_sim::pump_for_ms(200);

        let vis_before =
            winpos::visible_frame(test_hwnd).unwrap_or(PixelRect::new(start_x, start_y, 520, 360));
        let grab = PixelPoint::new(vis_before.x + vis_before.width / 2, vis_before.y + 14);

        // Safety net: never synthesise a drag on somebody else's window.
        let under = winpos::window_at(grab.x, grab.y);
        if under != test_hwnd {
            let title = winpos::title(under);
            close_test_window(Some(test_hwnd));
            return Err(format!(
                "aborted: the grab point {},{} is covered by another window (\"{title}\"); no input was sent",
                grab.x, grab.y
            ));
        }

        // Drive SendInput from a background thread while this thread pumps controller events.
        let driver = std::thread::Builder::new()
            .name("selftest-input".into())
            .spawn(move || {
                let _ = input_sim::mouse_move(grab);
                std::thread::sleep(std::time::Duration::from_millis(60));
                let _ = input_sim::mouse_left(true);
                std::thread::sleep(std::time::Duration::from_millis(80));
                let _ = input_sim::shift_key(true);
                std::thread::sleep(std::time::Duration::from_millis(80));

                let steps = 14;
                for i in 1..=steps {
                    let px = grab.x + (dest.x - grab.x) * i / steps;
                    let py = grab.y + (dest.y - grab.y) * i / steps;
                    let _ = input_sim::mouse_move(PixelPoint::new(px, py));
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }

                std::thread::sleep(std::time::Duration::from_millis(80 + hold_ms));
                let _ = input_sim::mouse_left(false);
                std::thread::sleep(std::time::Duration::from_millis(80));
                let _ = input_sim::shift_key(false);
            })
            .ok();

        input_sim::pump_for_ms(1_400 + hold_ms);
        if let Some(d) = driver {
            let _ = d.join();
        }

        let actual = winpos::visible_frame(test_hwnd);
        close_test_window(Some(test_hwnd));
        // Forget this drag's placement/verify state so the next window starts clean.
        snap::reset(&mut self.app.borrow_mut(), ResetReason::SettingsChanged);
        input_sim::pump_for_ms(100);
        Ok(actual)
    }
}

impl Drop for SnapHarness {
    fn drop(&mut self) {
        {
            let mut st = self.app.borrow_mut();
            snap::reset(&mut st, ResetReason::Shutdown);
            st.overlays.destroy_all();
            if let Some(it) = st.input_thread.take() {
                it.stop();
            }
        }
        destroy(self.ctrl_hwnd);
    }
}

fn exit_code(passed: bool) -> i32 {
    if passed {
        0
    } else {
        1
    }
}

pub fn run_snap_selftest(out_path: &Path) -> i32 {
    let fail = |expected: Option<PixelRect>, error: String| {
        write_json(out_path, &SnapTestReport { passed: false, expected, actual: None, error: Some(error) });
        1
    };
    let app = Rc::new(RefCell::new(AppState::load(false)));
    let first = app.borrow().monitors.first().cloned();
    let Some(primary) = first else { return fail(None, "no monitors detected".into()) };

    // Deterministic two-column layout on the primary monitor, strictly in-memory.
    let usable = primary.usable_local();
    let layout = LayoutTemplate::TwoColumns.make_layout("SelfTest", primary.key.clone(), usable);
    let expected = primary.to_global(&layout.zones[0].rect);
    let _ = app.borrow_mut().library.save_and_activate(layout);

    let harness = match SnapHarness::start(&app) {
        Ok(h) => h,
        Err(e) => return fail(Some(expected), e),
    };
    let actual = match harness.drag_fresh_window_to(&primary, expected.center(), hold_ms()) {
        Ok(a) => a,
        Err(e) => {
            drop(harness);
            return fail(Some(expected), e);
        }
    };
    drop(harness);

    let passed = actual.is_some_and(|a| frame_matches(&a, &expected, 2));
    let error = (!passed).then(|| format!("visible frame {:?} did not match target {}", actual, expected));
    write_json(out_path, &SnapTestReport { passed, expected: Some(expected), actual, error });
    exit_code(passed)
}

/// `--selftest-zones`: one live Shift-drag per zone of the saved active layout on the primary
/// display. Settings and layouts are loaded read-only; the Shift modifier is forced in memory.
pub fn run_zones_selftest(out_path: &Path) -> i32 {
    let fail = |layout_name: Option<String>, zones: Vec<ZoneResult>, error: String| {
        write_json(out_path, &ZonesTestReport { passed: false, layout_name, zones, error: Some(error) });
        1
    };
    let app = Rc::new(RefCell::new(AppState::load(false)));
    let first = app.borrow().monitors.first().cloned();
    let Some(primary) = first else { return fail(None, Vec::new(), "no monitors detected".into()) };

    let saved = app.borrow().library.active_layout(&primary.key).cloned();
    let Some(layout) = saved else {
        return fail(
            None,
            Vec::new(),
            format!(
                "no saved layout for the primary display \"{}\" ({}); open the layout editor and save one first",
                primary.name,
                primary.key.size_label()
            ),
        );
    };
    let name = Some(layout.name.clone());
    if layout.zones.is_empty() {
        return fail(name, Vec::new(), "the saved layout has no zones".into());
    }
    let usable = primary.usable_local();
    if !layout.fits(&usable) {
        return fail(
            name,
            Vec::new(),
            format!(
                "the saved layout \"{}\" does not fit the primary display's current work area {usable} \
                 (the taskbar may have changed); the snap overlay ignores it",
                layout.name
            ),
        );
    }

    let harness = match SnapHarness::start(&app) {
        Ok(h) => h,
        Err(e) => return fail(name, Vec::new(), e),
    };
    let hold = hold_ms();
    let mut results = Vec::with_capacity(layout.zones.len());
    let mut error = None;
    for zone in &layout.zones {
        let expected = primary.to_global(&zone.rect);
        match harness.drag_fresh_window_to(&primary, expected.center(), hold) {
            Ok(actual) => {
                let passed = actual.is_some_and(|a| frame_matches(&a, &expected, 1));
                if !passed && error.is_none() {
                    error = Some(format!(
                        "zone {}: visible frame {:?} did not match {}",
                        zone.id, actual, expected
                    ));
                }
                results.push(ZoneResult { id: zone.id.clone(), expected, actual, passed });
            }
            Err(e) => {
                results.push(ZoneResult { id: zone.id.clone(), expected, actual: None, passed: false });
                error = Some(format!("zone {}: {e}", zone.id));
                break;
            }
        }
    }
    drop(harness);

    let passed = results.len() == layout.zones.len() && results.iter().all(|r| r.passed);
    write_json(out_path, &ZonesTestReport { passed, layout_name: name, zones: results, error });
    exit_code(passed)
}

pub fn run_shot_selftest(out_path: &Path) -> i32 {
    let test_spec = WindowSpec {
        class_name: "NewborgWinUtils.SelfTestShot",
        title: "Newborg Screenshot Self-Test",
        style: (WS_OVERLAPPEDWINDOW | WS_VISIBLE).0,
        ex_style: 0x0000_0008, // WS_EX_TOPMOST so occluding windows cannot spoil the capture

        x: 160,
        y: 120,
        width: 640,
        height: 480,
        ..Default::default()
    };
    let Ok(hwnd) = create_window(&test_spec, Rc::new(DummyWindow)) else {
        write_json(
            out_path,
            &ShotTestReport {
                passed: false,
                expected_width: 0,
                expected_height: 0,
                captured_width: 0,
                captured_height: 0,
                png_bytes: 0,
                error: Some("failed to create test window".into()),
            },
        );
        return 1;
    };
    show(hwnd, SW_SHOW.0);
    let _ = winpos::activate(hwnd);
    input_sim::pump_for_ms(250);

    let vis = winpos::visible_frame(hwnd).unwrap_or_default();
    let res = capture::capture_window(hwnd, &[]).and_then(|img| {
        let bytes = png::encode_bgra(img.width, img.height, &img.bgra)?;
        Ok((img, bytes))
    });
    destroy(hwnd);

    match res {
        Ok((img, bytes)) => {
            let dims = png_dimensions(&bytes);
            let passed = dims == Some((img.width, img.height))
                && (img.width as i32 - vis.width).abs() <= 2
                && (img.height as i32 - vis.height).abs() <= 2;
            write_json(
                out_path,
                &ShotTestReport {
                    passed,
                    expected_width: vis.width,
                    expected_height: vis.height,
                    captured_width: img.width,
                    captured_height: img.height,
                    png_bytes: bytes.len(),
                    error: (!passed).then(|| {
                        format!(
                            "captured {}x{} vs visible {}x{}",
                            img.width, img.height, vis.width, vis.height
                        )
                    }),
                },
            );
            exit_code(passed)
        }
        Err(e) => {
            write_json(
                out_path,
                &ShotTestReport {
                    passed: false,
                    expected_width: vis.width,
                    expected_height: vis.height,
                    captured_width: 0,
                    captured_height: 0,
                    png_bytes: 0,
                    error: Some(e),
                },
            );
            1
        }
    }
}
