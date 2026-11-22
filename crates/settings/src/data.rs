//! Settings data bridge: reads/writes `newborg-core` stores on disk and notifies the tray
//! process via `WM_COPYDATA` (`NewborgWinUtils.Tray`).

use newborg_core::conflicts::{FancyZonesConflict, FancyZonesInfo, fancyzones_conflict};
use newborg_core::display::MonitorInfo;
use newborg_core::duo::{Arrangement, CombinationKey, DisplayProfiles, DuoConnection};
use newborg_core::hotkeys::HotkeyAction;
use newborg_core::ipc::{StartupView, TrayCommand};
use newborg_core::layout::LayoutDocument;
use newborg_core::library::LayoutLibrary;
use newborg_core::settings::AppSettings;
use newborg_core::store::{JsonFileStore, Persisted, StdFs};
use newborg_platform::displayconfig::DisplayConfig;
use newborg_platform::{conflicts, ipc, monitors, paths, process, startup, theme};

#[derive(Clone, Debug)]
pub struct DisplayRow {
    pub device: String,
    pub name: String,
    pub size_label: String,
    pub is_primary: bool,
    pub layout_summary: String,
    pub copy_targets: Vec<(String, String)>, // (device, name)
}

#[derive(Clone, Debug)]
pub struct DuoSummary {
    pub available: bool,
    pub reason: Option<String>,
    pub upper: Option<String>,
    pub lower: Option<String>,
    pub remembered: Option<Arrangement>,
}

pub struct SettingsModel {
    pub settings: Persisted<AppSettings>,
    pub layouts: Persisted<LayoutDocument>,
    pub profiles: Persisted<DisplayProfiles>,
    pub library: LayoutLibrary,
    pub monitors: Vec<MonitorInfo>,
    pub display_rows: Vec<DisplayRow>,
    pub duo: DuoSummary,
    pub startup: StartupView,
    pub packaged: bool,
    pub system_light: bool,
    pub tray_running: bool,
    pub notice: Option<(String, bool)>,
    /// PowerToys FancyZones, if running. Detected when the window opens and whenever the Snap
    /// page is shown (never polled); the warning itself is derived from this and the current
    /// modifier, so it updates as soon as the modifier changes.
    pub fancyzones: Option<FancyZonesInfo>,
}

impl SettingsModel {
    pub fn load() -> Self {
        let dir = paths::local_state_dir();
        let settings_store = JsonFileStore::new(dir.join("settings.json"), StdFs);
        let layouts_store = JsonFileStore::new(dir.join("layouts.json"), StdFs)
            .with_decoder(|b| LayoutDocument::decode(b).map_err(|e| e.to_string()));
        let profiles_store = JsonFileStore::new(dir.join("display-profiles.json"), StdFs);

        let mut settings = Persisted::load(settings_store, AppSettings::default);
        settings.value = settings.value.clone().sanitized();
        let layouts = Persisted::load(layouts_store, LayoutDocument::default);
        let profiles = Persisted::load(profiles_store, DisplayProfiles::default);
        let library = LayoutLibrary::new(layouts.value.clone());

        let mut model = SettingsModel {
            settings,
            layouts,
            profiles,
            library,
            monitors: Vec::new(),
            display_rows: Vec::new(),
            duo: DuoSummary { available: false, reason: None, upper: None, lower: None, remembered: None },
            startup: startup::query(),
            packaged: process::is_packaged(),
            system_light: theme::is_app_light_theme(),
            tray_running: ipc::find_tray_ipc_window().is_some(),
            notice: None,
            fancyzones: conflicts::fancyzones(),
        };
        model.refresh_hardware();
        model
    }

    /// Re-detects other snapping tools (read-only, one process snapshot).
    pub fn refresh_conflicts(&mut self) {
        self.fancyzones = conflicts::fancyzones();
    }

    /// The FancyZones conflict for the current settings, if any.
    pub fn fancyzones_conflict(&self) -> Option<FancyZonesConflict> {
        let snap = &self.settings.value.snap;
        fancyzones_conflict(self.fancyzones, snap.enabled, snap.modifier)
    }

    pub fn refresh_hardware(&mut self) {
        self.monitors = monitors::enumerate();
        self.startup = startup::query();
        self.system_light = theme::is_app_light_theme();
        self.tray_running = ipc::find_tray_ipc_window().is_some();

        // Reload layouts in case the tray editor just saved a layout.
        let dir = paths::local_state_dir();
        let layouts_store = JsonFileStore::new(dir.join("layouts.json"), StdFs)
            .with_decoder(|b| LayoutDocument::decode(b).map_err(|e| e.to_string()));
        self.layouts = Persisted::load(layouts_store, LayoutDocument::default);
        self.library = LayoutLibrary::new(self.layouts.value.clone());

        let mut rows = Vec::with_capacity(self.monitors.len());
        for m in &self.monitors {
            let active = self.library.active_layout(&m.key);
            let layout_summary = match active {
                Some(l) => format!("{} ({} zones)", l.name, l.zones.len()),
                None => "Default (created on first snap)".into(),
            };
            let copy_targets: Vec<(String, String)> = self
                .monitors
                .iter()
                .filter(|other| {
                    other.device != m.device && other.key != m.key && m.key.is_copy_compatible(&other.key)
                })
                .map(|other| (other.device.clone(), other.name.clone()))
                .collect();
            rows.push(DisplayRow {
                device: m.device.clone(),
                name: m.name.clone(),
                size_label: m.key.size_label(),
                is_primary: m.is_primary,
                layout_summary,
                copy_targets,
            });
        }
        self.display_rows = rows;

        self.duo = Self::build_duo_summary(&self.profiles.value, self.settings.value.displays.enabled);
    }

    fn build_duo_summary(profiles: &DisplayProfiles, enabled: bool) -> DuoSummary {
        if !enabled {
            return DuoSummary {
                available: false,
                reason: Some("Displays presets are turned off.".into()),
                upper: None,
                lower: None,
                remembered: None,
            };
        }
        let Ok(cfg) = DisplayConfig::query() else {
            return DuoSummary {
                available: false,
                reason: Some("Could not read display configuration from Windows.".into()),
                upper: None,
                lower: None,
                remembered: None,
            };
        };
        let endpoints = cfg.endpoints();
        let combo = CombinationKey::new(&endpoints).to_string();
        let remembered = profiles.last_confirmed.get(&combo).copied();
        let enrollment =
            profiles.enrollment.clone().or_else(|| DuoConnection::propose_enrollment(&endpoints));
        match DuoConnection::resolve(&endpoints, enrollment.as_ref()) {
            DuoConnection::Both(u, l) => DuoSummary {
                available: true,
                reason: None,
                upper: Some(u.name),
                lower: Some(l.name),
                remembered,
            },
            DuoConnection::Ambiguous => DuoSummary {
                available: false,
                reason: Some("Two extra displays have identical unidentifiable descriptors.".into()),
                upper: None,
                lower: None,
                remembered,
            },
            _ => DuoSummary {
                available: false,
                reason: Some(
                    "Connect two extra displays alongside your main display to enable Duo presets.".into(),
                ),
                upper: None,
                lower: None,
                remembered,
            },
        }
    }

    pub fn save_and_notify(&mut self, mutate: impl FnOnce(&mut AppSettings)) {
        match self.settings.update(|s| {
            mutate(s);
            *s = s.clone().sanitized();
        }) {
            Ok(_) => {
                self.notify_tray(&TrayCommand::Reload);
            }
            Err(e) => {
                self.notice = Some((format!("Could not save settings: {e}"), true));
            }
        }
    }

    pub fn notify_tray(&mut self, cmd: &TrayCommand) {
        match ipc::send_tray_command(cmd) {
            Ok(()) => {
                self.tray_running = true;
            }
            Err(e) => {
                self.tray_running = false;
                if !matches!(cmd, TrayCommand::Reload) {
                    self.notice = Some((
                        format!("Tray app is not running ({e}). Start Newborg Win Utils first."),
                        true,
                    ));
                }
            }
        }
    }

    pub fn set_hotkey_enabled(&mut self, action: HotkeyAction, enabled: bool) {
        self.save_and_notify(|s| {
            s.hotkeys.insert(action, enabled);
        });
    }

    pub fn toggle_startup(&mut self, enabled: bool) {
        match startup::set_enabled(enabled) {
            Ok(view) => {
                let is_on = view.enabled;
                self.startup = view;
                if enabled && !is_on {
                    self.notice = Some((
                        "Start at login is disabled in Windows Settings or Task Manager.".into(),
                        true,
                    ));
                }
            }
            Err(e) => {
                self.notice = Some((e, true));
            }
        }
    }

    pub fn open_logs(&mut self) {
        if let Err(e) = paths::open_folder(&paths::logs_dir()) {
            self.notice = Some((format!("Could not open logs folder: {e}"), true));
        }
    }

    pub fn open_screenshots(&mut self) {
        if let Err(e) = paths::open_folder(&paths::screenshots_dir()) {
            self.notice = Some((format!("Could not open screenshots folder: {e}"), true));
        }
    }

    pub fn copy_layout(&mut self, from_device: &str, to_device: &str) {
        let src = self.monitors.iter().find(|m| m.device == from_device).cloned();
        let dst = self.monitors.iter().find(|m| m.device == to_device).cloned();
        if let (Some(src), Some(dst)) = (src, dst) {
            let (layout_opt, created) = self.library.ensure_layout(&src.key, src.usable_local());
            if let Some(layout) = layout_opt {
                match self.library.copy_and_activate(layout.id, &dst.key, Some(dst.usable_local())) {
                    Ok(_) => {
                        let doc = self.library.document.clone();
                        let _ = self.layouts.update(|d| *d = doc);
                        self.notify_tray(&TrayCommand::Reload);
                        self.refresh_hardware();
                        self.notice =
                            Some((format!("Copied layout from {} to {}.", src.name, dst.name), false));
                    }
                    Err(e) => {
                        if created {
                            self.library.remove(layout.id);
                        }
                        self.notice = Some((e.to_string(), true));
                    }
                }
            }
        }
    }

    pub fn reset_layout(&mut self, device: &str) {
        self.notify_tray(&TrayCommand::ResetLayout { device: device.to_string() });
        self.refresh_hardware();
        self.notice = Some(("Layout reset to default.".into(), false));
    }

    pub fn repair_stores(&mut self) {
        let _ = self.settings.repair();
        let _ = self.layouts.repair();
        let _ = self.profiles.repair();
        self.notify_tray(&TrayCommand::RepairStores);
        self.notice = Some(("Configuration files repaired.".into(), false));
    }

    pub fn store_error(&self) -> Option<String> {
        self.settings
            .load_error()
            .or_else(|| self.layouts.load_error())
            .or_else(|| self.profiles.load_error())
            .map(str::to_string)
    }
}
