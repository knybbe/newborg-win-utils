#![windows_subsystem = "windows"]

#[cfg(windows)]
mod data;
#[cfg(windows)]
mod ui;

#[cfg(windows)]
fn main() {
    use newborg_platform::Hwnd;
    use newborg_platform::com::ComGuard;
    use newborg_platform::dialogs;
    use newborg_platform::process::{InstanceCheck, ensure_per_monitor_v2, single_instance_settings};

    ensure_per_monitor_v2();

    let _instance = match single_instance_settings() {
        InstanceCheck::First(guard) => guard,
        InstanceCheck::AlreadyRunning { .. } => return,
    };

    let _com = ComGuard::init_sta().ok();

    if let Err(err) = windows_reactor::App::run_component::<ui::SettingsApp>(()) {
        dialogs::message_box_info(
            Hwnd::NULL,
            "Newborg Win Utils Settings",
            &format!(
                "Settings requires the Microsoft Windows App Runtime 2 (2.4 or later) framework package.\n\n\
                 The Newborg Win Utils tray app continues to work normally without Settings.\n\n\
                 Details: {err}"
            ),
        );
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("Newborg Win Utils Settings runs on Windows only.");
}
