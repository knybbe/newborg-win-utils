//! Central application state: persisted stores, detected monitors, snap session, and hooks.

use crate::overlay::{SnapOverlays, ToastFlyout};
use newborg_core::display::{monitor_at, MonitorInfo};
use newborg_core::drag::DragMachine;
use newborg_core::duo::{DisplayProfiles, TopologySettler};
use newborg_core::feedback::{PlacementFeedback, Sound};
use newborg_core::geometry::PixelPoint;
use newborg_core::gridtransfer::DisplayCatalog;
use newborg_core::health::HookHealth;
use newborg_core::hotkeys::HotkeyStatusFile;
use newborg_core::layout::LayoutDocument;
use newborg_core::library::LayoutLibrary;
use newborg_core::placement::PlacementJob;
use newborg_core::raster::Color;
use newborg_core::selection::ZoneSelector;
use newborg_core::settings::{AppSettings, SnapModifier};
use newborg_core::store::{JsonFileStore, Persisted, StdFs};
use newborg_platform::hotkey::HotkeySet;
use newborg_platform::input::{InputThread, ModifierKey};
use newborg_platform::tray::TrayIcon;
use newborg_platform::{monitors, paths, sound, theme, Hwnd};

pub struct PendingPlacement {
    pub hwnd: Hwnd,
    pub job: PlacementJob,
    pub feedback: PlacementFeedback,
    pub pointer: Option<PixelPoint>,
}

pub struct AppState {
    pub controller: Hwnd,
    pub ipc_hwnd: Hwnd,
    pub settings: Persisted<AppSettings>,
    pub layouts: Persisted<LayoutDocument>,
    pub profiles: Persisted<DisplayProfiles>,
    pub library: LayoutLibrary,
    pub monitors: Vec<MonitorInfo>,
    pub accent: Color,
    pub system_light: bool,
    pub drag: DragMachine,
    pub selector: ZoneSelector,
    pub health: HookHealth,
    pub ping_seq: usize,
    pub input_thread: Option<InputThread>,
    pub fallback_poll_active: bool,
    pub hotkeys: Option<HotkeySet>,
    pub last_hotkey_status: Option<HotkeyStatusFile>,
    pub tray: Option<TrayIcon>,
    pub overlays: SnapOverlays,
    pub toast: ToastFlyout,
    pub pending_placement: Option<PendingPlacement>,
    pub elevated_drag: Option<Hwnd>,
    pub topology_settler: TopologySettler,
    pub editor_open: bool,
    pub region_open: bool,
    /// FFI panics already reported by the watchdog (log only when the count grows).
    pub reported_panics: u64,
}

impl AppState {
    pub fn load(persist: bool) -> Self {
        let dir = paths::local_state_dir();
        let settings_store = JsonFileStore::new(dir.join("settings.json"), StdFs);
        let layouts_store = JsonFileStore::new(dir.join("layouts.json"), StdFs)
            .with_decoder(|bytes| LayoutDocument::decode(bytes).map_err(|e| e.to_string()));
        let profiles_store = JsonFileStore::new(dir.join("display-profiles.json"), StdFs);

        let mut settings = Persisted::load(settings_store, AppSettings::default);
        settings.value = settings.value.clone().sanitized();
        settings.persist = persist;
        if let Some(e) = settings.load_error() {
            log::error!("settings.json load error (using backup/defaults): {e}");
        }

        let mut layouts = Persisted::load(layouts_store, LayoutDocument::default);
        layouts.persist = persist;
        if let Some(e) = layouts.load_error() {
            log::error!("layouts.json load error (using backup/defaults): {e}");
        }

        let mut profiles = Persisted::load(profiles_store, DisplayProfiles::default);
        profiles.persist = persist;
        if let Some(e) = profiles.load_error() {
            log::error!("display-profiles.json load error (using backup/defaults): {e}");
        }

        let library = LayoutLibrary::new(layouts.value.clone());
        let mons = monitors::enumerate();
        let accent = theme::accent_color();
        let system_light = theme::is_system_light_theme();
        let band = settings.value.snap.clamped_band();

        AppState {
            controller: Hwnd::NULL,
            ipc_hwnd: Hwnd::NULL,
            settings,
            layouts,
            profiles,
            library,
            monitors: mons,
            accent,
            system_light,
            drag: DragMachine::new(),
            selector: ZoneSelector::new(band, 3),
            health: HookHealth::default(),
            ping_seq: 0,
            input_thread: None,
            fallback_poll_active: false,
            hotkeys: None,
            last_hotkey_status: None,
            tray: None,
            overlays: SnapOverlays::new(),
            toast: ToastFlyout::new(),
            pending_placement: None,
            elevated_drag: None,
            topology_settler: TopologySettler::default(),
            editor_open: false,
            region_open: false,
            reported_panics: 0,
        }
    }

    pub fn reload_from_disk(&mut self) {
        let dir = paths::local_state_dir();
        let persist = self.settings.persist;

        let settings_store = JsonFileStore::new(dir.join("settings.json"), StdFs);
        let mut s = Persisted::load(settings_store, AppSettings::default);
        s.value = s.value.clone().sanitized();
        s.persist = persist;
        self.settings = s;

        let layouts_store = JsonFileStore::new(dir.join("layouts.json"), StdFs)
            .with_decoder(|bytes| LayoutDocument::decode(bytes).map_err(|e| e.to_string()));
        let mut l = Persisted::load(layouts_store, LayoutDocument::default);
        l.persist = persist;
        self.library = LayoutLibrary::new(l.value.clone());
        self.layouts = l;

        let profiles_store = JsonFileStore::new(dir.join("display-profiles.json"), StdFs);
        let mut p = Persisted::load(profiles_store, DisplayProfiles::default);
        p.persist = persist;
        self.profiles = p;

        self.selector.band = self.settings.value.snap.clamped_band();
        self.sync_hotkeys();
    }

    /// Synchronises registered hotkeys with `self.settings` and writes `hotkeys-status.json`
    /// only when the registration result changed.
    pub fn sync_hotkeys(&mut self) {
        let status = {
            let Some(hk) = self.hotkeys.as_mut() else { return };
            hk.sync(&self.settings.value);
            hk.status_file()
        };
        if self.last_hotkey_status.as_ref() == Some(&status) {
            return;
        }
        self.last_hotkey_status = Some(status.clone());
        if !self.settings.persist {
            return;
        }
        let store = JsonFileStore::new(paths::local_state_dir().join(HotkeyStatusFile::FILE_NAME), StdFs);
        if let Err(e) = store.save(&status) {
            log::warn!("hotkeys-status.json not saved: {e}");
        }
    }

    /// Plays a feedback sound when `settings.feedback.play_sounds` is enabled.
    pub fn play_sound(&self, s: Sound) {
        if self.settings.value.feedback.play_sounds {
            sound::play(s);
        }
    }

    /// Shows a non-activating toast either near `anchor` (Snap failure) or bottom-right of the
    /// primary monitor.
    pub fn show_toast(&mut self, text: &str, anchor: Option<PixelPoint>) {
        if self.monitors.is_empty() {
            self.refresh_monitors();
        }
        let mon = anchor
            .and_then(|pt| monitor_at(&self.monitors, pt))
            .or_else(|| self.monitors.iter().find(|m| m.is_primary))
            .or_else(|| self.monitors.first())
            .cloned();
        let Some(mon) = mon else { return };
        let timer = crate::screenshot::TIMER_TOAST_HIDE;
        match anchor {
            Some(pt) => self.toast.show_near_point(text, pt, &mon, self.accent, self.controller, timer),
            None => self.toast.show(text, &mon, self.accent, self.controller, timer),
        }
    }

    pub fn save_library(&mut self) {
        let doc = self.library.document.clone();
        if let Err(e) = self.layouts.update(|d| *d = doc) {
            log::error!("failed to save layouts.json: {e}");
        }
    }

    pub fn modifier_key(&self) -> ModifierKey {
        match self.settings.value.snap.modifier {
            SnapModifier::Shift => ModifierKey::Shift,
            SnapModifier::Ctrl => ModifierKey::Ctrl,
            SnapModifier::Alt => ModifierKey::Alt,
        }
    }

    pub fn refresh_monitors(&mut self) {
        self.monitors = monitors::enumerate();
    }

    /// Remembers the names of the connected monitors in `display-catalog.json` so Settings can
    /// name grids of screens that are later disconnected. Called only after a settled display
    /// change; reads one small file and writes only when a name is new or changed.
    pub fn record_display_names(&self) {
        if !self.layouts.persist {
            return;
        }
        let store = DisplayCatalog::store(&paths::local_state_dir(), StdFs);
        if let Err(e) =
            DisplayCatalog::record_connected(&store, self.monitors.iter().map(|m| (&m.key, m.name.as_str())))
        {
            log::warn!("display-catalog.json not saved: {e}");
        }
    }

    /// Returns the active layout for `monitor`, creating and persisting the starter default
    /// when none is assigned yet.
    pub fn ensure_layout_for(&mut self, monitor: &MonitorInfo) -> Option<newborg_core::layout::ZoneLayout> {
        let usable = monitor.usable_local();
        let (layout, created) = self.library.ensure_layout(&monitor.key, usable);
        if created {
            self.save_library();
        }
        layout
    }

    /// Lists our own overlay/editor windows so occlusion checks ignore them.
    pub fn own_overlay_hwnds(&self) -> Vec<Hwnd> {
        let mut v = self.overlays.hwnds();
        if let Some(t) = self.toast.hwnd() {
            v.push(t);
        }
        v
    }
}
