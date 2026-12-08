//! Main application controller: hidden broadcast window, `NewborgWinUtils.Tray` message-only IPC
//! window (`WM_COPYDATA`), tray icon & native popup menu, 5-second watchdog, resume/unlock/display
//! self-healing, global hotkeys, and launching `newborg-settings.exe`.

use crate::displays::{self, TIMER_ACTION_TOAST_HIDE, TIMER_IDENTIFY_HIDE};
use crate::editor;
use crate::screenshot::{self, TIMER_TOAST_HIDE};
use crate::snap::{self, TIMER_FALLBACK_POLL, TIMER_PLACEMENT_VERIFY, TIMER_SESSION};
use crate::state::AppState;
use crate::window_menu;
use newborg_core::diagnostics::{
    harvest_wer_reports, MAX_SIMULATE_HANG_MS, MIN_SIMULATE_HANG_MS, WER_HARVEST_DELAY_MS,
};
use newborg_core::drag::ResetReason;
use newborg_core::duo::Arrangement;
use newborg_core::flyout::SettingsPage;
use newborg_core::health::{HealthAction, RecoveryDecision, RecoveryTarget, RecoveryTrigger};
use newborg_core::hotkeys::{format_tray_hotkey_label, HotkeyAction};
use newborg_core::ipc::TrayCommand;
use newborg_core::raster::{draw_app_glyph, Canvas, Color};
use newborg_core::window_menu::MenuItem;
use newborg_platform::diagnostics::HangWatchdog;
use newborg_platform::gdi::{create_icon_from_canvas, small_icon_size, HiconGuard};
use newborg_platform::hotkey::HotkeySet;
use newborg_platform::input::InputThread;
use newborg_platform::ipc::{decode_copydata, TRAY_IPC_CLASS};
use newborg_platform::messages::{
    DEFERRED_STARTUP, WM_NB_DEFERRED, WM_NB_FLYOUT_CLOSED, WM_NB_FOREGROUND, WM_NB_LL_STATUS, WM_NB_MOVESIZE,
    WM_NB_OPEN_SETTINGS, WM_NB_POINTER, WM_NB_PONG, WM_NB_TRAY, WM_NB_UNDO_DUO,
};
use newborg_platform::process::{
    find_flyout_window, launch_flyout_exe, launch_settings_exe_page, register_session_notification,
    unregister_session_notification, CONTROLLER_CLASS,
};
use newborg_platform::tray::{taskbar_created_message, TrayIcon};
use newborg_platform::util::{loword, now_ms};
use newborg_platform::window::wm::{
    NIN_KEYSELECT, NIN_SELECT, PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMESUSPEND, WM_CLOSE, WM_CONTEXTMENU,
    WM_COPYDATA, WM_DESTROY, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_HOTKEY, WM_LBUTTONUP, WM_POWERBROADCAST,
    WM_RBUTTONUP, WM_SETTINGCHANGE, WM_TIMER, WM_WTSSESSION_CHANGE, WTS_SESSION_UNLOCK,
};
use newborg_platform::window::{
    create_window, destroy, kill_timer, post, quit, set_timer, WindowHandler, WindowSpec,
};
use newborg_platform::{dialogs, flyout, guard, input, menu, paths, theme, winpos, Hwnd};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

const TIMER_WATCHDOG: usize = 1;
const TIMER_TOPOLOGY_SETTLE: usize = 2;
const TIMER_WER_HARVEST: usize = 3;

// Tray menu command IDs
const CMD_TOGGLE_SNAP: u32 = 10;
const CMD_REGION_SHOT: u32 = 11;
const CMD_WINDOW_SHOT: u32 = 12;
const CMD_WINDOW_MENU: u32 = 13;
const CMD_OPEN_SETTINGS: u32 = 14;
const CMD_QUIT: u32 = 15;
const CMD_EDIT_DISPLAY_BASE: u32 = 100;
const CMD_DUO_BASE: u32 = 200;

const TRAY_TOOLTIP: &str = "Newborg Win Utils";

fn build_tray_icon(system_light: bool, accent: Color) -> Option<HiconGuard> {
    let size = small_icon_size();
    let mut canvas = Canvas::new(size, size);
    let secondary = if system_light { Color::rgba(32, 32, 36, 255) } else { Color::rgba(240, 244, 248, 255) };
    draw_app_glyph(&mut canvas, size, accent, secondary);
    create_icon_from_canvas(&canvas)
}

/// Spawns (or respawns) the dedicated input thread and installs hooks. Returns false when no
/// thread could be started.
///
/// A replaced thread that does not exit within 50 ms (wedged) is kept in
/// `retired_input_thread` and joined once it finishes. While such a thread is still alive the
/// current one is not replaced again, so a hang costs at most one extra thread instead of one
/// leaked thread per recovery attempt.
pub fn spawn_input_thread(st: &mut AppState) -> bool {
    spawn_input_thread_inner(st, true)
}

fn spawn_input_thread_inner(st: &mut AppState, install_foreground: bool) -> bool {
    if st.retired_input_thread.as_mut().is_some_and(|r| r.try_reap()) {
        st.retired_input_thread = None;
    }
    if let Some(old) = st.input_thread.take() {
        if let Some(stuck) = st.retired_input_thread.as_ref() {
            log::warn!(
                "input thread not restarted: the previous input thread (tid {}) has not exited yet",
                stuck.thread_id()
            );
            st.input_thread = Some(old);
            return false;
        }
        st.retired_input_thread = old.retire();
        if let Some(r) = st.retired_input_thread.as_ref() {
            log::warn!("input thread (tid {}) did not exit; parked until it does", r.thread_id());
        }
    }
    let spawned = if install_foreground {
        InputThread::spawn(st.controller)
    } else {
        InputThread::spawn_without_foreground(st.controller)
    };
    match spawned {
        Ok(it) => {
            st.input_thread = Some(it);
            log::info!("input thread started");
            true
        }
        Err(e) => {
            log::error!("failed to start input thread: {e}");
            false
        }
    }
}

/// Sends the next health ping (answered with WM_NB_PONG carrying the same sequence number).
fn send_ping(st: &mut AppState, now: u64) -> bool {
    st.ping_seq = st.ping_seq.wrapping_add(1);
    let sent = st.input_thread.as_ref().is_some_and(|it| it.ping(st.ping_seq));
    if sent {
        st.health.ping_sent(now);
    }
    sent
}

/// Applies `RecoveryPolicy` rate limiting & exponential backoff before reinstalling/restarting
/// the input thread (#31). A started attempt only counts as successful once the input thread
/// answers the verification ping sent right after it (WM_NB_PONG with that sequence number);
/// a missing answer is a failure (`RecoveryPolicy::verify_timeout_ms`, seen by the watchdog).
fn try_recover_input_thread(st: &mut AppState, trigger: RecoveryTrigger, rehook_first: bool, label: &str) {
    let now = now_ms();
    match st.recovery.decide(RecoveryTarget::InputThread, trigger, now) {
        RecoveryDecision::Allow => {
            let started = if rehook_first {
                match st.input_thread.as_ref() {
                    Some(it) if it.rehook() => true,
                    Some(_) => {
                        log::warn!("recovery ({label}): rehook failed; restarting input thread");
                        spawn_input_thread(st)
                    }
                    None => spawn_input_thread(st),
                }
            } else {
                spawn_input_thread(st)
            };
            if !(started && send_ping(st, now)) {
                st.recovery.attempt_failed(RecoveryTarget::InputThread, now);
                log::warn!(
                    "recovery ({label}): input thread attempt failed ({} consecutive)",
                    st.recovery.consecutive_failures(RecoveryTarget::InputThread)
                );
            }
        }
        RecoveryDecision::Verifying { since_ms } => {
            log::info!(
                "recovery ({label}): previous attempt still awaiting its pong ({} ms)",
                now.saturating_sub(since_ms)
            );
        }
        RecoveryDecision::RateLimited => {
            log::warn!("recovery ({label}): rate-limited (too many reinstalls in window)");
        }
        RecoveryDecision::BackingOff { until_ms } => {
            log::warn!("recovery ({label}): backing off for {} ms", until_ms.saturating_sub(now));
        }
    }
}

/// Launches the settings window (optionally on a specific page tag). Takes the `Rc`, not a
/// borrowed `AppState`: the error message box runs a modal loop that dispatches messages to the
/// layout editor / region overlay, whose handlers borrow AppState mutably.
fn open_settings(app: &Rc<RefCell<AppState>>) {
    open_settings_page(app, None);
}

fn open_settings_page(app: &Rc<RefCell<AppState>>, page: Option<SettingsPage>) {
    if let Err(e) = launch_settings_exe_page(page) {
        log::warn!("could not launch settings: {e}");
        let owner = app.borrow().controller;
        dialogs::message_box_error(owner, "Newborg Win Utils", &format!("Could not open Settings ({e})."));
    }
}

/// Toggles the WinUI tray flyout on left-click: closes if already open (or just closed on the
/// matching mouse-down deactivate), otherwise snapshots the tracked target window and launches
/// `newborg-settings.exe --flyout`.
fn toggle_flyout(app: &Rc<RefCell<AppState>>) {
    if let Some(fh) = find_flyout_window() {
        flyout::close_window(fh);
        app.borrow_mut().last_flyout_closed_ms = Some(now_ms());
        return;
    }
    let now = now_ms();
    let suppress = {
        let mut st = app.borrow_mut();
        if st.last_flyout_closed_ms.is_some_and(|t| now.saturating_sub(t) < 350) {
            st.last_flyout_closed_ms = None;
            true
        } else {
            false
        }
    };
    if suppress {
        return;
    }
    let (icon_rect, target) = {
        let mut st = app.borrow_mut();
        let icon_rect = st.tray.as_ref().and_then(|t| t.rect());
        st.reset_flyout_state();
        // Strictly take the tracked foreground target at toggle time; do not re-query
        // GetForegroundWindow after our own tray/overflow click.
        let target = st.tracked_target_window(true);
        (icon_rect, target)
    };
    if let Err(e) = launch_flyout_exe(icon_rect, target) {
        log::warn!("could not launch flyout ({e}); falling back to native menu");
        show_tray_menu(app);
    }
}

fn build_tray_menu(st: &AppState, window_menu_target: Option<Hwnd>) -> Vec<MenuItem> {
    let mut items = Vec::new();
    items.push(MenuItem::Command {
        id: CMD_TOGGLE_SNAP,
        label: "Snap enabled".into(),
        checked: st.settings.value.snap.enabled,
        enabled: true,
    });

    let edit_items: Vec<MenuItem> = st
        .monitors
        .iter()
        .enumerate()
        .map(|(i, m)| MenuItem::Command {
            id: CMD_EDIT_DISPLAY_BASE + i as u32,
            label: format!("{} ({})", m.name, m.key.size_label()),
            checked: false,
            enabled: true,
        })
        .collect();
    items.push(MenuItem::Submenu {
        label: "Edit layout".into(),
        items: edit_items,
        enabled: !st.monitors.is_empty(),
    });

    items.push(MenuItem::Separator);
    let region_combo = st.settings.value.hotkey_combo(HotkeyAction::RegionCapture).label();
    items.push(MenuItem::Command {
        id: CMD_REGION_SHOT,
        label: format_tray_hotkey_label(
            "Region screenshot",
            None,
            &region_combo,
            st.hotkey_status(HotkeyAction::RegionCapture),
        ),
        checked: false,
        enabled: st.settings.value.screenshot.enabled,
    });
    let window_combo = st.settings.value.hotkey_combo(HotkeyAction::WindowCapture).label();
    items.push(MenuItem::Command {
        id: CMD_WINDOW_SHOT,
        label: format_tray_hotkey_label(
            "Window screenshot",
            None,
            &window_combo,
            st.hotkey_status(HotkeyAction::WindowCapture),
        ),
        checked: false,
        enabled: st.settings.value.screenshot.enabled,
    });
    let wm_combo = st.settings.value.hotkey_combo(HotkeyAction::WindowMenu).label();
    let wm_has_target = window_menu_target.is_some();
    let wm_hint = (st.settings.value.window_menu.enabled && !wm_has_target).then_some("Click a window first");
    items.push(MenuItem::Command {
        id: CMD_WINDOW_MENU,
        label: format_tray_hotkey_label(
            "Window Menu",
            wm_hint,
            &wm_combo,
            st.hotkey_status(HotkeyAction::WindowMenu),
        ),
        checked: false,
        enabled: st.settings.value.window_menu.enabled && wm_has_target,
    });

    items.push(MenuItem::Separator);
    let (duo_states, duo_reason) = displays::tray_menu_state(st);
    let duo_items: Vec<MenuItem> = if !duo_states.is_empty() {
        duo_states
            .into_iter()
            .enumerate()
            .map(|(i, (a, enabled))| MenuItem::Command {
                id: CMD_DUO_BASE + i as u32,
                label: a.title().to_string(),
                checked: false,
                enabled,
            })
            .collect()
    } else {
        vec![MenuItem::Command {
            id: 0,
            label: duo_reason.unwrap_or_else(|| "Duo isn’t connected.".into()),
            checked: false,
            enabled: false,
        }]
    };
    items.push(MenuItem::Submenu { label: "Displays".into(), items: duo_items, enabled: true });

    items.push(MenuItem::Separator);
    items.push(MenuItem::Command {
        id: CMD_OPEN_SETTINGS,
        label: "Settings…".into(),
        checked: false,
        enabled: true,
    });
    items.push(MenuItem::Command { id: CMD_QUIT, label: "Quit".into(), checked: false, enabled: true });
    items
}

fn show_tray_menu(app: &Rc<RefCell<AppState>>) {
    let (owner, wm_target, shot_target, items) = {
        let mut st = app.borrow_mut();
        st.refresh_monitors();
        let wm_target = st.tracked_target_window(false);
        let shot_target = st.tracked_target_window(true);
        (st.controller, wm_target, shot_target, build_tray_menu(&st, wm_target))
    };
    let Some(pt) = input::cursor_pos() else { return };
    let Some(chosen) = menu::show_popup(owner, pt, &items) else { return };

    match chosen {
        CMD_TOGGLE_SNAP => {
            let mut st = app.borrow_mut();
            let next = !st.settings.value.snap.enabled;
            if let Err(e) = st.settings.update(|s| s.snap.enabled = next) {
                log::warn!("failed to save snap toggle: {e}");
            }
            if !next {
                snap::reset(&mut st, ResetReason::SettingsChanged);
            }
            st.sync_hotkeys();
        }
        CMD_REGION_SHOT => screenshot::open_region_capture(app),
        CMD_WINDOW_SHOT => {
            std::thread::sleep(std::time::Duration::from_millis(60));
            let mut st = app.borrow_mut();
            if let Some(target) = shot_target.filter(|&h| winpos::is_trackable_target(h)) {
                screenshot::capture_window(&mut st, target);
            } else {
                screenshot::capture_foreground_window(&mut st);
            }
        }
        CMD_WINDOW_MENU => {
            if let Some(target) = wm_target {
                window_menu::show_for_target(app, target);
            } else {
                window_menu::show_for_foreground(app);
            }
        }
        CMD_OPEN_SETTINGS => open_settings(app),
        CMD_QUIT => {
            let hwnd = app.borrow().controller;
            destroy(hwnd);
        }
        id if (CMD_EDIT_DISPLAY_BASE..CMD_DUO_BASE).contains(&id) => {
            let idx = (id - CMD_EDIT_DISPLAY_BASE) as usize;
            let mon = app.borrow().monitors.get(idx).cloned();
            if let Some(m) = mon {
                editor::open_for_monitor(app, m);
            }
        }
        id if id >= CMD_DUO_BASE && (id - CMD_DUO_BASE) < Arrangement::ALL.len() as u32 => {
            let arr = Arrangement::ALL[(id - CMD_DUO_BASE) as usize];
            displays::apply_preset(app, arr);
        }
        _ => {}
    }
}

fn handle_tray_command(app: &Rc<RefCell<AppState>>, cmd: TrayCommand) {
    log::info!("IPC command received: {cmd:?}");
    match cmd {
        TrayCommand::Reload => {
            let mut st = app.borrow_mut();
            snap::reset(&mut st, ResetReason::SettingsChanged);
            st.reload_from_disk();
        }
        TrayCommand::OpenSettings => open_settings(app),
        TrayCommand::OpenSettingsPage { page } => match SettingsPage::from_tag(&page) {
            Some(page) => open_settings_page(app, Some(page)),
            None => log::warn!("IPC: ignored OpenSettingsPage with unknown page tag {page:?}"),
        },
        TrayCommand::Quit => {
            let hwnd = app.borrow().controller;
            destroy(hwnd);
        }
        TrayCommand::EditLayout { device } => {
            let mon = {
                let mut st = app.borrow_mut();
                st.refresh_monitors();
                st.monitors
                    .iter()
                    .find(|m| m.device.eq_ignore_ascii_case(&device))
                    .or_else(|| st.monitors.first())
                    .cloned()
            };
            if let Some(m) = mon {
                editor::open_for_monitor(app, m);
            }
        }
        TrayCommand::ResetLayout { device } => {
            let mut st = app.borrow_mut();
            st.refresh_monitors();
            if let Some(m) = st.monitors.iter().find(|m| m.device.eq_ignore_ascii_case(&device)).cloned() {
                if let Some(active) = st.library.active_layout(&m.key).map(|l| l.id) {
                    st.library.remove(active);
                }
                let _ = st.ensure_layout_for(&m);
            }
        }
        TrayCommand::CopyLayout { from, to } => {
            let mut st = app.borrow_mut();
            st.refresh_monitors();
            let src = st.monitors.iter().find(|m| m.device.eq_ignore_ascii_case(&from)).cloned();
            let dst = st.monitors.iter().find(|m| m.device.eq_ignore_ascii_case(&to)).cloned();
            if let (Some(src), Some(dst)) = (src, dst) {
                if let Some(layout) = st.ensure_layout_for(&src) {
                    match st.library.copy_and_activate(layout.id, &dst.key, Some(dst.usable_local())) {
                        Ok(_) => st.save_library(),
                        Err(e) => log::warn!("copy layout failed: {e}"),
                    }
                }
            }
        }
        TrayCommand::ApplyDuoPreset { arrangement } => displays::apply_preset(app, arrangement),
        TrayCommand::IdentifyScreens => displays::identify_screens(&mut app.borrow_mut()),
        TrayCommand::UndoDuoRestore => displays::undo_last_restore(app),
        TrayCommand::SwapDuoScreens => displays::swap_duo_screens(&mut app.borrow_mut()),
        TrayCommand::CaptureRegion => screenshot::open_region_capture(app),
        TrayCommand::CaptureWindow => screenshot::capture_tracked_window(&mut app.borrow_mut()),
        TrayCommand::ShowWindowMenu => window_menu::show_for_foreground(app),
        TrayCommand::ResizeTargetAspect { id, keep } => {
            screenshot::resize_foreground_to_aspect(&mut app.borrow_mut(), &id, keep);
        }
        TrayCommand::ResizeTargetPreset { id } => {
            screenshot::resize_foreground_to_preset(&mut app.borrow_mut(), &id);
        }
        TrayCommand::ResizeTargetCustom { width, height } => {
            screenshot::resize_foreground_to_custom(&mut app.borrow_mut(), width, height);
        }
        TrayCommand::OpenLogsFolder => {
            let _ = paths::open_folder(&paths::logs_dir());
        }
        TrayCommand::OpenScreenshotsFolder => {
            let _ = paths::open_folder(&paths::screenshots_dir());
        }
        TrayCommand::RepairStores => {
            let mut st = app.borrow_mut();
            let _ = st.settings.repair();
            let _ = st.layouts.repair();
            let _ = st.profiles.repair();
        }
        TrayCommand::SetFlyoutTab { tab } => app.borrow_mut().remember_flyout_tab(tab),
        TrayCommand::SimulateHang { millis } => {
            let ms = millis.clamp(MIN_SIMULATE_HANG_MS, MAX_SIMULATE_HANG_MS);
            log::warn!("dev: simulating UI thread hang for {ms} ms");
            std::thread::sleep(std::time::Duration::from_millis(u64::from(ms)));
            log::warn!("dev: simulated UI thread hang complete");
        }
    }
}

fn handle_watchdog(st: &mut AppState) {
    let now = now_ms();
    if st.retired_input_thread.as_mut().is_some_and(|r| r.try_reap()) {
        st.retired_input_thread = None;
        log::info!("parked input thread has exited");
    }
    // At most one recovery attempt per tick (each may block for up to the 3 s thread start).
    if st.input_thread.is_none() {
        log::warn!("recovery: input thread missing; starting input thread");
        try_recover_input_thread(st, RecoveryTrigger::Watchdog, false, "watchdog missing thread");
    } else if let Some(HealthAction::RestartInputThread) = st.health.check_input_thread(now) {
        log::warn!("recovery: input thread unresponsive to ping; restarting input thread");
        snap::reset(st, ResetReason::Watchdog);
        try_recover_input_thread(st, RecoveryTrigger::Watchdog, false, "watchdog ping timeout");
    } else if !send_ping(st, now) {
        log::warn!("recovery: PostThreadMessage ping failed; restarting input thread");
        snap::reset(st, ResetReason::Watchdog);
        try_recover_input_thread(st, RecoveryTrigger::Watchdog, false, "watchdog ping failed");
    }
    snap::handle_session_tick(st);
    let panics = guard::caught_panics();
    if panics > st.reported_panics {
        log::warn!("watchdog: {} new FFI panic(s) contained ({panics} total)", panics - st.reported_panics);
        st.reported_panics = panics;
    }
}

fn recover_system_event(st: &mut AppState, reason: ResetReason, label: &str) {
    log::info!("recovery ({label}): resetting drag state and re-registering hooks");
    snap::reset(st, reason);
    try_recover_input_thread(st, RecoveryTrigger::SystemEvent, true, label);
    st.refresh_monitors();
}

fn refresh_theme_and_tray(st: &mut AppState) {
    let _ = theme::apply_menu_theme(!theme::is_app_light_theme());
    let light = theme::is_system_light_theme();
    let accent = theme::accent_color();
    if light != st.system_light || accent != st.accent {
        st.system_light = light;
        st.accent = accent;
        if let (Some(tray), Some(icon)) = (st.tray.as_mut(), build_tray_icon(light, accent)) {
            tray.set_icon(icon);
        }
    }
}

struct IpcWindowHandler {
    app: Rc<RefCell<AppState>>,
    /// Commands from the settings process. WM_COPYDATA only enqueues (the sender is blocked in
    /// SendMessageTimeoutW); a short timer drains the queue once AppState is free, so a long
    /// action (e.g. the 15 s Keep/Revert dialog) never blocks the settings window or re-enters
    /// a held borrow.
    queue: RefCell<std::collections::VecDeque<TrayCommand>>,
}

const TIMER_IPC_DRAIN: usize = 0x4E57;

impl WindowHandler for IpcWindowHandler {
    fn on_message(&self, hwnd: Hwnd, msg: u32, wparam: usize, lparam: isize) -> Option<isize> {
        if msg == WM_COPYDATA {
            if let Some(cmd) = decode_copydata(lparam) {
                if !cmd.allowed_in(crate::cli::DEV_BUILD) {
                    // Not acknowledged, so the sender reports a failure.
                    log::warn!("IPC: ignored dev-only command {cmd:?} (release build)");
                    return Some(0);
                }
                if let Ok(mut q) = self.queue.try_borrow_mut() {
                    if q.len() < 64 {
                        q.push_back(cmd);
                    }
                }
                set_timer(hwnd, TIMER_IPC_DRAIN, 10);
                return Some(1);
            }
            return Some(0);
        }
        if msg == WM_TIMER && wparam == TIMER_IPC_DRAIN {
            if self.app.try_borrow_mut().is_err() {
                return Some(0); // busy in a modal loop; the timer fires again
            }
            kill_timer(hwnd, TIMER_IPC_DRAIN);
            loop {
                let next = match self.queue.try_borrow_mut() {
                    Ok(mut q) => q.pop_front(),
                    Err(_) => None,
                };
                let Some(cmd) = next else { break };
                handle_tray_command(&self.app, cmd);
            }
            return Some(0);
        }
        None
    }
}

struct ControllerHandler {
    app: Rc<RefCell<AppState>>,
    taskbar_created: u32,
    /// Set when a resume/unlock/display/settings event arrived while AppState was busy.
    pending_recovery: Cell<bool>,
    /// Set when `TaskbarCreated` arrived while AppState was busy (or while the icon was being
    /// restored). Kept apart from `pending_recovery`: only this event may touch the tray icon.
    pending_taskbar_created: Cell<bool>,
    /// A tray restore is in progress (Shell_NotifyIconW can dispatch inbound sent messages).
    restoring_tray: Cell<bool>,
    /// `AppState::finish_deferred_startup` has not run yet.
    startup_pending: Cell<bool>,
    /// Background hang watchdog started inside `WM_NB_DEFERRED` (kept alive by `run_tray_app`
    /// until after `run_message_loop` exits).
    hang_watchdog: Rc<RefCell<Option<HangWatchdog>>>,
}

impl ControllerHandler {
    /// Re-adds or refreshes the tray icon after `TaskbarCreated`, or creates it when it could
    /// not be added at startup (e.g. launched at sign-in before the taskbar existed). The icon
    /// is taken out of AppState so no borrow is held across Shell_NotifyIconW.
    fn restore_tray_icon(&self) {
        if self.restoring_tray.replace(true) {
            self.pending_taskbar_created.set(true);
            return;
        }
        let (tray, light, accent, owner) = {
            let mut st = self.app.borrow_mut();
            (st.tray.take(), st.system_light, st.accent, st.controller)
        };
        let tray = match tray {
            Some(mut tray) => {
                match tray.ensure_present() {
                    Ok(outcome) => log::info!("tray icon after TaskbarCreated: {outcome:?}"),
                    Err(e) => log::error!("failed to restore tray icon: {e}"),
                }
                Some(tray)
            }
            None => build_tray_icon(light, accent).and_then(|icon| {
                TrayIcon::add(owner, WM_NB_TRAY, TRAY_TOOLTIP, icon)
                    .map_err(|e| log::error!("failed to add tray icon: {e}"))
                    .ok()
            }),
        };
        self.app.borrow_mut().tray = tray;
        self.restoring_tray.set(false);
    }

    fn finish_startup(&self) {
        if self.startup_pending.replace(false) {
            {
                let mut st = self.app.borrow_mut();
                if let Some(it) = st.input_thread.as_ref() {
                    let _ = it.enable_foreground_tracking();
                }
                st.finish_deferred_startup();
            }
            let mut wd = self.hang_watchdog.borrow_mut();
            if wd.is_none() {
                *wd = Some(HangWatchdog::start(paths::reports_dir(), "newborg-win-utils"));
            }
        }
    }

    fn on_message_while_busy(&self, hwnd: Hwnd, msg: u32, wparam: usize) -> Option<isize> {
        match msg {
            WM_POWERBROADCAST | WM_WTSSESSION_CHANGE | WM_DISPLAYCHANGE | WM_DPICHANGED
            | WM_SETTINGCHANGE => {
                self.pending_recovery.set(true);
                Some(if msg == WM_POWERBROADCAST { 1 } else { 0 })
            }
            WM_TIMER => {
                // One-shot timers must not be lost; periodic ones simply run on the next tick.
                if wparam == TIMER_TOAST_HIDE
                    || wparam == TIMER_TOPOLOGY_SETTLE
                    || wparam == TIMER_IDENTIFY_HIDE
                    || wparam == TIMER_ACTION_TOAST_HIDE
                    || wparam == TIMER_WER_HARVEST
                {
                    set_timer(hwnd, wparam, 250);
                }
                Some(0)
            }
            m if m == self.taskbar_created && self.taskbar_created != 0 => {
                self.pending_taskbar_created.set(true);
                Some(0)
            }
            WM_NB_MOVESIZE | WM_NB_POINTER | WM_NB_LL_STATUS | WM_NB_PONG | WM_NB_TRAY
            | WM_NB_OPEN_SETTINGS | WM_NB_FOREGROUND | WM_NB_FLYOUT_CLOSED | WM_NB_UNDO_DUO | WM_HOTKEY
            | WM_NB_DEFERRED => {
                // WM_NB_DEFERRED(DEFERRED_STARTUP) is retried by the next watchdog tick.
                Some(0)
            }
            _ => None,
        }
    }
}

impl WindowHandler for ControllerHandler {
    fn on_message(&self, hwnd: Hwnd, msg: u32, wparam: usize, lparam: isize) -> Option<isize> {
        // Re-entrancy guard: a modal loop (popup menu, message box, Keep/Revert dialog) started
        // while AppState was borrowed dispatches messages back into this window procedure.
        // Never panic on a nested borrow: skip work that will be redone, and remember system
        // events so the next watchdog tick performs their recovery.
        if self.app.try_borrow_mut().is_err() {
            return self.on_message_while_busy(hwnd, msg, wparam);
        }
        if msg == self.taskbar_created && self.taskbar_created != 0 {
            log::info!("recovery: TaskbarCreated received; restoring tray icon");
            self.restore_tray_icon();
            return Some(0);
        }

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
                let mut st = self.app.borrow_mut();
                // Only the answer to the latest ping counts: a late pong from a replaced (parked)
                // thread or an older ping must not confirm a recovery attempt.
                if wparam == st.ping_seq {
                    st.health.pong();
                    st.recovery.record_healthy(RecoveryTarget::InputThread);
                }
                Some(0)
            }
            WM_NB_OPEN_SETTINGS => {
                open_settings(&self.app);
                Some(0)
            }
            WM_NB_FOREGROUND => {
                let root = winpos::root_window(Hwnd(lparam));
                if winpos::is_trackable_target(root) {
                    self.app.borrow_mut().last_foreground_target = Some(root);
                }
                Some(0)
            }
            WM_NB_FLYOUT_CLOSED => {
                self.app.borrow_mut().last_flyout_closed_ms = Some(now_ms());
                Some(0)
            }
            WM_NB_UNDO_DUO => {
                displays::undo_last_restore(&self.app);
                Some(0)
            }
            WM_NB_DEFERRED => {
                if wparam == DEFERRED_STARTUP {
                    self.finish_startup();
                }
                Some(0)
            }
            WM_NB_TRAY => {
                let event = u32::from(loword(lparam as usize));
                match event {
                    WM_LBUTTONUP | NIN_SELECT | NIN_KEYSELECT => {
                        toggle_flyout(&self.app);
                    }
                    WM_RBUTTONUP | WM_CONTEXTMENU => {
                        if let Some(fh) = find_flyout_window() {
                            flyout::close_window(fh);
                        }
                        show_tray_menu(&self.app);
                    }
                    _ => {}
                }
                Some(0)
            }
            WM_HOTKEY => {
                if let Some(action) = HotkeyAction::from_id(wparam as i32) {
                    match action {
                        HotkeyAction::WindowCapture => {
                            screenshot::capture_foreground_window(&mut self.app.borrow_mut())
                        }
                        HotkeyAction::RegionCapture => screenshot::open_region_capture(&self.app),
                        HotkeyAction::WindowMenu => window_menu::show_for_foreground(&self.app),
                        HotkeyAction::LayoutEditor => {
                            let mon = {
                                let mut st = self.app.borrow_mut();
                                st.refresh_monitors();
                                let pt = input::cursor_pos();
                                pt.and_then(|p| newborg_core::display::monitor_at(&st.monitors, p).cloned())
                                    .or_else(|| st.monitors.first().cloned())
                            };
                            if let Some(m) = mon {
                                editor::open_for_monitor(&self.app, m);
                            }
                        }
                    }
                }
                Some(0)
            }
            WM_TIMER => {
                match wparam {
                    TIMER_WATCHDOG => {
                        self.finish_startup();
                        if self.pending_taskbar_created.replace(false) {
                            log::info!("recovery: deferred TaskbarCreated; restoring tray icon");
                            self.restore_tray_icon();
                        }
                        let mut st = self.app.borrow_mut();
                        if self.pending_recovery.replace(false) {
                            recover_system_event(
                                &mut st,
                                ResetReason::DisplayChange,
                                "deferred system event",
                            );
                            refresh_theme_and_tray(&mut st);
                        }
                        handle_watchdog(&mut st);
                    }
                    TIMER_SESSION => snap::handle_session_tick(&mut self.app.borrow_mut()),
                    TIMER_FALLBACK_POLL => snap::handle_fallback_poll(&mut self.app.borrow_mut()),
                    TIMER_PLACEMENT_VERIFY => snap::handle_placement_verify(&mut self.app.borrow_mut()),
                    TIMER_TOAST_HIDE => {
                        kill_timer(hwnd, TIMER_TOAST_HIDE);
                        self.app.borrow_mut().toast.hide();
                    }
                    TIMER_IDENTIFY_HIDE => {
                        kill_timer(hwnd, TIMER_IDENTIFY_HIDE);
                        self.app.borrow_mut().identify_overlays.hide();
                    }
                    TIMER_ACTION_TOAST_HIDE => {
                        kill_timer(hwnd, TIMER_ACTION_TOAST_HIDE);
                        self.app.borrow_mut().action_toast.hide();
                    }
                    TIMER_WER_HARVEST => {
                        // One-shot 60 s after tray start: harvest WER Report.wer on a background
                        // thread so startup and the UI thread are never blocked (no polling).
                        kill_timer(hwnd, TIMER_WER_HARVEST);
                        if let Some(archive_dir) = paths::wer_report_archive_dir() {
                            let reports_dir = paths::reports_dir();
                            let state_dir = paths::local_state_dir();
                            let _ = std::thread::Builder::new().name("newborg-wer-harvest".into()).spawn(
                                move || {
                                    let count = harvest_wer_reports(&archive_dir, &reports_dir, &state_dir);
                                    if count > 0 {
                                        log::info!("diagnostics: harvested {count} WER report(s)");
                                    }
                                },
                            );
                        }
                    }
                    TIMER_TOPOLOGY_SETTLE => {
                        let fire = {
                            let mut st = self.app.borrow_mut();
                            let now = now_ms();
                            if st.topology_settler.fire_time().is_some_and(|t| now >= t) {
                                st.topology_settler.reset();
                                true
                            } else {
                                false
                            }
                        };
                        if fire {
                            kill_timer(hwnd, TIMER_TOPOLOGY_SETTLE);
                            {
                                let mut st = self.app.borrow_mut();
                                recover_system_event(&mut st, ResetReason::DisplayChange, "display change");
                                st.record_display_names();
                            }
                            displays::handle_topology_settled(&self.app);
                        }
                    }
                    _ => {}
                }
                Some(0)
            }
            WM_POWERBROADCAST => {
                if wparam as u32 == PBT_APMRESUMEAUTOMATIC || wparam as u32 == PBT_APMRESUMESUSPEND {
                    let mut st = self.app.borrow_mut();
                    recover_system_event(&mut st, ResetReason::Resume, "power resume");
                    st.topology_settler.note(now_ms());
                    set_timer(hwnd, TIMER_TOPOLOGY_SETTLE, 250);
                }
                Some(1)
            }
            WM_WTSSESSION_CHANGE => {
                if wparam as u32 == WTS_SESSION_UNLOCK {
                    recover_system_event(&mut self.app.borrow_mut(), ResetReason::Unlock, "session unlock");
                }
                Some(0)
            }
            WM_DISPLAYCHANGE => {
                let mut st = self.app.borrow_mut();
                st.topology_settler.note(now_ms());
                set_timer(hwnd, TIMER_TOPOLOGY_SETTLE, 250);
                Some(0)
            }
            WM_DPICHANGED => {
                recover_system_event(&mut self.app.borrow_mut(), ResetReason::DisplayChange, "DPI change");
                Some(0)
            }
            WM_SETTINGCHANGE => {
                let mut st = self.app.borrow_mut();
                refresh_theme_and_tray(&mut st);
                st.refresh_monitors();
                Some(0)
            }
            WM_CLOSE => {
                destroy(hwnd);
                Some(0)
            }
            WM_DESTROY => {
                kill_timer(hwnd, TIMER_WATCHDOG);
                kill_timer(hwnd, TIMER_SESSION);
                kill_timer(hwnd, TIMER_FALLBACK_POLL);
                kill_timer(hwnd, TIMER_PLACEMENT_VERIFY);
                kill_timer(hwnd, TIMER_TOAST_HIDE);
                kill_timer(hwnd, TIMER_IDENTIFY_HIDE);
                kill_timer(hwnd, TIMER_ACTION_TOAST_HIDE);
                kill_timer(hwnd, TIMER_TOPOLOGY_SETTLE);
                kill_timer(hwnd, TIMER_WER_HARVEST);
                unregister_session_notification(hwnd);
                let mut st = self.app.borrow_mut();
                snap::reset(&mut st, ResetReason::Shutdown);
                st.overlays.destroy_all();
                st.toast.destroy();
                st.identify_overlays.destroy();
                st.action_toast.destroy();
                st.hotkeys = None;
                st.tray = None;
                if let Some(it) = st.input_thread.take() {
                    it.stop();
                }
                st.retired_input_thread = None;
                if !st.ipc_hwnd.is_null() {
                    destroy(st.ipc_hwnd);
                    st.ipc_hwnd = Hwnd::NULL;
                }
                log::info!("shutting down cleanly (contained FFI panics: {})", guard::caught_panics());
                quit(0);
                Some(0)
            }
            _ => None,
        }
    }
}

/// Initializes the controller window, `NewborgWinUtils.Tray` IPC window, tray icon, hotkeys,
/// input thread, and watchdog timer, then runs the main Win32 message loop.
pub fn run_tray_app() -> i32 {
    let app = Rc::new(RefCell::new(AppState::load(true)));
    let hang_watchdog: Rc<RefCell<Option<HangWatchdog>>> = Rc::new(RefCell::new(None));
    let taskbar_created = taskbar_created_message();

    let ctrl_spec =
        WindowSpec { class_name: CONTROLLER_CLASS, title: "Newborg Win Utils", ..Default::default() };
    let ctrl_hwnd = match create_window(
        &ctrl_spec,
        Rc::new(ControllerHandler {
            app: Rc::clone(&app),
            taskbar_created,
            pending_recovery: Cell::new(false),
            pending_taskbar_created: Cell::new(false),
            restoring_tray: Cell::new(false),
            startup_pending: Cell::new(true),
            hang_watchdog: Rc::clone(&hang_watchdog),
        }),
    ) {
        Ok(h) => h,
        Err(e) => {
            log::error!("failed to create controller window: {e}");
            return 1;
        }
    };

    let ipc_spec =
        WindowSpec { class_name: TRAY_IPC_CLASS, title: "", message_only: true, ..Default::default() };
    let ipc_hwnd = match create_window(
        &ipc_spec,
        Rc::new(IpcWindowHandler { app: Rc::clone(&app), queue: RefCell::new(Default::default()) }),
    ) {
        Ok(h) => h,
        Err(e) => {
            log::error!("failed to create IPC message window: {e}");
            Hwnd::NULL
        }
    };

    let menus_dark = !theme::is_app_light_theme();
    if !theme::apply_menu_theme(menus_dark) {
        log::info!("dark-aware menus unavailable; using classic menus");
    }
    {
        let mut st = app.borrow_mut();
        st.controller = ctrl_hwnd;
        st.ipc_hwnd = ipc_hwnd;
        let _ = register_session_notification(ctrl_hwnd);

        if let Some(icon) = build_tray_icon(st.system_light, st.accent) {
            match TrayIcon::add(ctrl_hwnd, WM_NB_TRAY, TRAY_TOOLTIP, icon) {
                Ok(tray) => st.tray = Some(tray),
                Err(e) => log::error!("failed to add tray icon: {e}"),
            }
        }
        // Everything not needed for the icon (display baseline, foreground target,
        // hotkeys-status.json, foreground WinEvent hook, HangWatchdog) runs from this message once
        // the loop starts.
        post(ctrl_hwnd, WM_NB_DEFERRED, DEFERRED_STARTUP, 0);

        st.hotkeys = Some(HotkeySet::new(ctrl_hwnd));
        st.register_hotkeys();

        spawn_input_thread_inner(&mut st, false);
        set_timer(ctrl_hwnd, TIMER_WATCHDOG, 5_000);
        set_timer(ctrl_hwnd, TIMER_WER_HARVEST, WER_HARVEST_DELAY_MS);
    }

    log::info!("Newborg Win Utils v{} (build {}) ready", newborg_core::VERSION, newborg_core::BUILD_COMMIT);
    let code = newborg_platform::window::run_message_loop();
    // WM_QUIT can also arrive without WM_DESTROY of the controller (e.g. re-posted by a modal
    // loop); make sure the tray icon is removed (NIM_DELETE in TrayIcon::drop) in every case.
    if let Ok(mut st) = app.try_borrow_mut() {
        st.tray = None;
    }
    destroy(ctrl_hwnd);
    drop(hang_watchdog.borrow_mut().take());
    code
}
