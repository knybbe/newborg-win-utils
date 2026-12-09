//! Settings data bridge: reads/writes `newborg-core` stores on disk and notifies the tray
//! process via `WM_COPYDATA` (`NewborgWinUtils.Tray`).

use newborg_core::conflicts::{FancyZonesConflict, FancyZonesInfo, fancyzones_conflict};
use newborg_core::diagnostics::ReportWriter;
use newborg_core::display::MonitorInfo;
use newborg_core::duo::{
    self, Arrangement, CombinationKey, DisplayProfiles, DuoConnection, DuoEnrollment, EndpointIdentity,
};
use newborg_core::features;
use newborg_core::flyout::{self, ThemeOverride};
use newborg_core::gridtransfer::{
    self, DisplayCatalog, GridTransfer, ImportPlan, UndoGrid, inactive_displays, plan_import,
};
use newborg_core::hotkeys::{HotkeyAction, HotkeyCombo, HotkeyStatusFile};
use newborg_core::ipc::{StartupView, TrayCommand};
use newborg_core::keymap::{
    self, Caps2CtrlState, HelperExit, HelperRequest, backup_file_name, backup_json, caps2ctrl_state_of,
};
use newborg_core::layout::{LayoutDocument, LayoutDocumentError, LayoutId, ZoneLayout};
use newborg_core::layout_rows::{self, ThumbStyle};
use newborg_core::library::{ImportConflict, LayoutLibrary};
use newborg_core::raster::{Canvas, Color, draw_app_glyph};
use newborg_core::settings::AppSettings;
use newborg_core::store::{JsonFileStore, Persisted, StdFs};
use newborg_core::update::{self, UpdateCheckResult};
use newborg_platform::displayconfig::DisplayConfig;
use newborg_platform::keyboard::{
    ElevatedOutcome, ScancodeMapLocation, read_scancode_map, run_elevated_and_wait, sign_out,
};
use newborg_platform::{
    Hwnd, clipboard, conflicts, dialogs, http, ipc, monitors, paths, png, process, startup, theme,
};
use std::path::PathBuf;
use std::sync::Arc;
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

/// Where a grid comes from: a connected display (by device) or a saved grid of a display that is
/// not connected (by its layout id).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GridSource {
    Connected(String),
    Saved(LayoutId),
}

impl GridSource {
    /// Stable key for the row in the view.
    pub fn row_key(&self) -> String {
        match self {
            Self::Connected(device) => device.clone(),
            Self::Saved(id) => format!("saved-{id}"),
        }
    }
}

#[derive(Clone, Debug)]
pub struct DisplayRow {
    pub source: GridSource,
    /// GDI device for connected rows, empty for inactive ones.
    pub device: String,
    pub name: String,
    pub size_label: String,
    pub is_primary: bool,
    /// A saved grid of a display that is not connected.
    pub inactive: bool,
    /// True when this display already has an active saved layout (controls Create vs Edit Layout).
    pub has_layout: bool,
    pub layout_summary: String,
    /// True when the active layout no longer fits the usable work area (taskbar changed).
    pub needs_adjusting: bool,
    /// "Shared with … — same model and size." when identical connected displays share this key.
    pub shared_with: Option<String>,
    /// Per-screen incompatibility lines ("Can’t copy to X: Different pixel size…").
    pub incompat_reasons: Vec<String>,
    /// Connected displays with the same pixel size: (device, unique menu label).
    pub copy_targets: Vec<(String, String)>,
    /// Why this inactive grid can't be copied to any connected screen.
    pub copy_blocked: Option<String>,
    /// PNG bytes of the 120 × 70 thumbnail (rendered at 2× for crisp HiDPI display).
    pub thumbnail: Option<Arc<[u8]>>,
}

/// A decoded grid waiting for the user to confirm it in the target row.
#[derive(Clone, Debug)]
pub struct PendingPaste {
    pub device: String,
    pub target_name: String,
    pub source_name: String,
    pub source_platform: Option<String>,
    pub source_size: String,
    pub plan: ImportPlan,
    /// Name of the target's current grid when the plan replaces it.
    pub replaces_name: Option<String>,
    /// PNG bytes of the preview thumbnail.
    pub thumbnail: Option<Arc<[u8]>>,
}

/// An imported layouts document that has id conflicts waiting for Keep Both / Replace / Cancel.
#[derive(Clone, Debug)]
pub struct PendingImport {
    pub doc: LayoutDocument,
    pub conflicts: usize,
    pub total: usize,
}

/// The last applied grid (paste or copy); one-shot, in memory only.
#[derive(Clone, Debug)]
pub struct UndoEntry {
    pub undo: UndoGrid,
    pub device: String,
    pub target_name: String,
    pub previous_name: Option<String>,
    pub message: String,
}

/// A short result shown inside one display row.
#[derive(Clone, Debug)]
pub struct RowNotice {
    /// Screen row the notice belongs to (kept for callers; the notice is shown once at the top of Layouts).
    #[allow(dead_code)]
    pub row_key: String,
    pub text: String,
    pub is_err: bool,
    /// Optional action link `(label, url)` shown below the InfoBar (e.g. schema v2+ update link).
    pub link: Option<(String, String)>,
}

/// Result of Import… / Export All… shown directly beside those buttons on the Snap page.
#[derive(Clone, Debug)]
pub struct ImportExportNotice {
    pub title: String,
    pub message: String,
    pub details: Option<String>,
    pub is_err: bool,
    pub details_open: bool,
}

pub fn encode_thumbnail(
    layout: Option<&ZoneLayout>,
    pixel_w: i32,
    pixel_h: i32,
    out_w: i32,
    out_h: i32,
    style: ThumbStyle,
) -> Option<Arc<[u8]>> {
    let canvas = layout_rows::render_thumbnail(layout, pixel_w, pixel_h, out_w, out_h, style);
    let bgra = layout_rows::canvas_to_bgra(&canvas);
    png::encode_bgra(canvas.width() as u32, canvas.height() as u32, &bgra).ok().map(Arc::from)
}

pub fn encode_app_glyph(accent: Color, dark_theme: bool) -> Option<Arc<[u8]>> {
    let size = 112;
    let mut canvas = Canvas::new(size, size);
    let secondary = if dark_theme { Color::rgba(240, 244, 248, 255) } else { Color::rgba(32, 32, 36, 255) };
    draw_app_glyph(&mut canvas, size, accent, secondary);
    let bgra = layout_rows::canvas_to_bgra(&canvas);
    png::encode_bgra(size as u32, size as u32, &bgra).ok().map(Arc::from)
}

pub fn encode_arrangement_diagrams(accent: Color, dark_theme: bool) -> [Option<Arc<[u8]>>; 4] {
    Arrangement::ALL.map(|arr| {
        let canvas = flyout::render_arrangement_diagram(arr, accent, dark_theme, 160, 88);
        let bgra = layout_rows::canvas_to_bgra(&canvas);
        png::encode_bgra(canvas.width() as u32, canvas.height() as u32, &bgra).ok().map(Arc::from)
    })
}

/// Appends one diagnostic line (e.g. flyout cold-start latency) to `newborg.log`.
pub fn log_flyout_line(line: &str) {
    use std::io::Write;
    let dir = paths::logs_dir();
    let _ = std::fs::create_dir_all(&dir);
    let (y, mo, d, h, mi, s) = paths::local_time_ymd_hms();
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("newborg.log")) {
        let _ = writeln!(f, "{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02} [INFO] {line}");
    }
}

/// Builds connected + inactive `DisplayRow`s with 2× thumbnails, reused by both Settings and Flyout.
pub fn build_snap_rows(
    monitors: &[MonitorInfo],
    library: &LayoutLibrary,
    catalog: &DisplayCatalog,
    accent: Color,
    dark_theme: bool,
) -> Vec<DisplayRow> {
    let thumb_active = ThumbStyle { accent, dark_theme, inactive: false };
    let thumb_inactive = ThumbStyle { accent, dark_theme, inactive: true };

    let mut rows = Vec::with_capacity(monitors.len());
    for m in monitors {
        let active = library.active_layout(&m.key);
        let usable = m.usable_local();
        let layout_summary = layout_rows::layout_status(active, &usable);
        let needs_adjusting = active.is_some_and(|l| !l.fits(&usable));
        let shared_names: Vec<String> = monitors
            .iter()
            .filter(|other| other.device != m.device && other.key == m.key)
            .map(|other| other.name.clone())
            .collect();
        let shared_with = layout_rows::shared_with_note(&shared_names);

        let compat: Vec<&MonitorInfo> = monitors
            .iter()
            .filter(|other| {
                other.device != m.device && other.key != m.key && m.key.is_copy_compatible(&other.key)
            })
            .collect();
        let compat_names: Vec<String> = compat.iter().map(|o| o.name.clone()).collect();
        let menu_labels = layout_rows::unique_menu_labels(&compat_names);
        let copy_targets: Vec<(String, String)> =
            compat.into_iter().zip(menu_labels).map(|(o, lbl)| (o.device.clone(), lbl)).collect();

        let mut incompat_reasons = Vec::new();
        if active.is_some() {
            for other in monitors {
                if other.device == m.device || other.key == m.key {
                    continue;
                }
                if let Some(line) = layout_rows::cant_copy_line(&other.name, &m.key, &other.key) {
                    incompat_reasons.push(line);
                }
            }
        }
        let thumbnail =
            encode_thumbnail(active, m.key.pixel_width, m.key.pixel_height, 240, 140, thumb_active);
        rows.push(DisplayRow {
            source: GridSource::Connected(m.device.clone()),
            device: m.device.clone(),
            name: m.name.clone(),
            size_label: m.key.looks_like_label(),
            is_primary: m.is_primary,
            inactive: false,
            has_layout: active.is_some(),
            layout_summary,
            needs_adjusting,
            shared_with,
            incompat_reasons,
            copy_targets,
            copy_blocked: None,
            thumbnail,
        });
    }
    let connected: Vec<_> = monitors.iter().map(|m| m.key.clone()).collect();
    for d in inactive_displays(library, &connected, catalog) {
        let compat: Vec<&MonitorInfo> = monitors.iter().filter(|m| m.key.is_copy_compatible(d.key)).collect();
        let compat_names: Vec<String> = compat.iter().map(|m| m.name.clone()).collect();
        let menu_labels = layout_rows::unique_menu_labels(&compat_names);
        let copy_targets: Vec<(String, String)> =
            compat.into_iter().zip(menu_labels).map(|(m, lbl)| (m.device.clone(), lbl)).collect();
        let copy_blocked = layout_rows::inactive_unavailable_reason(
            !copy_targets.is_empty(),
            monitors.len(),
            &d.key.pixel_label(),
        );
        let thumbnail =
            encode_thumbnail(Some(d.layout), d.key.pixel_width, d.key.pixel_height, 240, 140, thumb_inactive);
        rows.push(DisplayRow {
            source: GridSource::Saved(d.layout.id),
            device: String::new(),
            name: d.name,
            size_label: d.key.looks_like_label(),
            is_primary: false,
            inactive: true,
            has_layout: true,
            layout_summary: layout_rows::layout_line(d.layout),
            needs_adjusting: false,
            shared_with: None,
            incompat_reasons: Vec::new(),
            copy_targets,
            copy_blocked,
            thumbnail,
        });
    }
    rows
}

/// One external display option for the Duo Upper / Lower pickers (#38).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalScreenItem {
    pub id: u32,
    pub label: String,
    pub name: String,
    pub identity: EndpointIdentity,
}

#[derive(Clone, Debug)]
pub struct DuoSummary {
    pub connection: DuoConnection,
    pub upper: Option<String>,
    pub lower: Option<String>,
    pub remembered: Option<Arrangement>,
    pub diagrams: [Option<Arc<[u8]>>; 4],
    pub externals: Vec<ExternalScreenItem>,
    pub enrolled_upper_id: Option<u32>,
    pub enrolled_lower_id: Option<u32>,
    pub proposed_pair: Option<(u32, u32)>,
}

impl DuoSummary {
    pub fn empty() -> Self {
        DuoSummary {
            connection: DuoConnection::NotEnrolled,
            upper: None,
            lower: None,
            remembered: None,
            diagrams: [None, None, None, None],
            externals: Vec::new(),
            enrolled_upper_id: None,
            enrolled_lower_id: None,
            proposed_pair: None,
        }
    }

    pub fn diagram(&self, arr: Arrangement) -> Option<&Arc<[u8]>> {
        let idx = match arr {
            Arrangement::Left => 0,
            Arrangement::Right => 1,
            Arrangement::Tent => 2,
            Arrangement::TopStrip => 3,
        };
        self.diagrams[idx].as_ref()
    }
}

pub fn build_duo_summary(
    profiles: &DisplayProfiles,
    enabled: bool,
    accent: Color,
    dark_theme: bool,
) -> DuoSummary {
    let diagrams = encode_arrangement_diagrams(accent, dark_theme);
    let Ok(cfg) = DisplayConfig::query() else {
        return DuoSummary {
            connection: if enabled { DuoConnection::Absent } else { DuoConnection::NotEnrolled },
            upper: None,
            lower: None,
            remembered: None,
            diagrams,
            externals: Vec::new(),
            enrolled_upper_id: None,
            enrolled_lower_id: None,
            proposed_pair: None,
        };
    };
    let endpoints = cfg.endpoints();
    let labels = duo::identify_labels(&endpoints);
    let externals: Vec<ExternalScreenItem> = labels
        .iter()
        .filter_map(|(id, label)| {
            let e = endpoints.iter().find(|ep| ep.id == *id && !ep.is_reference)?;
            Some(ExternalScreenItem {
                id: e.id,
                label: label.clone(),
                name: e.name.clone(),
                identity: e.identity.clone(),
            })
        })
        .collect();

    let combo = CombinationKey::new(&endpoints).to_string();
    let remembered = profiles.last_confirmed.get(&combo).copied();
    let connection = DuoConnection::resolve(&endpoints, profiles.enrollment.as_ref());
    let (upper, lower, enrolled_upper_id, enrolled_lower_id) = match &connection {
        DuoConnection::Both(u, l) => (Some(u.name.clone()), Some(l.name.clone()), Some(u.id), Some(l.id)),
        DuoConnection::UpperOnly(u) => (Some(u.name.clone()), None, Some(u.id), None),
        DuoConnection::LowerOnly(l) => (None, Some(l.name.clone()), None, Some(l.id)),
        DuoConnection::Ambiguous | DuoConnection::NotEnrolled | DuoConnection::Absent => {
            (None, None, None, None)
        }
    };
    let proposed_pair = if profiles.enrollment.is_none() {
        DuoConnection::propose_enrollment(&endpoints).and_then(|prop| {
            let u = externals.iter().find(|x| x.identity.matches(&prop.upper))?.id;
            let l = externals.iter().find(|x| x.identity.matches(&prop.lower))?.id;
            (u != l).then_some((u, l))
        })
    } else {
        None
    };
    DuoSummary {
        connection,
        upper,
        lower,
        remembered,
        diagrams,
        externals,
        enrolled_upper_id,
        enrolled_lower_id,
        proposed_pair,
    }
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
    pub theme_override: Option<ThemeOverride>,
    pub accent: Color,
    pub app_glyph: Option<Arc<[u8]>>,
    pub tray_running: bool,
    pub notice: Option<(String, bool)>,
    /// Hotkey registration results written by the tray (`hotkeys-status.json`), read on open and
    /// when the Window Menu or Screenshot page is shown (never polled).
    pub hotkey_status: HotkeyStatusFile,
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
    /// Remembered display names (`display-catalog.json`), refreshed with the hardware.
    pub catalog: DisplayCatalog,
    pub pending_paste: Option<PendingPaste>,
    pub pending_import: Option<PendingImport>,
    pub undo: Option<UndoEntry>,
    pub row_notice: Option<RowNotice>,
    pub import_export_notice: Option<ImportExportNotice>,
    /// Manual Check for Updates state (About & Updates).
    pub update_checking: bool,
    pub update_result: Option<UpdateCheckResult>,
    /// Duo setup picker selections (external endpoint IDs) and UI feedback (#38, #44).
    pub duo_pick_upper: Option<u32>,
    pub duo_pick_lower: Option<u32>,
    pub duo_status: Option<String>,
    pub duo_diagnostics_copied: bool,
    duo_explicitly_forgotten: bool,
    /// Number of JSON diagnostic reports in `logs/reports/` (refreshed on open and About page).
    pub diagnostic_report_count: usize,
}

impl SettingsModel {
    pub fn load(theme_override: Option<ThemeOverride>) -> Self {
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
        let system_light = theme::is_app_light_theme();
        let effective_dark = match theme_override {
            Some(ThemeOverride::Light) => false,
            Some(ThemeOverride::Dark) => true,
            None => !system_light,
        };
        let accent = theme::accent_color();
        let app_glyph = encode_app_glyph(accent, effective_dark);

        let mut model = SettingsModel {
            settings,
            layouts,
            profiles,
            library,
            monitors: Vec::new(),
            display_rows: Vec::new(),
            duo: DuoSummary::empty(),
            startup: startup::query(),
            packaged: process::is_packaged(),
            system_light,
            theme_override,
            accent,
            app_glyph,
            tray_running: ipc::find_tray_ipc_window().is_some(),
            notice: None,
            hotkey_status: HotkeyStatusFile::default(),
            fancyzones: conflicts::fancyzones(),
            caps: CapsView::Off,
            caps_busy: None,
            caps_notice: None,
            caps_epoch: 0,
            catalog: DisplayCatalog::default(),
            pending_paste: None,
            pending_import: None,
            undo: None,
            row_notice: None,
            import_export_notice: None,
            update_checking: false,
            update_result: None,
            duo_pick_upper: None,
            duo_pick_lower: None,
            duo_status: None,
            duo_diagnostics_copied: false,
            duo_explicitly_forgotten: false,
            diagnostic_report_count: 0,
        };
        model.refresh_hotkey_status();
        model.refresh_keyboard();
        model.refresh_diagnostics();
        model.refresh_hardware();
        model
    }

    /// True when the Settings window is effectively rendered in light theme (accounting for `--theme`).
    pub fn effective_light(&self) -> bool {
        match self.theme_override {
            Some(ThemeOverride::Light) => true,
            Some(ThemeOverride::Dark) => false,
            None => self.system_light,
        }
    }

    /// Counts JSON diagnostic reports in `logs/reports/` (never polled).
    pub fn refresh_diagnostics(&mut self) {
        self.diagnostic_report_count = ReportWriter::new(paths::reports_dir()).count_reports();
    }

    /// Reads `hotkeys-status.json` written by the tray (missing or unreadable = empty).
    pub fn refresh_hotkey_status(&mut self) {
        let path = paths::local_state_dir().join(HotkeyStatusFile::FILE_NAME);
        self.hotkey_status =
            std::fs::read(&path).ok().and_then(|b| HotkeyStatusFile::parse(&b)).unwrap_or_default();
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
        self.accent = theme::accent_color();
        let dark = !self.effective_light();
        self.app_glyph = encode_app_glyph(self.accent, dark);
        self.tray_running = ipc::find_tray_ipc_window().is_some();

        // Reload layouts in case the tray editor just saved a layout.
        let dir = paths::local_state_dir();
        let layouts_store = JsonFileStore::new(dir.join("layouts.json"), StdFs)
            .with_decoder(|b| LayoutDocument::decode(b).map_err(|e| e.to_string()));
        self.layouts = Persisted::load(layouts_store, LayoutDocument::default);
        self.library = LayoutLibrary::new(self.layouts.value.clone());

        // Remember the names of connected displays (written only when one is new or renamed).
        let catalog_store = DisplayCatalog::store(&dir, StdFs);
        let mut catalog = DisplayCatalog::load(&catalog_store);
        let changed = catalog.update(self.monitors.iter().map(|m| (&m.key, m.name.as_str())));
        let saved = if changed { catalog_store.save(&catalog) } else { Ok(()) };
        if let Err(e) = saved {
            log::warn!("display-catalog.json not saved: {e}");
        }
        self.catalog = catalog;

        self.display_rows = build_snap_rows(&self.monitors, &self.library, &self.catalog, self.accent, dark);
        // A pending paste for a screen that is gone can't be applied any more.
        let paste_target_gone = self.pending_paste.as_ref().is_some_and(|p| {
            !self.monitors.iter().any(|m| m.device == p.device && m.key == p.plan.layout.display_key)
        });
        if paste_target_gone {
            self.pending_paste = None;
        }

        // Reload display profiles in case the tray just kept a preset or turned auto-restore off.
        let profiles_store = JsonFileStore::new(dir.join("display-profiles.json"), StdFs);
        self.profiles = Persisted::load(profiles_store, DisplayProfiles::default);

        self.duo =
            build_duo_summary(&self.profiles.value, self.settings.value.displays.enabled, self.accent, dark);
        self.duo_diagnostics_copied = false;
        self.sync_duo_pickers();
    }

    fn sync_duo_pickers(&mut self) {
        let valid = |id: Option<u32>| id.filter(|v| self.duo.externals.iter().any(|e| e.id == *v));
        self.duo_pick_upper = valid(self.duo_pick_upper);
        self.duo_pick_lower = valid(self.duo_pick_lower);
        if self.profiles.value.enrollment.is_some() {
            self.duo_explicitly_forgotten = false;
            if self.duo_pick_upper.is_none() {
                self.duo_pick_upper = self.duo.enrolled_upper_id;
            }
            if self.duo_pick_lower.is_none() {
                self.duo_pick_lower = self.duo.enrolled_lower_id;
            }
        } else if !self.duo_explicitly_forgotten
            && self.duo_pick_upper.is_none()
            && self.duo_pick_lower.is_none()
            && let Some((u, l)) = self.duo.proposed_pair
        {
            self.duo_pick_upper = Some(u);
            self.duo_pick_lower = Some(l);
        }
    }

    fn save_profiles_and_notify(&mut self, mutate: impl FnOnce(&mut DisplayProfiles)) -> bool {
        match self.profiles.update(mutate) {
            Ok(_) => {
                self.notify_tray(&TrayCommand::Reload);
                true
            }
            Err(e) => {
                self.notice = Some((format!("Could not save display profiles: {e}"), true));
                false
            }
        }
    }

    pub fn identify_duo_screens(&mut self) {
        self.refresh_hardware();
        self.notify_tray(&TrayCommand::IdentifyScreens);
    }

    pub fn save_duo_enrollment(&mut self) {
        let (Some(uid), Some(lid)) = (self.duo_pick_upper, self.duo_pick_lower) else { return };
        if uid == lid {
            return;
        }
        let Some(u) = self.duo.externals.iter().find(|e| e.id == uid).cloned() else { return };
        let Some(l) = self.duo.externals.iter().find(|e| e.id == lid).cloned() else { return };
        let enrollment = DuoEnrollment { upper: u.identity, lower: l.identity };
        if !self.save_profiles_and_notify(|p| p.enrollment = Some(enrollment)) {
            return;
        }
        self.duo_explicitly_forgotten = false;
        self.refresh_hardware();
        self.duo_status = Some(if matches!(self.duo.connection, DuoConnection::Ambiguous) {
            "These two screens report the same identity, so Newborg can’t tell them apart reliably.".into()
        } else {
            "Duo screens saved.".into()
        });
    }

    pub fn forget_duo_enrollment(&mut self) {
        if !self.save_profiles_and_notify(|p| {
            p.enrollment = None;
            p.last_confirmed.clear();
        }) {
            return;
        }
        self.duo_explicitly_forgotten = true;
        self.duo_pick_upper = None;
        self.duo_pick_lower = None;
        self.duo_status = None;
        self.refresh_hardware();
    }

    pub fn swap_duo_enrollment(&mut self) {
        let target = if let Some(mut e) = self.profiles.value.enrollment.clone() {
            std::mem::swap(&mut e.upper, &mut e.lower);
            Some(e)
        } else if let Some((uid, lid)) = self.duo.proposed_pair {
            let u = self.duo.externals.iter().find(|e| e.id == uid);
            let l = self.duo.externals.iter().find(|e| e.id == lid);
            u.zip(l).map(|(u, l)| DuoEnrollment { upper: l.identity.clone(), lower: u.identity.clone() })
        } else {
            None
        };
        let Some(enrollment) = target else { return };
        if !self.save_profiles_and_notify(|p| p.enrollment = Some(enrollment)) {
            return;
        }
        self.duo_explicitly_forgotten = false;
        self.duo_pick_upper = None;
        self.duo_pick_lower = None;
        self.refresh_hardware();
        self.duo_status = Some("Swapped upper and lower Duo screens.".into());
    }

    pub fn set_duo_auto_restore(&mut self, enabled: bool) {
        self.save_profiles_and_notify(|p| p.auto_restore = enabled);
    }

    pub fn set_top_strip_offset(&mut self, offset_px: i32) {
        let clamped = duo::clamp_top_strip_offset(offset_px);
        if self.profiles.value.top_strip_offset != clamped {
            self.save_profiles_and_notify(|p| p.top_strip_offset = clamped);
        }
    }

    pub fn copy_display_diagnostics(&mut self) {
        let Ok(cfg) = DisplayConfig::query() else {
            self.notice = Some(("Could not query Windows display configuration.".into(), true));
            return;
        };
        let (diag_paths, diag_modes) = cfg.diagnostics_data();
        let endpoints = cfg.endpoints();
        let combo = CombinationKey::new(&endpoints).to_string();
        let conn = DuoConnection::resolve(&endpoints, self.profiles.value.enrollment.as_ref());
        let remembered = self.profiles.value.last_confirmed.get(&combo).copied();
        let (y, mo, d, h, mi, s) = paths::local_time_ymd_hms();
        let ts = format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02}");
        let report = duo::format_display_diagnostics(
            &ts,
            &diag_paths,
            &diag_modes,
            self.profiles.value.enrollment.is_some(),
            &conn,
            remembered,
            self.profiles.value.auto_restore,
            self.profiles.value.top_strip_offset,
        );
        match clipboard::set_text(Self::clipboard_owner(), &report) {
            Ok(()) => self.duo_diagnostics_copied = true,
            Err(e) => self.notice = Some((format!("Couldn't copy diagnostics ({e})."), true)),
        }
    }

    pub fn open_display_settings(&mut self) {
        if let Err(e) = paths::open_display_settings() {
            self.notice = Some((format!("Couldn't open Display settings ({e})."), true));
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

    pub fn set_hotkey_combo(&mut self, action: HotkeyAction, combo: HotkeyCombo) {
        self.save_and_notify(|s| {
            s.set_hotkey_combo(action, combo);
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

    fn set_row_notice(&mut self, row_key: String, text: impl Into<String>, is_err: bool) {
        self.row_notice = Some(RowNotice { row_key, text: text.into(), is_err, link: None });
    }

    fn set_row_notice_with_link(
        &mut self,
        row_key: String,
        text: impl Into<String>,
        is_err: bool,
        link: Option<(String, String)>,
    ) {
        self.row_notice = Some(RowNotice { row_key, text: text.into(), is_err, link });
    }

    fn set_import_export_notice(
        &mut self,
        title: impl Into<String>,
        message: impl Into<String>,
        details: Option<String>,
        is_err: bool,
    ) {
        self.import_export_notice = Some(ImportExportNotice {
            title: title.into(),
            message: message.into(),
            details,
            is_err,
            details_open: false,
        });
    }

    /// Owner window for clipboard writes (`SetClipboardData` needs one of ours).
    fn clipboard_owner() -> Hwnd {
        process::find_settings_window().unwrap_or(Hwnd::NULL)
    }

    /// The grid a row shows and its display name. For a connected display the source is its
    /// active layout (`None` when it has none yet).
    fn grid_of(&self, source: &GridSource) -> Option<(ZoneLayout, String)> {
        match source {
            GridSource::Connected(device) => {
                let m = self.monitors.iter().find(|m| &m.device == device)?;
                self.library.active_layout(&m.key).map(|l| (l.clone(), m.name.clone()))
            }
            GridSource::Saved(id) => {
                let l = self.library.layout(*id)?;
                let name = self.catalog.lookup(&l.display_key).unwrap_or_default().to_string();
                Some((l.clone(), name))
            }
        }
    }

    /// "Copy Grid": the row's active grid as `newborg-snap-grid` JSON on the clipboard.
    pub fn copy_grid_to_clipboard(&mut self, source: &GridSource) {
        self.refresh_hardware();
        self.row_notice = None;
        let row_key = source.row_key();
        let Some((layout, name)) = self.grid_of(source) else {
            let text = match source {
                GridSource::Connected(_) => "This screen has no saved grid yet.",
                GridSource::Saved(_) => "That saved grid no longer exists.",
            };
            self.set_row_notice(row_key, text, true);
            return;
        };
        let json = GridTransfer::from_layout(&layout, &name).encode();
        match clipboard::set_text(Self::clipboard_owner(), &json) {
            Ok(()) => self.set_row_notice(
                row_key,
                format!(
                    "Copied “{}” ({}). Use “Paste Grid…” on a screen with the same pixel size, on this PC or in Newborg on a Mac.",
                    layout.name,
                    layout_rows::zones_label(layout.zones.len())
                ),
                false,
            ),
            Err(e) => self.set_row_notice(row_key, format!("Couldn't use the clipboard ({e}). Try again."), true),
        }
    }

    /// "Paste Grid…": reads and checks the clipboard, then shows the confirmation in the row.
    pub fn paste_grid(&mut self, device: &str) {
        self.refresh_hardware();
        self.pending_paste = None;
        self.row_notice = None;
        let row_key = device.to_string();
        let Some(m) = self.monitors.iter().find(|m| m.device == device).cloned() else {
            self.notice = Some(("That screen is no longer connected.".into(), true));
            return;
        };
        let text = match clipboard::get_text(Self::clipboard_owner(), gridtransfer::MAX_BYTES + 1) {
            Ok(t) => t.unwrap_or_default(),
            Err(e) => {
                self.set_row_notice(row_key, format!("Couldn't read the clipboard ({e}). Try again."), true);
                return;
            }
        };
        let grid = match gridtransfer::decode(&text) {
            Ok(g) => g,
            Err(e) => {
                let link = e
                    .needs_update()
                    .then(|| (update::LABS_LINK_LABEL.to_string(), update::LABS_PAGE_URL.to_string()));
                self.set_row_notice_with_link(row_key, e.to_string(), true, link);
                return;
            }
        };
        let active = self.library.active_layout(&m.key);
        match plan_import(&grid, &m.key, &m.name, &m.usable_local(), active) {
            Ok(plan) => {
                self.row_notice = None;
                let style =
                    ThumbStyle { accent: self.accent, dark_theme: !self.effective_light(), inactive: false };
                let thumbnail = encode_thumbnail(
                    Some(&plan.layout),
                    m.key.pixel_width,
                    m.key.pixel_height,
                    360,
                    210,
                    style,
                );
                self.pending_paste = Some(PendingPaste {
                    device: m.device.clone(),
                    target_name: m.name.clone(),
                    source_name: grid.display_name_or_default().to_string(),
                    source_platform: grid.platform.clone(),
                    source_size: grid.size_label(),
                    replaces_name: plan.replaces.then(|| active.map(|l| l.name.clone())).flatten(),
                    plan,
                    thumbnail,
                });
            }
            Err(e) => self.set_row_notice(row_key, e.to_string(), true),
        }
    }

    pub fn cancel_paste(&mut self) {
        self.pending_paste = None;
        self.row_notice = None;
    }

    /// "Apply" on the confirmation card.
    pub fn apply_paste(&mut self) {
        let Some(p) = self.pending_paste.take() else { return };
        self.refresh_hardware();
        let still_there = self.monitors.iter().any(|m| {
            m.device == p.device
                && m.key == p.plan.layout.display_key
                && m.usable_local() == p.plan.layout.usable_rect
        });
        if !still_there {
            self.set_row_notice(p.device, "The screen changed since you pasted. Paste the grid again.", true);
            return;
        }
        let message = format!("“{}” is now the grid of {}.", p.plan.layout.name, p.target_name);
        self.apply_grid(p.device, p.target_name, p.plan.layout, message);
    }

    /// Adds and activates a planned layout, saves `layouts.json`, tells the tray and offers Undo.
    fn apply_grid(&mut self, device: String, target_name: String, layout: ZoneLayout, message: String) {
        if self.layouts.load_error().is_some() {
            self.set_row_notice(
                device,
                "Layouts can't be saved until the configuration files are repaired (see the notice above).",
                true,
            );
            return;
        }
        let previous_name = self.library.active_layout(&layout.display_key).map(|l| l.name.clone());
        let before = self.library.clone();
        let undo = match UndoGrid::apply(&mut self.library, layout) {
            Ok(u) => u,
            Err(e) => {
                self.set_row_notice(device, e.to_string(), true);
                return;
            }
        };
        if let Err(e) = self.persist_library() {
            self.library = before;
            self.set_row_notice(device, format!("Couldn't save the layouts ({e}). Nothing changed."), true);
            return;
        }
        self.row_notice = None;
        self.undo = Some(UndoEntry { undo, device, target_name, previous_name, message });
        self.refresh_hardware();
    }

    /// Writes the in-memory library to `layouts.json` and asks the tray to reload it.
    fn persist_library(&mut self) -> Result<(), String> {
        let doc = self.library.document.clone();
        self.layouts.update(|d| *d = doc).map_err(|e| e.to_string())?;
        self.notify_tray(&TrayCommand::Reload);
        Ok(())
    }

    /// One-shot undo of the last applied grid.
    pub fn undo_grid(&mut self) {
        let Some(entry) = self.undo.take() else { return };
        self.refresh_hardware(); // Work on what is on disk now.
        if self.layouts.load_error().is_some() {
            self.notice =
                Some(("Layouts can't be saved until the configuration files are repaired.".into(), true));
            return;
        }
        let before = self.library.clone();
        if !entry.undo.undo(&mut self.library) {
            self.notice = Some(("Nothing to undo: that grid was already changed or removed.".into(), true));
            return;
        }
        match self.persist_library() {
            Ok(()) => {
                self.refresh_hardware();
                let msg = layout_rows::undo_message(&entry.target_name, entry.previous_name.as_deref());
                self.set_row_notice(entry.device, msg, false);
            }
            Err(e) => {
                self.library = before;
                self.notice = Some((format!("Couldn't save the layouts ({e}). Nothing changed."), true));
            }
        }
    }

    /// "Copy Grid to <screen>": from a connected or inactive row onto a connected display with
    /// the same pixel size (exact or proportionally fitted, see `docs/snap-grid-format.md`).
    pub fn copy_layout(&mut self, from: &GridSource, to_device: &str) {
        self.refresh_hardware();
        self.pending_paste = None;
        self.row_notice = None;
        let Some(dst) = self.monitors.iter().find(|m| m.device == to_device).cloned() else {
            self.notice = Some(("That screen is no longer connected.".into(), true));
            return;
        };
        let (layout, src_name, created) = match from {
            GridSource::Connected(device) => {
                let Some(src) = self.monitors.iter().find(|m| &m.device == device).cloned() else {
                    self.notice = Some(("That screen is no longer connected.".into(), true));
                    return;
                };
                // A screen without a grid yet copies the default it would get on first snap.
                let (layout, created) = self.library.ensure_layout(&src.key, src.usable_local());
                let Some(layout) = layout else {
                    self.set_row_notice(
                        from.row_key(),
                        "This screen's grid doesn't fit its usable area any more. Edit it first.",
                        true,
                    );
                    return;
                };
                (layout, src.name, created)
            }
            GridSource::Saved(_) => match self.grid_of(from) {
                Some((l, name)) => (l, name, false),
                None => {
                    self.notice = Some(("That saved grid no longer exists.".into(), true));
                    return;
                }
            },
        };
        let grid = GridTransfer::from_layout(&layout, &src_name);
        let active = self.library.active_layout(&dst.key);
        let plan = match plan_import(&grid, &dst.key, &dst.name, &dst.usable_local(), active) {
            Ok(p) => p,
            Err(e) => {
                if created {
                    self.library.remove(layout.id);
                }
                self.set_row_notice(from.row_key(), e.to_string(), true);
                return;
            }
        };
        let from_label =
            if src_name.trim().is_empty() { gridtransfer::SAVED_SCREEN } else { src_name.as_str() };
        let adjusted =
            if plan.adjusted { " Zones were adjusted slightly to fit its usable area." } else { "" };
        let message = format!("Copied “{}” from {from_label} to {}.{adjusted}", plan.layout.name, dst.name);
        self.apply_grid(dst.device.clone(), dst.name.clone(), plan.layout, message);
    }

    /// "Import…": pick a JSON file (Mac/Windows v1 format, max 5 MB). If any layout ids collide,
    /// stores `pending_import` so the UI asks Keep Both / Replace / Cancel.
    pub fn import_layouts(&mut self) {
        self.refresh_hardware();
        self.import_export_notice = None;
        let owner = Self::clipboard_owner();
        let Some(path) = dialogs::pick_open_json_file(owner, "Import Layouts") else { return };
        match std::fs::metadata(&path) {
            Ok(meta) if meta.len() > LayoutDocument::MAX_BYTES as u64 => {
                let (msg, details) = layout_rows::import_error_summary(&LayoutDocumentError::TooLarge);
                self.set_import_export_notice(layout_rows::IMPORT_ERROR_TITLE, msg, details, true);
                return;
            }
            Err(e) => {
                self.set_import_export_notice(
                    layout_rows::IMPORT_ERROR_TITLE,
                    "Couldn’t read the selected file.",
                    Some(e.to_string()),
                    true,
                );
                return;
            }
            Ok(_) => {}
        }
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(e) => {
                self.set_import_export_notice(
                    layout_rows::IMPORT_ERROR_TITLE,
                    "Couldn’t read the selected file.",
                    Some(e.to_string()),
                    true,
                );
                return;
            }
        };
        let doc = match layout_rows::decode_import(&bytes) {
            Ok(d) => d,
            Err(e) => {
                let (msg, details) = layout_rows::import_error_summary(&e);
                self.set_import_export_notice(layout_rows::IMPORT_ERROR_TITLE, msg, details, true);
                return;
            }
        };
        let conflicts = layout_rows::import_conflicts(&self.library, &doc);
        if conflicts > 0 {
            self.pending_import = Some(PendingImport { total: doc.layouts.len(), conflicts, doc });
        } else {
            self.commit_import(doc, ImportConflict::Duplicate);
        }
    }

    pub fn resolve_import(&mut self, strategy: Option<ImportConflict>) {
        let Some(pending) = self.pending_import.take() else { return };
        if let Some(s) = strategy {
            self.commit_import(pending.doc, s);
        } else {
            self.import_export_notice = None;
        }
    }

    fn commit_import(&mut self, doc: LayoutDocument, strategy: ImportConflict) {
        if self.layouts.load_error().is_some() {
            self.set_import_export_notice(
                layout_rows::IMPORT_ERROR_TITLE,
                "Layouts can’t be saved until the configuration files are repaired.",
                None,
                true,
            );
            return;
        }
        let count = doc.layouts.len();
        let before = self.library.clone();
        if let Err(e) = self.library.import_document(&doc, strategy) {
            self.set_import_export_notice(
                layout_rows::IMPORT_ERROR_TITLE,
                "Couldn’t import those layouts.",
                Some(e.to_string()),
                true,
            );
            return;
        }
        if let Err(e) = self.persist_library() {
            self.library = before;
            self.set_import_export_notice(
                layout_rows::IMPORT_ERROR_TITLE,
                "Couldn’t save the imported layouts.",
                Some(e),
                true,
            );
            return;
        }
        self.refresh_hardware();
        self.set_import_export_notice("Done", layout_rows::imported_message(count), None, false);
    }

    /// "Export All…": save every layout and assignment in the shared v1 JSON format.
    pub fn export_all_layouts(&mut self) {
        self.refresh_hardware();
        self.import_export_notice = None;
        if self.library.document.layouts.is_empty() {
            return;
        }
        let owner = Self::clipboard_owner();
        let Some(path) =
            dialogs::pick_save_json_file(owner, "Export All Layouts", layout_rows::EXPORT_FILE_NAME)
        else {
            return;
        };
        let doc = layout_rows::export_all(&self.library);
        let count = doc.layouts.len();
        let bytes = match doc.encode() {
            Ok(b) => b,
            Err(e) => {
                self.set_import_export_notice(
                    "Couldn’t export layouts",
                    "Couldn’t prepare the layouts file.",
                    Some(e.to_string()),
                    true,
                );
                return;
            }
        };
        if let Err(e) = write_file_atomic(&path, &bytes) {
            self.set_import_export_notice(
                "Couldn’t export layouts",
                "Couldn’t write to the chosen location.",
                Some(e.to_string()),
                true,
            );
            return;
        }
        let file_name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| layout_rows::EXPORT_FILE_NAME.to_string());
        self.set_import_export_notice("Done", layout_rows::exported_message(count, &file_name), None, false);
    }

    /// Runs on a background thread when the user presses "Check for Updates".
    pub fn check_updates_blocking() -> UpdateCheckResult {
        std::panic::catch_unwind(|| {
            let ua = update::user_agent(newborg_core::VERSION);
            let fetch = http::get_https(
                update::FEED_URL,
                &ua,
                update::TIMEOUT_SECS,
                update::MAX_FEED_BYTES,
                update::is_allowed_update_url,
            );
            update::interpret(&fetch, newborg_core::VERSION, http::windows_version())
        })
        .unwrap_or_else(|_| UpdateCheckResult::Failed(update::MSG_UNREACHABLE.into()))
    }

    pub fn open_update_url(&mut self, url: &str) {
        if let Err(e) = paths::open_url(url) {
            self.notice = Some((format!("Couldn't open browser ({e})."), true));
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

    /// Mac-worded load error banner when settings, layouts, or profiles could not be read.
    pub fn load_error_banner(&self) -> Option<&'static str> {
        if self.settings.load_error().is_some() {
            Some(features::SETTINGS_LOAD_ERROR)
        } else if self.layouts.load_error().is_some() {
            Some(features::LAYOUTS_LOAD_ERROR)
        } else if self.profiles.load_error().is_some() {
            Some(features::PROFILES_LOAD_ERROR)
        } else {
            None
        }
    }
}

fn write_file_atomic(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, bytes)?;
    if std::fs::rename(&tmp, path).is_err() {
        let _ = std::fs::remove_file(&tmp);
        std::fs::write(path, bytes)?;
    }
    Ok(())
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
