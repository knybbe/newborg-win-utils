//! Central application state: persisted stores, detected monitors, snap session, and hooks.

use crate::overlay::{ActionToast, IdentifyOverlays, SnapOverlays, ToastFlyout};
use newborg_core::display::{monitor_at, MonitorInfo};
use newborg_core::drag::DragMachine;
use newborg_core::duo::{AutoRestoreGuard, CombinationKey, DisplayProfiles, TopologySettler};
use newborg_core::feedback::{PlacementFeedback, Sound};
use newborg_core::flyout::{FlyoutStateFile, FlyoutTab, FLYOUT_STATE_FILE, LEGACY_FLYOUT_ICON_FILE};
use newborg_core::geometry::PixelPoint;
use newborg_core::gridtransfer::DisplayCatalog;
use newborg_core::health::{HookHealth, RecoveryPolicy};
use newborg_core::hotkeys::{HotkeyAction, HotkeyStatus, HotkeyStatusFile};
use newborg_core::layout::LayoutDocument;
use newborg_core::library::LayoutLibrary;
use newborg_core::placement::PlacementJob;
use newborg_core::raster::Color;
use newborg_core::selection::ZoneSelector;
use newborg_core::settings::{AppSettings, SnapModifier};
use newborg_core::store::{JsonFileStore, Persisted, StdFs};
use newborg_platform::displayconfig::DisplayConfig;
use newborg_platform::hotkey::HotkeySet;
use newborg_platform::input::{InputThread, ModifierKey, RetiredInputThread};
use newborg_platform::tray::TrayIcon;
use newborg_platform::{monitors, paths, process, sound, theme, winpos, Hwnd};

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
    pub recovery: RecoveryPolicy,
    pub ping_seq: usize,
    pub input_thread: Option<InputThread>,
    /// A replaced input thread that had not exited yet (at most one; see `spawn_input_thread`).
    pub retired_input_thread: Option<RetiredInputThread>,
    pub fallback_poll_active: bool,
    pub hotkeys: Option<HotkeySet>,
    pub last_hotkey_status: Option<HotkeyStatusFile>,
    pub tray: Option<TrayIcon>,
    pub overlays: SnapOverlays,
    pub toast: ToastFlyout,
    pub identify_overlays: IdentifyOverlays,
    pub action_toast: ActionToast,
    pub pending_placement: Option<PendingPlacement>,
    pub elevated_drag: Option<Hwnd>,
    pub topology_settler: TopologySettler,
    pub auto_restore: AutoRestoreGuard,
    pub duo_dialog_open: bool,
    pub last_revert_config: Option<DisplayConfig>,
    pub editor_open: bool,
    pub region_open: bool,
    /// Last foreground non-Newborg top-level window tracked via EVENT_SYSTEM_FOREGROUND.
    pub last_foreground_target: Option<Hwnd>,
    /// Timestamp (ms) when the tray flyout last closed (prevents toggle-click reopen bounce).
    pub last_flyout_closed_ms: Option<u64>,
    /// Monotonic counter written into `flyout-state.json` so the flyout detects action results.
    pub flyout_seq: u64,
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
            recovery: RecoveryPolicy::default(),
            ping_seq: 0,
            input_thread: None,
            retired_input_thread: None,
            fallback_poll_active: false,
            hotkeys: None,
            last_hotkey_status: None,
            tray: None,
            overlays: SnapOverlays::new(),
            toast: ToastFlyout::new(),
            identify_overlays: IdentifyOverlays::new(),
            action_toast: ActionToast::new(),
            pending_placement: None,
            elevated_drag: None,
            topology_settler: TopologySettler::default(),
            // Baseline filled by `finish_deferred_startup` once the tray icon is visible.
            auto_restore: AutoRestoreGuard::new(None),
            duo_dialog_open: false,
            last_revert_config: None,
            editor_open: false,
            region_open: false,
            last_foreground_target: None,
            last_flyout_closed_ms: None,
            flyout_seq: 0,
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

    /// Startup work that is not needed to show the tray icon, run from a message posted right
    /// after `TrayIcon::add` (so it never delays tray-ready): the auto-restore baseline
    /// (`QueryDisplayConfig`), the initial foreground target (`OpenProcess` in
    /// `is_trackable_target`) and the `hotkeys-status.json` write. Values that a message
    /// processed in the meantime already set are kept.
    pub fn finish_deferred_startup(&mut self) {
        if !self.auto_restore.has_baseline() {
            if let Ok(c) = DisplayConfig::query() {
                self.auto_restore.seed_initial(CombinationKey::new(&c.endpoints()));
            }
        }
        if self.last_foreground_target.is_none() {
            let fg = winpos::foreground_window();
            if winpos::is_trackable_target(fg) {
                self.last_foreground_target = Some(fg);
            }
        }
        self.write_hotkey_status();
    }

    /// Synchronises registered hotkeys with `self.settings` and writes `hotkeys-status.json`
    /// only when the registration result changed.
    pub fn sync_hotkeys(&mut self) {
        self.register_hotkeys();
        self.write_hotkey_status();
    }

    /// Registers the hotkeys from `self.settings` without touching `hotkeys-status.json`
    /// (startup; the status file is written by [`Self::finish_deferred_startup`]).
    pub fn register_hotkeys(&mut self) {
        if let Some(hk) = self.hotkeys.as_mut() {
            hk.sync(&self.settings.value);
        }
    }

    /// Live registration status for `action` (read from `HotkeySet`, or derived from settings if
    /// hotkeys have not been registered yet).
    pub fn hotkey_status(&self, action: HotkeyAction) -> HotkeyStatus {
        if let Some(status) = self.hotkeys.as_ref().and_then(|hk| hk.status_of(action)) {
            return status;
        }
        if self.settings.value.hotkey_enabled(action) {
            HotkeyStatus::Registered
        } else {
            HotkeyStatus::Disabled
        }
    }

    /// Writes `hotkeys-status.json` when the registration result changed since the last write.
    fn write_hotkey_status(&mut self) {
        let Some(status) = self.hotkeys.as_ref().map(|hk| hk.status_file()) else { return };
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

    /// Returns the last tracked real foreground window (recorded by `EVENT_SYSTEM_FOREGROUND` or
    /// seeded lazily in `finish_deferred_startup`) if it is still a valid target. Does not
    /// re-query `GetForegroundWindow`, so clicking the tray icon or overflow popup cannot swap the
    /// target out from under the user.
    pub fn tracked_target_window(&self, for_capture: bool) -> Option<Hwnd> {
        // The foreground event is not raised when switching between two windows of the same UI
        // thread (e.g. two Edge or Explorer windows), so the event-tracked window is checked
        // against the z-order (activation raises a window) before it is used.
        let tracked = self.last_foreground_target.filter(|&h| winpos::is_trackable_target(h));
        let z = winpos::z_ordered_targets();
        let chosen = newborg_core::target::choose_flyout_target(tracked.map(|h| h.as_u64()), &z)
            .map(Hwnd::from_u64)?;
        (for_capture || winpos::unsnappable_reason(chosen).is_none()).then_some(chosen)
    }

    /// Resolves the target window for hotkey / flyout actions: prefers the live foreground window
    /// when it is a normal non-Newborg app window, otherwise falls back to the last tracked
    /// foreground window (e.g. while the tray flyout has focus).
    pub fn active_target_window(&self, for_capture: bool) -> Option<Hwnd> {
        let usable = |h: Hwnd| {
            winpos::is_trackable_target(h) && (for_capture || winpos::unsnappable_reason(h).is_none())
        };
        let fg = winpos::foreground_window();
        if usable(fg) {
            return Some(fg);
        }
        self.tracked_target_window(for_capture)
    }

    /// Persists `flyout-state.json` (sequence number + last action status) for the flyout process.
    /// The target window's title, app name and icon are never written: the flyout gets the
    /// window handle on its command line and reads them live.
    pub fn write_flyout_state(&mut self, last_message: Option<String>) {
        if !self.settings.persist {
            return;
        }
        let dir = paths::local_state_dir();
        self.flyout_seq = self.flyout_seq.wrapping_add(1).max(1);
        let state = FlyoutStateFile { seq: self.flyout_seq, last_message };
        let store = JsonFileStore::new(dir.join(FLYOUT_STATE_FILE), StdFs);
        if let Err(e) = store.save(&state) {
            log::warn!("flyout-state.json not saved: {e}");
        }
    }

    /// Resets `flyout-state.json` before the flyout opens (no stale status text) and removes the
    /// target icon file older builds wrote next to it.
    pub fn reset_flyout_state(&mut self) {
        self.write_flyout_state(None);
        if self.settings.persist {
            let legacy_icon = paths::local_state_dir().join(LEGACY_FLYOUT_ICON_FILE);
            match std::fs::remove_file(&legacy_icon) {
                Ok(()) => log::info!("removed legacy {LEGACY_FLYOUT_ICON_FILE}"),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => log::warn!("could not remove legacy {LEGACY_FLYOUT_ICON_FILE}: {e}"),
            }
        }
    }

    /// Remembers the flyout's last tab (`flyoutTab` in settings.json) without a reload. The file
    /// is read as it is now and only that field is changed, so settings another process saved
    /// (whose Reload may still be queued behind this command) are never overwritten with this
    /// process's older copy. The in-memory settings only take the new tab.
    pub fn remember_flyout_tab(&mut self, tab: FlyoutTab) {
        if self.settings.value.flyout_tab == tab {
            return;
        }
        self.settings.value.flyout_tab = tab;
        if !self.settings.persist {
            return;
        }
        let store = JsonFileStore::new(self.settings.path().to_path_buf(), StdFs);
        let mut on_disk = Persisted::load(store, AppSettings::default);
        if let Some(e) = on_disk.load_error() {
            log::warn!("flyout tab not saved: settings.json could not be read ({e})");
            return;
        }
        if on_disk.value.flyout_tab == tab {
            return;
        }
        if let Err(e) = on_disk.update(|s| s.flyout_tab = tab) {
            log::warn!("flyout tab not saved: {e}");
        }
    }

    /// Sends a resize/capture status message to the open tray flyout (updating `flyout-state.json`),
    /// or shows a floating toast when the flyout is closed and `show_toast_if_closed` is true.
    pub fn report_flyout_or_toast(&mut self, message: &str, show_toast_if_closed: bool) {
        if process::find_flyout_window().is_some() {
            self.write_flyout_state(Some(message.to_string()));
        } else if show_toast_if_closed {
            self.show_toast(message, None);
        }
    }

    /// Lists our own overlay/editor windows so occlusion checks ignore them.
    pub fn own_overlay_hwnds(&self) -> Vec<Hwnd> {
        let mut v = self.overlays.hwnds();
        if let Some(t) = self.toast.hwnd() {
            v.push(t);
        }
        v.extend(self.identify_overlays.hwnds());
        if let Some(a) = self.action_toast.hwnd() {
            v.push(a);
        }
        v
    }
}
