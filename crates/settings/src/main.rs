#![windows_subsystem = "windows"]

#[cfg(windows)]
mod data;
#[cfg(windows)]
mod flyout;
#[cfg(windows)]
mod ui;

#[cfg(windows)]
fn main() {
    use newborg_core::flyout::SettingsLaunchArgs;
    use newborg_platform::Hwnd;
    use newborg_platform::com::ComGuard;
    use newborg_platform::dialogs;
    use newborg_platform::process::{
        InstanceCheck, ensure_per_monitor_v2, single_instance_flyout, single_instance_settings,
    };
    use std::time::Instant;

    let start = Instant::now();
    ensure_per_monitor_v2();
    newborg_platform::diagnostics::install_crash_handler(
        &newborg_platform::paths::reports_dir(),
        "newborg-settings",
    );
    newborg_platform::diagnostics::install_panic_hook("newborg-settings", false);

    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let launch = SettingsLaunchArgs::parse(&raw_args);

    if launch.flyout {
        let _instance = match single_instance_flyout() {
            InstanceCheck::First(guard) => guard,
            InstanceCheck::AlreadyRunning { .. } => return,
        };
        let _com = ComGuard::init_sta().ok();
        let init = flyout::FlyoutInit {
            icon_rect: launch.icon_rect,
            target_hwnd: launch.target_hwnd,
            theme: launch.theme,
            start,
        };
        if let Err(err) = windows_reactor::App::run_component::<flyout::FlyoutApp>(init) {
            data::log_flyout_line(&format!("flyout failed to start: {err}"));
        }
        return;
    }

    let _instance = match single_instance_settings() {
        InstanceCheck::First(guard) => guard,
        InstanceCheck::AlreadyRunning { .. } => return,
    };

    let _com = ComGuard::init_sta().ok();

    let init = ui::SettingsInit {
        page: launch.page.as_deref().map(ui::Page::from_tag).unwrap_or(ui::Page::General),
        theme: launch.theme,
    };

    if let Err(err) = windows_reactor::App::run_component::<ui::SettingsApp>(init) {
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
