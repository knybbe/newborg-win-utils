#![cfg_attr(not(test), windows_subsystem = "windows")]

#[cfg(windows)]
mod caps2ctrl;
#[cfg(windows)]
mod cli;
#[cfg(windows)]
mod controller;
#[cfg(windows)]
mod displays;
#[cfg(windows)]
mod editor;
#[cfg(windows)]
mod logging;
#[cfg(windows)]
mod overlay;
#[cfg(windows)]
mod screenshot;
#[cfg(windows)]
mod selftest;
#[cfg(windows)]
mod snap;
#[cfg(windows)]
mod state;
#[cfg(windows)]
mod window_menu;

#[cfg(windows)]
fn main() {
    use newborg_platform::com::ComGuard;
    use newborg_platform::messages::WM_NB_OPEN_SETTINGS;
    use newborg_platform::process::{ensure_per_monitor_v2, single_instance, InstanceCheck};
    use std::path::PathBuf;

    ensure_per_monitor_v2();
    logging::init();

    let args: Vec<String> = std::env::args().skip(1).collect();
    // Developer CLI flags that run before the single-instance check (no tray, no UI).
    if newborg_core::diagnostics::is_caps2ctrl_status_arg(&args) {
        std::process::exit(cli::run_caps2ctrl_status());
    }
    // Elevated Caps2Ctrl helper (launched by Settings with "runas"): registry only, no COM,
    // no window, no single-instance check.
    match newborg_core::keymap::HelperRequest::parse(&args) {
        Ok(None) => {}
        Ok(Some(req)) => std::process::exit(caps2ctrl::run(Ok(req))),
        Err(e) => std::process::exit(caps2ctrl::run(Err(e))),
    }
    if let Some(secs) = newborg_core::diagnostics::parse_perf_probe_arg(&args) {
        std::process::exit(cli::run_perf_probe(secs));
    }
    if let Some(millis) = newborg_core::diagnostics::parse_simulate_hang_arg(&args) {
        std::process::exit(cli::run_simulate_hang(millis));
    }
    if let Some(out_path) = newborg_core::diagnostics::parse_dump_windows_arg(&args) {
        std::process::exit(cli::run_dump_windows(out_path.as_deref()));
    }
    // Hidden dev flag: one native dialog standalone with sample values (screenshots at any DPI).
    if let Some(kind) = newborg_core::dialog_layout::parse_show_dialog_arg(&args) {
        std::process::exit(cli::run_show_dialog(kind));
    }

    let _com = match ComGuard::init_sta() {
        Ok(g) => Some(g),
        Err(e) => {
            log::warn!("{e}");
            None
        }
    };

    if args.iter().any(|a| a == "--selftest-gridtransfer") {
        std::process::exit(selftest::run_gridtransfer_selftest());
    }
    if let Some(pos) = args.iter().position(|a| a == "--selftest") {
        let out = args
            .get(pos + 1)
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("wu-selftest.json"));
        let code = selftest::run_snap_selftest(&out);
        std::process::exit(code);
    }
    if let Some(pos) = args.iter().position(|a| a == "--selftest-zones") {
        let out = args
            .get(pos + 1)
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("wu-selftest-zones.json"));
        let code = selftest::run_zones_selftest(&out);
        std::process::exit(code);
    }
    if let Some(pos) = args.iter().position(|a| a == "--selftest-shot") {
        let out = args
            .get(pos + 1)
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("wu-selftest-shot.json"));
        let code = selftest::run_shot_selftest(&out);
        std::process::exit(code);
    }

    let _instance = match single_instance(WM_NB_OPEN_SETTINGS) {
        InstanceCheck::First(guard) => guard,
        InstanceCheck::AlreadyRunning { notified } => {
            log::info!("second instance detected (notified existing: {notified}); exiting");
            return;
        }
    };

    let code = controller::run_tray_app();
    std::process::exit(code);
}

#[cfg(not(windows))]
fn main() {
    eprintln!("Newborg Win Utils runs on Windows only.");
}
