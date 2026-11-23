//! Settings data bridge: reads/writes `newborg-core` stores on disk and notifies the tray
//! process via `WM_COPYDATA` (`NewborgWinUtils.Tray`).

use newborg_core::conflicts::{FancyZonesConflict, FancyZonesInfo, fancyzones_conflict};
use newborg_core::display::MonitorInfo;
use newborg_core::duo::{Arrangement, CombinationKey, DisplayProfiles, DuoConnection};
use newborg_core::hotkeys::HotkeyAction;
use newborg_core::ipc::{StartupView, TrayCommand};
use newborg_core::keymap::{
    self, Caps2CtrlState, HelperExit, HelperRequest, backup_file_name, backup_json, caps2ctrl_state_of,
};
use newborg_core::layout::LayoutDocument;
use newborg_core::library::LayoutLibrary;
use newborg_core::settings::AppSettings;
use newborg_core::store::{JsonFileStore, Persisted, StdFs};
use newborg_platform::displayconfig::DisplayConfig;
use newborg_platform::keyboard::{
    ElevatedOutcome, ScancodeMapLocation, read_scancode_map, run_elevated_and_wait, sign_out,
};
use newborg_platform::{Hwnd, conflicts, ipc, monitors, paths, process, startup, theme};
use std::path::PathBuf;
use std::time::Duration;

/// Caps2Ctrl as read from the registry (the source of truth).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CapsView {
    Off,
    On,
    /// Caps Lock already does something else (the `Scancode Map` entry).
    Elsewhere(u32),
    /// The value is in a format we don't recognise: never changed by us.
    Unrecognised,
    /// The value could not be read at all.
    Unreadable(String),
}

/// Outcome of the last Caps2Ctrl change, shown under the toggle until dismissed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CapsNotice {
    /// Changed; takes effect after sign-out/restart. `on` = the new state.
    Restart {
        on: bool,
    },
    /// The UAC prompt was declined or timed out.
    Cancelled,
    Failed(String),
}

/// Everything the worker thread needs to run the helper (all `Send`).
#[derive(Clone, Debug)]
pub struct CapsJob {
    pub enable: bool,
    /// Caps Lock mapping that enabling will replace (remembered on success).
    pub replaced: Option<u32>,
    exe: PathBuf,
    args: String,
    owner: Hwnd,
}

/// What came back from the worker.
#[derive(Clone, Debug)]
pub struct CapsDone {
    pub enable: bool,
    pub replaced: Option<u32>,
    pub result: Result<ElevatedOutcome, String>,
}

/// The helper normally finishes in well under a second; this only bounds a hung helper. The UAC
/// prompt itself is not included (ShellExecuteExW returns once consent is given).
const HELPER_TIMEOUT: Duration = Duration::from_secs(30);

pub const CAPS_UNRECOGNISED: &str =
    "Windows' key remapping setting is in a format Newborg doesn't recognise, so Newborg won't change it.";

impl CapsJob {
    /// Runs on a worker thread: launches the helper elevated and waits. Blocking is fine here.
    pub fn run(self) -> CapsDone {
        let job = self.clone();
        let result = std::panic::catch_unwind(move || {
            // ShellExecuteEx may use Shell extensions; initialise COM on this worker thread.
            let _com = newborg_platform::com::ComGuard::init_sta().ok();
            run_elevated_and_wait(job.owner, &job.exe, &job.args, HELPER_TIMEOUT)
        })
        .unwrap_or_else(|_| Err("the helper launch failed unexpectedly".into()));
        CapsDone { enable: self.enable, replaced: self.replaced, result }
    }
}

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
    /// Caps2Ctrl state from the registry; read when the window opens and whenever the General
    /// page is shown (never polled, never in the tray).
    pub caps: CapsView,
    /// `Some(target)` while the elevated helper runs.
    pub caps_busy: Option<bool>,
    pub caps_notice: Option<CapsNotice>,
    /// Bumped when a toggle is refused before launching anything, so the switch is rebuilt from
    /// the registry state instead of staying where the user flicked it.
    pub caps_epoch: u32,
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
            caps: CapsView::Off,
            caps_busy: None,
            caps_notice: None,
            caps_epoch: 0,
        };
        model.refresh_keyboard();
        model.refresh_hardware();
        model
    }

    /// Re-detects other snapping tools (read-only, one process snapshot).
    pub fn refresh_conflicts(&mut self) {
        self.fancyzones = conflicts::fancyzones();
    }

    /// Re-reads the `Scancode Map` value (one registry read). Skipped while the helper runs.
    pub fn refresh_keyboard(&mut self) {
        if self.caps_busy.is_some() {
            return;
        }
        let loc = ScancodeMapLocation::current();
        self.caps = match read_scancode_map(&loc) {
            Ok(value) => match caps2ctrl_state_of(value.as_deref()) {
                Ok(Caps2CtrlState::Off) => CapsView::Off,
                Ok(Caps2CtrlState::On) => CapsView::On,
                Ok(Caps2CtrlState::CapsMappedElsewhere(e)) => CapsView::Elsewhere(e),
                Err(e) => {
                    log::warn!("caps2ctrl: unrecognised Scancode Map: {e}");
                    CapsView::Unrecognised
                }
            },
            Err(newborg_platform::keyboard::RegError::WrongType(t)) => {
                log::warn!("caps2ctrl: Scancode Map has registry type {t}");
                CapsView::Unrecognised
            }
            Err(e) => CapsView::Unreadable(e.to_string()),
        };
    }

    fn refuse_caps(&mut self, message: String) -> Option<CapsJob> {
        self.caps_notice = Some(CapsNotice::Failed(message));
        self.caps_epoch = self.caps_epoch.wrapping_add(1);
        None
    }

    /// First half of a Caps2Ctrl change (UI thread): re-reads the value, refuses what we would not
    /// change, writes the backup and returns the job for the worker thread. `None` = nothing to
    /// launch (the reason, if any, is in `caps_notice`).
    pub fn begin_caps2ctrl(&mut self, enable: bool) -> Option<CapsJob> {
        if self.caps_busy.is_some() {
            return None;
        }
        self.refresh_keyboard();
        let already = match self.caps {
            CapsView::On => enable,
            CapsView::Off | CapsView::Elsewhere(_) => !enable,
            CapsView::Unrecognised => return self.refuse_caps(CAPS_UNRECOGNISED.into()),
            CapsView::Unreadable(ref e) => {
                let msg = format!("Couldn't read Windows' key remapping setting ({e}). Nothing changed.");
                return self.refuse_caps(msg);
            }
        };
        if already {
            // Echo of a programmatic change, or the registry already says so: nothing to do.
            self.caps_epoch = self.caps_epoch.wrapping_add(1);
            return None;
        }

        // Read again for the backup and the plan (the helper re-reads and decides on its own).
        let loc = ScancodeMapLocation::current();
        let current = match read_scancode_map(&loc) {
            Ok(v) => v,
            Err(e) => {
                return self.refuse_caps(format!(
                    "Couldn't read Windows' key remapping setting ({e}). Nothing changed."
                ));
            }
        };
        let plan = if enable {
            keymap::enable_caps2ctrl(current.as_deref())
        } else {
            keymap::disable_caps2ctrl(
                current.as_deref(),
                self.settings.value.keyboard.caps2ctrl_previous_caps,
            )
        };
        let Ok(plan) = plan else {
            self.caps = CapsView::Unrecognised;
            return self.refuse_caps(CAPS_UNRECOGNISED.into());
        };
        if !plan.changed {
            self.caps_epoch = self.caps_epoch.wrapping_add(1);
            return None;
        }
        if let Err(e) = write_scancode_backup(&loc, current.as_deref()) {
            return self.refuse_caps(format!(
                "Couldn't save a backup of the current setting ({e}). Nothing changed."
            ));
        }
        let Some(exe) = paths::exe_dir().map(|d| d.join("newborg-win-utils.exe")).filter(|p| p.exists())
        else {
            return self.refuse_caps(
                "Couldn't find newborg-win-utils.exe next to Settings. Nothing changed.".into(),
            );
        };
        let previous = if enable { None } else { self.settings.value.keyboard.caps2ctrl_previous_caps };
        let args = HelperRequest { enable, previous }.to_args();
        self.caps_busy = Some(enable);
        self.caps_notice = None;
        Some(CapsJob {
            enable,
            replaced: plan.replaced_caps_entry,
            exe,
            args,
            owner: process::find_settings_window().unwrap_or(Hwnd::NULL),
        })
    }

    /// Second half (UI thread): re-reads the registry and reports. Never retries.
    pub fn finish_caps2ctrl(&mut self, done: CapsDone) {
        self.caps_busy = None;
        self.refresh_keyboard();
        let reached = match self.caps {
            CapsView::On => done.enable,
            CapsView::Off | CapsView::Elsewhere(_) => !done.enable,
            _ => false,
        };
        log::info!("caps2ctrl: helper result {:?}, state now {:?}", done.result, self.caps);
        self.caps_notice = Some(match done.result {
            Ok(ElevatedOutcome::Cancelled) => CapsNotice::Cancelled,
            Ok(ElevatedOutcome::Exited(code)) => match HelperExit::from_code(code) {
                HelperExit::Ok if reached => {
                    self.remember_previous_caps(done.enable, done.replaced);
                    CapsNotice::Restart { on: done.enable }
                }
                HelperExit::Ok => CapsNotice::Failed(
                    "Windows reports a different setting than expected. The toggle above shows the current state.".into(),
                ),
                HelperExit::Malformed => CapsNotice::Failed(CAPS_UNRECOGNISED.into()),
                HelperExit::AccessDenied => {
                    CapsNotice::Failed("Windows didn't allow the change. Nothing changed.".into())
                }
                HelperExit::VerifyFailed => CapsNotice::Failed(
                    "Windows didn't keep the change. Details are in the diagnostic logs.".into(),
                ),
                HelperExit::Other => CapsNotice::Failed(format!(
                    "Couldn't change Caps2Ctrl (code {code}). Details are in the diagnostic logs."
                )),
            },
            Ok(ElevatedOutcome::TimedOut) => CapsNotice::Failed(
                "The change is taking longer than expected. Open this page again in a moment to see the result."
                    .into(),
            ),
            Err(e) => CapsNotice::Failed(format!("Couldn't ask Windows for administrator permission ({e}).")),
        });
    }

    /// Turning on remembers the Caps Lock mapping it replaced (or that there was none, so a stale
    /// one is never brought back); turning off forgets it (it has been put back).
    fn remember_previous_caps(&mut self, enabled: bool, replaced: Option<u32>) {
        let previous = if enabled { replaced } else { None };
        if self.settings.value.keyboard.caps2ctrl_previous_caps == previous {
            return;
        }
        // The tray saves its in-memory settings (e.g. its Snap toggle), so it must reload too.
        self.save_and_notify(|s| s.keyboard.caps2ctrl_previous_caps = previous);
    }

    pub fn sign_out(&mut self) {
        if let Err(e) = sign_out() {
            self.notice =
                Some((format!("Couldn't sign out ({e}). Sign out from the Start menu instead."), true));
        }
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

/// Writes `%LOCALAPPDATA%\NewborgWinUtils\backups\scancode-map-YYYYMMDD-HHMMSS.json` before the
/// helper runs. Never overwrites an existing backup.
fn write_scancode_backup(loc: &ScancodeMapLocation, current: Option<&[u8]>) -> Result<PathBuf, String> {
    use std::io::Write;
    let dir = paths::local_state_dir().join("backups");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let name = backup_file_name(paths::local_time_ymd_hms());
    let stem = name.trim_end_matches(".json").to_string();
    let doc = backup_json(&loc.display_path(), current);
    for n in 1..100 {
        let path = if n == 1 { dir.join(&name) } else { dir.join(format!("{stem}-{n}.json")) };
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut f) => {
                f.write_all(doc.as_bytes()).and_then(|()| f.sync_all()).map_err(|e| e.to_string())?;
                log::info!("caps2ctrl: backup written to {}", path.display());
                return Ok(path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.to_string()),
        }
    }
    Err("too many backups with the same timestamp".into())
}
