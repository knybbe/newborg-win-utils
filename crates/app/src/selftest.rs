//! Non-interactive self-tests:
//! * `--selftest <out.json>`: creates a real top-level test window, drives a Shift-drag via
//!   `SendInput` across the live WinEvent + WH_MOUSE_LL snap pipeline, verifies the window's DWM
//!   visible frame lands inside the target zone (±2 px), writes JSON results, and exits 0/1.
//! * `--selftest-zones <out.json>`: the same live Shift-drag, once per zone of the user's saved
//!   active layout on the primary display (loaded read-only, never written), each with a fresh
//!   test window; every visible frame must equal its zone (±1 px).
//! * `--selftest-shot <out.json>`: creates a visible test window, captures it via WGC/GDI,
//!   encodes PNG via WIC, verifies IHDR dimensions match the visible frame, writes JSON, exits 0/1.
//! * `--selftest-gridtransfer`: snap grid exchange (catalog, inactive listing, copy, JSON through
//!   the real clipboard, scaled paste, undo) inside `NEWBORG_STATE_DIR` only; prints PASS/FAIL.

use crate::snap::{self, TIMER_FALLBACK_POLL, TIMER_PLACEMENT_VERIFY, TIMER_SESSION};
use crate::state::AppState;
use newborg_core::display::{DisplayLayoutKey, MonitorInfo};
use newborg_core::drag::ResetReason;
use newborg_core::editing::LayoutTemplate;
use newborg_core::geometry::{PixelPoint, PixelRect};
use newborg_core::gridtransfer::{
    self, inactive_displays, plan_import, DisplayCatalog, GridTransfer, UndoGrid,
};
use newborg_core::layout::LayoutDocument;
use newborg_core::library::LayoutLibrary;
use newborg_core::placement::frame_matches;
use newborg_core::screenshot::png_dimensions;
use newborg_core::settings::SnapModifier;
use newborg_core::store::{JsonFileStore, Persisted, StdFs};
use newborg_platform::input::InputThread;
use newborg_platform::messages::{WM_NB_LL_STATUS, WM_NB_MOVESIZE, WM_NB_POINTER, WM_NB_PONG};
use newborg_platform::window::wm::{SW_SHOW, WM_CLOSE, WM_TIMER, WS_OVERLAPPEDWINDOW, WS_VISIBLE};
use newborg_platform::window::{create_window, destroy, post, show, WindowHandler, WindowSpec};
use newborg_platform::{capture, clipboard, input_sim, paths, png, winpos, Hwnd};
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

/// Clipboard owner for `--selftest-gridtransfer` (message-only, handles nothing).
struct ClipboardOwner;
impl WindowHandler for ClipboardOwner {
    fn on_message(&self, _hwnd: Hwnd, _msg: u32, _wparam: usize, _lparam: isize) -> Option<isize> {
        None
    }
}

/// PASS/FAIL lines of `--selftest-gridtransfer`.
struct StepLog {
    lines: Vec<String>,
    passed: bool,
}

impl StepLog {
    fn check(&mut self, name: &str, result: Result<String, String>) -> bool {
        let (ok, line) = match result {
            Ok(detail) => (true, format!("PASS {name}: {detail}")),
            Err(detail) => (false, format!("FAIL {name}: {detail}")),
        };
        println!("{line}");
        log::info!("selftest-gridtransfer: {line}");
        self.lines.push(line);
        self.passed &= ok;
        ok
    }
}

fn layouts_persisted(dir: &Path) -> Persisted<LayoutDocument> {
    let store = JsonFileStore::new(dir.join("layouts.json"), StdFs)
        .with_decoder(|b| LayoutDocument::decode(b).map_err(|e| e.to_string()));
    Persisted::load(store, LayoutDocument::default)
}

/// Saves `lib` to `<dir>\layouts.json` through the normal store and loads it back.
fn save_and_reload(dir: &Path, lib: &LayoutLibrary) -> Result<LayoutLibrary, String> {
    let mut p = layouts_persisted(dir);
    let doc = lib.document.clone();
    p.update(|d| *d = doc).map_err(|e| e.to_string())?;
    let back = layouts_persisted(dir);
    if let Some(e) = back.load_error() {
        return Err(format!("layouts.json does not load back: {e}"));
    }
    Ok(LayoutLibrary::new(back.value))
}

/// `--selftest-gridtransfer`: snap grid exchange end to end (no UI, no tray), entirely inside
/// the directory given by `NEWBORG_STATE_DIR`, which must not hold Newborg data yet. Uses the
/// real clipboard (the previous clipboard text is put back afterwards). Prints PASS/FAIL per
/// step, also writes them to `gridtransfer-selftest.txt` in that directory, and returns 0/1.
pub fn run_gridtransfer_selftest() -> i32 {
    let mut log = StepLog { lines: Vec::new(), passed: true };
    let Some(dir) = paths::state_dir_override() else {
        log.check("setup", Err(format!("set {} to an empty temp directory", paths::STATE_DIR_ENV)));
        return 1;
    };
    let setup = std::fs::create_dir_all(&dir).map_err(|e| e.to_string()).and_then(|()| {
        match ["layouts.json", DisplayCatalog::FILE_NAME, "settings.json"]
            .iter()
            .find(|f| dir.join(f).exists())
        {
            Some(f) => Err(format!("{} already contains {f}; use an empty temp directory", dir.display())),
            None => Ok(format!("state dir {}", dir.display())),
        }
    });
    if !log.check("setup", setup) {
        return 1;
    }

    let usable = PixelRect::new(0, 0, 3840, 2112);
    let saved_key = DisplayLayoutKey::for_monitor(0x1234, 0x5678, 3840, 2160, 150, 0, "");
    let connected_key = DisplayLayoutKey::for_monitor(0x4321, 0x8765, 3840, 2160, 100, 0, "");
    let small_key = DisplayLayoutKey::for_monitor(0x1111, 0x2222, 3840, 2160, 175, 0, "");
    let saved_name = "Selftest Monitor A";

    // 1. A saved grid under an invented key, persisted and loaded back.
    let mut source = LayoutTemplate::ThreeColumns.make_layout("Selftest grid", saved_key.clone(), usable);
    source.zones[1].rect.width -= 1; // an odd gap, so an exact copy is distinguishable from a scaled one
    let mut lib = LayoutLibrary::default();
    let step = lib
        .save_and_activate(source.clone())
        .map_err(|e| e.to_string())
        .and_then(|()| save_and_reload(&dir, &lib));
    match step {
        Ok(back) => {
            lib = back;
            log.check("library", Ok(format!("{} zones saved and reloaded", source.zones.len())));
        }
        Err(e) => {
            log.check("library", Err(e));
            return 1;
        }
    }

    // 2. Display catalog: written once, an unchanged update is not written.
    let store = DisplayCatalog::store(&dir, StdFs);
    let catalog_step = DisplayCatalog::record_connected(&store, [(&saved_key, saved_name)])
        .and_then(|wrote| {
            DisplayCatalog::record_connected(&store, [(&saved_key, saved_name)]).map(|again| (wrote, again))
        })
        .map_err(|e| e.to_string())
        .and_then(|(wrote, again)| {
            let c = DisplayCatalog::load(&store);
            match (wrote, again, c.lookup(&saved_key)) {
                (true, false, Some(n)) if n == saved_name => {
                    Ok(format!("name “{n}” stored; unchanged update not written"))
                }
                other => Err(format!("unexpected {other:?}")),
            }
        });
    log.check("catalog", catalog_step);
    let catalog = DisplayCatalog::load(&store);

    // 3. Inactive listing.
    let listing = match inactive_displays(&lib, std::slice::from_ref(&connected_key), &catalog).as_slice() {
        [d] if d.name == saved_name && d.layout.id == source.id => {
            Ok(format!("1 inactive screen “{}”", d.name))
        }
        other => Err(format!("expected 1 inactive screen named “{saved_name}”, got {}", other.len())),
    };
    log.check("inactive listing", listing);

    // 4. Copy to a connected screen with the same pixel size but another scale (exact copy).
    let grid = GridTransfer::from_layout(&source, saved_name);
    let copy_step = plan_import(&grid, &connected_key, "Selftest Monitor B", &usable, None)
        .map_err(|e| e.to_string())
        .and_then(|plan| {
            if plan.adjusted || plan.layout.zones != source.zones {
                return Err("zones changed on an exact copy".into());
            }
            UndoGrid::apply(&mut lib, plan.layout).map_err(|e| e.to_string())?;
            lib = save_and_reload(&dir, &lib)?;
            match lib.active_layout(&connected_key) {
                Some(l) if l.zones == source.zones => {
                    Ok("exact copy active on a 100 % screen (source 150 %)".into())
                }
                _ => Err("copied grid is not active after reload".into()),
            }
        });
    log.check("copy to same pixel size", copy_step);

    // 5. JSON through the real clipboard.
    let owner_spec = WindowSpec {
        class_name: "NewborgWinUtils.SelfTestClipboard",
        message_only: true,
        ..Default::default()
    };
    let owner = create_window(&owner_spec, Rc::new(ClipboardOwner)).unwrap_or(Hwnd::NULL);
    let previous = clipboard::get_text(owner, gridtransfer::MAX_BYTES + 1).ok().flatten();
    let json = grid.encode();
    let clip_step = clipboard::set_text(owner, &json)
        .and_then(|()| clipboard::get_text(owner, gridtransfer::MAX_BYTES + 1))
        .and_then(|text| {
            let text = text.ok_or("the clipboard has no text after set_text")?;
            if text != json {
                return Err(format!("text differs ({} vs {} bytes)", text.len(), json.len()));
            }
            let back = gridtransfer::decode(&text).map_err(|e| e.to_string())?;
            if back != grid {
                return Err("the decoded grid differs".into());
            }
            Ok(format!("{} bytes round-tripped and decoded", json.len()))
        });
    let clip_ok = log.check("clipboard round trip", clip_step);
    if let Some(prev) = previous {
        let _ = clipboard::set_text(owner, &prev);
    }
    if !owner.is_null() {
        destroy(owner);
    }

    // 6. Paste onto a screen with a smaller work area (proportional scaling), then undo.
    let small_usable = PixelRect::new(0, 0, 3840, 2000);
    let paste_step = (if clip_ok { gridtransfer::decode(&json).ok() } else { None })
        .ok_or_else(|| "no decoded grid from the clipboard step".to_string())
        .and_then(|g| {
            let plan = plan_import(&g, &small_key, "Selftest Monitor C", &small_usable, None)
                .map_err(|e| e.to_string())?;
            if !plan.adjusted {
                return Err("the plan was not adjusted for the smaller work area".into());
            }
            plan.layout.validate(1).map_err(|e| e.to_string())?;
            let z = &plan.layout.zones;
            if z.iter().any(|z| z.rect.max_y() != small_usable.max_y())
                || z[0].rect.max_x() != z[1].rect.min_x()
            {
                return Err(format!("unexpected scaled zones {z:?}"));
            }
            let undo = UndoGrid::apply(&mut lib, plan.layout).map_err(|e| e.to_string())?;
            lib = save_and_reload(&dir, &lib)?;
            if lib.active_layout(&small_key).is_none() {
                return Err("the pasted grid is not active".into());
            }
            if !undo.undo(&mut lib) {
                return Err("undo found nothing to undo".into());
            }
            lib = save_and_reload(&dir, &lib)?;
            if lib.layout(undo.added).is_some()
                || lib.active_layout(&small_key).is_some()
                || undo.undo(&mut lib)
            {
                return Err("undo did not restore “no grid”".into());
            }
            Ok("scaled to the 2000 px work area, applied, undone back to no grid".into())
        });
    log.check("paste with smaller work area + undo", paste_step);

    // 7. A different pixel size is refused with the spec text.
    let qhd = DisplayLayoutKey::for_monitor(7, 8, 2560, 1440, 100, 0, "");
    let expected = "This grid is for a 3840 × 2160 px screen, but “Selftest QHD” is 2560 × 1440 px.";
    let refuse = match plan_import(&grid, &qhd, "Selftest QHD", &PixelRect::new(0, 0, 2560, 1392), None) {
        Err(e) if e.to_string().starts_with(expected) => Ok("refused with the spec text".to_string()),
        other => Err(format!("unexpected {other:?}")),
    };
    log.check("pixel mismatch refused", refuse);

    let summary = if log.passed { "PASS gridtransfer selftest" } else { "FAIL gridtransfer selftest" };
    println!("{summary}");
    log.lines.push(summary.to_string());
    let _ = std::fs::write(dir.join("gridtransfer-selftest.txt"), log.lines.join("\n") + "\n");
    exit_code(log.passed)
}
