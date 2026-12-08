//! Developer CLI subcommands (#54–#56) that run before the single-instance check and attach
//! to the parent console for terminal output.

use newborg_core::diagnostics::{compute_perf_report, format_caps2ctrl_status, format_window_dump};
use newborg_core::dialog_layout::{parse_dialog_dpi_override, DevDialog, DIALOG_DPI_ENV};
use newborg_core::duo::Arrangement;
use newborg_core::editor_session::{DISCARD_BUTTON, DISCARD_TEXT, DISCARD_TITLE, KEEP_EDITING_BUTTON};
use newborg_core::geometry::PixelRect;
use newborg_core::ipc::TrayCommand;
use newborg_platform::diagnostics::{attach_parent_console, find_tray_pid, sample_process_perf};
use newborg_platform::keyboard::{read_scancode_map, RegError, ScancodeMapLocation};
use newborg_platform::{dialogs, ipc, process, winpos, Hwnd};
use std::path::Path;
use std::time::{Duration, Instant};

/// `newborg-win-utils.exe --caps2ctrl status`: read-only status (no elevation), printing
/// `CAPS2CTRL_ENTRY` / `CAPS2CTRL_STATUS` lines like the Mac CLI (#54).
pub fn run_caps2ctrl_status() -> i32 {
    attach_parent_console();
    let loc = ScancodeMapLocation::current();
    let path = loc.display_path();
    match read_scancode_map(&loc) {
        Ok(raw) => {
            let (lines, code) = format_caps2ctrl_status(raw.as_deref(), &path);
            for line in lines {
                println!("{line}");
            }
            code
        }
        Err(RegError::WrongType(t)) => {
            println!(
                "CAPS2CTRL_STATUS on=false state=unrecognised entries=0 isOn=false path={path:?} error=\"wrong registry type {t}\""
            );
            2
        }
        Err(e) => {
            eprintln!("caps2ctrl: reading {path} failed: {e}");
            println!("CAPS2CTRL_STATUS on=false state=unreadable entries=0 isOn=false path={path:?}");
            1
        }
    }
}

/// `newborg-win-utils.exe --perf-probe [seconds]`: samples `GetProcessTimes` and
/// `GetProcessMemoryInfo` of the running tray over `window_secs` and prints JSON (#55).
pub fn run_perf_probe(window_secs: f64) -> i32 {
    attach_parent_console();
    let Some(pid) = find_tray_pid() else {
        eprintln!("perf-probe: tray process is not running");
        return 1;
    };
    let start = match sample_process_perf(pid) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("perf-probe: {e}");
            return 1;
        }
    };
    let t0 = Instant::now();
    if window_secs > 0.0 {
        std::thread::sleep(Duration::from_secs_f64(window_secs));
    }
    let elapsed = t0.elapsed().as_secs_f64();
    let end = match sample_process_perf(pid) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("perf-probe: {e}");
            return 1;
        }
    };
    let report = compute_perf_report(pid, start, end, elapsed, window_secs);
    match serde_json::to_string_pretty(&report) {
        Ok(json) => {
            println!("{json}");
            0
        }
        Err(e) => {
            eprintln!("perf-probe: json encode failed: {e}");
            1
        }
    }
}

/// Debug builds, or release builds with `--features dev-tools`. Only these trays honour
/// developer-only IPC commands ([`TrayCommand::is_dev_only`]).
pub const DEV_BUILD: bool = cfg!(any(debug_assertions, feature = "dev-tools"));

/// `newborg-win-utils.exe --simulate-hang <seconds>`: asks the running tray via IPC to block
/// its UI thread so the hang watchdog can be verified end to end (dev builds only, #55).
pub fn run_simulate_hang(millis: u32) -> i32 {
    attach_parent_console();
    if !DEV_BUILD {
        eprintln!("simulate-hang: only available in dev builds (debug, or built with --features dev-tools)");
        return 2;
    }
    match ipc::send_tray_command(&TrayCommand::SimulateHang { millis }) {
        Ok(()) => {
            println!("HANG_SIM requested tray UI block for {:.1} s", f64::from(millis) / 1_000.0);
            0
        }
        Err(e) => {
            eprintln!("simulate-hang: {e}");
            1
        }
    }
}

/// `newborg-win-utils.exe --dump-windows [path]`: dumps all top-level windows from `EnumWindows`
/// (class, rect, DWM frame, cloaked, elevated, snappable reason) (#56).
pub fn run_dump_windows(out_path: Option<&Path>) -> i32 {
    attach_parent_console();
    let entries = winpos::dump_all_windows();
    let fg = winpos::foreground_window().as_u64();
    let self_elevated = process::self_is_elevated();
    let report = format_window_dump(&entries, fg, self_elevated);
    if let Some(path) = out_path {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = std::fs::create_dir_all(parent);
            }
        }
        if let Err(e) = std::fs::write(path, report.as_bytes()) {
            eprintln!("dump-windows: failed to write {}: {e}", path.display());
            return 1;
        }
        println!("Wrote {} windows to {}", entries.len(), path.display());
    } else {
        print!("{report}");
    }
    0
}

/// `newborg-win-utils.exe --show-dialog <keep|custom|discard|zonerect>` (hidden, dev only):
/// opens one native dialog standalone with sample values so it can be screenshotted at
/// different DPIs and in light/dark mode. Nothing is applied, saved or sent to the tray; the
/// choice is only printed. `NEWBORG_DIALOG_DPI=<dpi>` (e.g. 96/144/192) lays the dialog out at
/// that DPI instead of the monitor's; it is read only here.
pub fn run_show_dialog(kind: Result<DevDialog, String>) -> i32 {
    attach_parent_console();
    let kind = match kind {
        Ok(k) => k,
        Err(usage) => {
            eprintln!("show-dialog: {usage}");
            return 2;
        }
    };
    let raw_dpi = std::env::var(DIALOG_DPI_ENV).ok();
    match parse_dialog_dpi_override(raw_dpi.as_deref()) {
        Ok(dpi) => {
            if let Some(dpi) = dpi {
                println!("SHOW_DIALOG layout DPI {dpi} ({DIALOG_DPI_ENV})");
            }
            dialogs::set_dev_layout_dpi(dpi);
        }
        Err(e) => {
            eprintln!("show-dialog: {e}");
            return 2;
        }
    }
    let outcome = match kind {
        DevDialog::Keep => {
            format!("{:?}", dialogs::show_keep_revert_dialog(Arrangement::TopStrip.title(), || {}))
        }
        DevDialog::Custom => format!("{:?}", dialogs::custom_size_dialog(Hwnd::NULL, (1280, 720))),
        DevDialog::Discard => {
            let discard = dialogs::confirm_discard(
                Hwnd::NULL,
                DISCARD_TITLE,
                DISCARD_TEXT,
                DISCARD_BUTTON,
                KEEP_EDITING_BUTTON,
            );
            format!("discard={discard}")
        }
        DevDialog::ZoneRect => {
            format!("{:?}", dialogs::edit_zone_rect_dialog(Hwnd::NULL, PixelRect::new(0, 0, 960, 540)))
        }
    };
    println!("SHOW_DIALOG {} -> {outcome} (nothing applied)", kind.name());
    0
}
