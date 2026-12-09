//! Fluent WinUI 3 settings UI built with `windows-reactor` 0.100.
//! Follows Windows 11 Settings guidelines: NavigationView left rail, 8 px spacing grid,
//! rounded cards (`CardBackground` / `CardStroke`), compact buttons, readable at 100–175% DPI.

use crate::data::{
    CAPS_UNRECOGNISED, CapsDone, CapsNotice, CapsView, DisplayRow, DuoSummary, GridSource, PendingPaste,
    SettingsModel,
};
use newborg_core::conflicts::FancyZonesConflict;
use newborg_core::duo::{self, Arrangement};
use newborg_core::features::{self, Module};
use newborg_core::flyout::{self, DuoBadgeKind, ThemeOverride};
use newborg_core::gridtransfer::ADJUSTED_NOTE;
use newborg_core::hotkeys::{self, HotkeyAction, WindowMenuShortcut};
use newborg_core::ipc::TrayCommand;
use newborg_core::layout_rows;
use newborg_core::library::ImportConflict;
use newborg_core::screenshot::{AspectRatio, WindowSizePreset};
use newborg_core::settings::SnapModifier;
use newborg_core::update::{self, UpdateCheckResult};
use newborg_core::window_menu::EXACT_SIZE_TITLE;
use newborg_platform::process::SETTINGS_WINDOW_TITLE;
use newborg_platform::{flyout as plat_flyout, input, monitors, paths};
use windows_reactor::*;

/// The Settings pages; the tags (`--page`, navigation item tags) live in core so the tray can
/// validate them too.
pub use newborg_core::flyout::SettingsPage as Page;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingsInit {
    pub page: Page,
    pub theme: Option<ThemeOverride>,
}

impl Default for SettingsInit {
    fn default() -> Self {
        SettingsInit { page: Page::General, theme: None }
    }
}

pub(crate) fn window_theme_of(override_theme: Option<ThemeOverride>) -> WindowTheme {
    match override_theme {
        Some(ThemeOverride::Light) => WindowTheme::Light,
        Some(ThemeOverride::Dark) => WindowTheme::Dark,
        None => WindowTheme::System,
    }
}

#[derive(Clone, Debug)]
pub enum Msg {
    SelectPage(Option<String>),
    Refresh,
    DismissNotice,
    // General
    ToggleModule(Module, bool),
    TogglePlaySounds(bool),
    ToggleStartup(bool),
    OpenLogs,
    RepairStores,
    ToggleCaps2Ctrl(bool),
    /// Posted back from the worker thread that ran the elevated helper.
    Caps2CtrlDone(CapsDone),
    DismissCapsNotice,
    SignOut,
    // Snap
    ToggleSnap(bool),
    SetModifier(Option<usize>),
    /// The FancyZones warning's button.
    UseModifier(SnapModifier),
    ToggleOverlay(bool),
    ToggleZoneNumbers(bool),
    SetBand(f64),
    EditLayout(String),
    ResetLayout(String),
    CopyLayout {
        from: GridSource,
        to: String,
    },
    /// "Copy Grid": the row's grid as JSON on the clipboard.
    CopyGrid(GridSource),
    /// "Paste Grid…" on a connected row (device).
    PasteGrid(String),
    ApplyPaste,
    CancelPaste,
    UndoGrid,
    DismissUndo,
    DismissRowNotice,
    ImportLayouts,
    ImportConflictChoice(ContentDialogResult),
    ExportAllLayouts,
    DismissImportExportNotice,
    ToggleImportExportDetails(bool),
    /// One-shot post-layout focus + bring-into-view for Snap feedback bars (N1).
    FocusSnapFeedback(u64),
    // Screenshot
    ToggleScreenshot(bool),
    ToggleSaveToPictures(bool),
    ToggleCaptureAfterResize(bool),
    ToggleToast(bool),
    SetRegionAspect(Option<usize>),
    OpenScreenshots,
    ToggleHotkey(HotkeyAction, bool),
    SetHotkeyCombo(HotkeyAction, Option<usize>),
    // Window Menu
    ToggleWindowMenu(bool),
    SetWindowMenuShortcut(Option<usize>),
    RefreshHotkeyStatus,
    // Displays
    ToggleDisplays(bool),
    ApplyDuo(Arrangement),
    IdentifyDuoScreens,
    PickDuoUpper(Option<usize>),
    PickDuoLower(Option<usize>),
    SaveDuoScreens,
    ForgetDuoScreens,
    SwapDuo,
    ToggleDuoAutoRestore(bool),
    SetTopStripOffset(f64),
    CopyDisplayDiagnostics,
    OpenDisplaySettings,
    // About & Updates
    CheckForUpdates,
    UpdatesChecked(UpdateCheckResult),
    OpenUrl(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SnapFocusTarget {
    ImportExport,
    PasteConfirm,
    RowNoticeButton,
    RowNoticeLink,
    Undo,
}

pub struct SettingsApp {
    page: Page,
    model: SettingsModel,
    initial_client_dip: (f64, f64),
    snap_focus_seq: u64,
    snap_focus_target: Option<SnapFocusTarget>,
    import_export_focus: ElementRef<Button>,
    paste_apply_focus: ElementRef<Button>,
    row_notice_btn_focus: ElementRef<Button>,
    row_notice_link_focus: ElementRef<HyperlinkButton>,
    undo_focus: ElementRef<Button>,
}

impl SettingsApp {
    fn compute_initial_client_dip() -> (f64, f64) {
        let geoms = monitors::enumerate_geometry();
        let pairs: Vec<(newborg_core::geometry::PixelRect, bool)> =
            geoms.iter().map(|(b, _, _, p)| (*b, *p)).collect();
        let cursor = input::cursor_pos();
        let idx = flyout::pick_flyout_monitor_index(&pairs, None, cursor);
        if let Some((_, work, scale, _)) = idx.and_then(|i| geoms.get(i).copied()) {
            flyout::settings_initial_client_dip(work, scale)
        } else {
            flyout::SETTINGS_PREFERRED_SIZE_DIP
        }
    }

    /// Schedules focus on a newly revealed Snap feedback bar after WinUI lays it out, so
    /// `ScrollViewer.BringIntoViewOnFocusChange` scrolls it into view and keyboard/UIA users land
    /// directly on its primary button.
    fn request_snap_focus(
        &mut self,
        target: SnapFocusTarget,
        delay_ms: u64,
        context: &ComponentContext<Self>,
    ) {
        self.snap_focus_seq = self.snap_focus_seq.wrapping_add(1).max(1);
        self.snap_focus_target = Some(target);
        let seq = self.snap_focus_seq;
        context.spawn_background_with_rejection(
            move |_cancel| {
                std::thread::sleep(std::time::Duration::from_millis(delay_ms));
                Msg::FocusSnapFeedback(seq)
            },
            Msg::FocusSnapFeedback(seq),
        );
    }

    fn clear_snap_focus(&mut self) {
        self.snap_focus_target = None;
    }

    fn apply_snap_focus(&self, target: SnapFocusTarget) {
        let _ = match target {
            SnapFocusTarget::ImportExport => self.import_export_focus.request_focus(),
            SnapFocusTarget::PasteConfirm => self.paste_apply_focus.request_focus(),
            SnapFocusTarget::RowNoticeButton => self.row_notice_btn_focus.request_focus(),
            SnapFocusTarget::RowNoticeLink => self.row_notice_link_focus.request_focus(),
            SnapFocusTarget::Undo => self.undo_focus.request_focus(),
        };
    }

    fn row_notice_focus_target(&self) -> Option<SnapFocusTarget> {
        self.model.row_notice.as_ref().map(|n| {
            if n.link.is_some() { SnapFocusTarget::RowNoticeLink } else { SnapFocusTarget::RowNoticeButton }
        })
    }
}

impl Component for SettingsApp {
    type Input = SettingsInit;
    type Message = Msg;

    fn create(input: &SettingsInit, _context: &ComponentContext<Self>) -> Self {
        SettingsApp {
            page: input.page,
            model: SettingsModel::load(input.theme),
            initial_client_dip: Self::compute_initial_client_dip(),
            snap_focus_seq: 0,
            snap_focus_target: None,
            import_export_focus: ElementRef::new(),
            paste_apply_focus: ElementRef::new(),
            row_notice_btn_focus: ElementRef::new(),
            row_notice_link_focus: ElementRef::new(),
            undo_focus: ElementRef::new(),
        }
    }

    fn update(&mut self, msg: Msg, context: &ComponentContext<Self>) {
        match msg {
            Msg::SelectPage(Some(tag)) => {
                self.page = Page::from_tag(&tag).unwrap_or(Page::General);
                self.clear_snap_focus();
                self.model.refresh_hardware();
                match self.page {
                    Page::Snap => self.model.refresh_conflicts(),
                    Page::General => self.model.refresh_keyboard(),
                    Page::WindowMenu | Page::Screenshot => self.model.refresh_hotkey_status(),
                    Page::About => self.model.refresh_diagnostics(),
                    _ => {}
                }
            }
            Msg::SelectPage(None) => {}
            Msg::Refresh => self.model.refresh_hardware(),
            Msg::DismissNotice => self.model.notice = None,
            Msg::ToggleModule(module, on) => {
                self.model.save_and_notify(|s| module.set_enabled(s, on));
                if module == Module::Displays {
                    self.model.refresh_hardware();
                }
                if matches!(module, Module::WindowMenu | Module::Screenshot | Module::Snap) {
                    schedule_hotkey_status_refresh(context);
                }
            }
            Msg::TogglePlaySounds(on) => self.model.save_and_notify(|s| s.feedback.play_sounds = on),
            Msg::ToggleStartup(on) => self.model.toggle_startup(on),
            Msg::OpenLogs => self.model.open_logs(),
            Msg::RepairStores => self.model.repair_stores(),
            Msg::ToggleCaps2Ctrl(on) => {
                if let Some(job) = self.model.begin_caps2ctrl(on) {
                    // UAC and the helper run on the thread pool; the window keeps painting and the
                    // result comes back as a message. If the window closes first, the helper still
                    // finishes on its own (the registry is the source of truth next time).
                    let fallback = CapsDone {
                        enable: job.enable,
                        replaced: job.replaced,
                        result: Err("the background task could not be started".into()),
                    };
                    context.spawn_background_with_rejection(
                        move |_cancel| Msg::Caps2CtrlDone(job.run()),
                        Msg::Caps2CtrlDone(fallback),
                    );
                }
            }
            Msg::Caps2CtrlDone(done) => self.model.finish_caps2ctrl(done),
            Msg::DismissCapsNotice => self.model.caps_notice = None,
            Msg::SignOut => self.model.sign_out(),
            Msg::ToggleSnap(on) => {
                self.model.save_and_notify(|s| s.snap.enabled = on);
                schedule_hotkey_status_refresh(context);
            }
            Msg::SetModifier(Some(idx)) => {
                if let Some(&m) = SnapModifier::ALL.get(idx) {
                    self.model.save_and_notify(|s| s.snap.modifier = m);
                }
            }
            Msg::SetModifier(None) => {}
            Msg::UseModifier(m) => self.model.save_and_notify(|s| s.snap.modifier = m),
            Msg::ToggleOverlay(on) => self.model.save_and_notify(|s| s.snap.show_overlay = on),
            Msg::ToggleZoneNumbers(on) => self.model.save_and_notify(|s| s.snap.show_zone_numbers = on),
            Msg::SetBand(v) => self.model.save_and_notify(|s| s.snap.band = v.round() as i32),
            Msg::EditLayout(device) => self.model.notify_tray(&TrayCommand::EditLayout { device }),
            Msg::ResetLayout(device) => self.model.reset_layout(&device),
            Msg::CopyLayout { from, to } => {
                self.model.copy_layout(&from, &to);
                if self.model.undo.is_some() {
                    self.request_snap_focus(SnapFocusTarget::Undo, 80, context);
                } else if let Some(target) = self.row_notice_focus_target() {
                    self.request_snap_focus(target, 80, context);
                }
            }
            Msg::CopyGrid(source) => {
                self.model.copy_grid_to_clipboard(&source);
                if let Some(target) = self.row_notice_focus_target() {
                    self.request_snap_focus(target, 80, context);
                }
            }
            Msg::PasteGrid(device) => {
                self.model.paste_grid(&device);
                if self.model.pending_paste.is_some() {
                    self.request_snap_focus(SnapFocusTarget::PasteConfirm, 80, context);
                } else if let Some(target) = self.row_notice_focus_target() {
                    self.request_snap_focus(target, 80, context);
                }
            }
            Msg::ApplyPaste => {
                self.model.apply_paste();
                if self.model.undo.is_some() {
                    self.request_snap_focus(SnapFocusTarget::Undo, 80, context);
                } else if let Some(target) = self.row_notice_focus_target() {
                    self.request_snap_focus(target, 80, context);
                }
            }
            Msg::CancelPaste => {
                self.model.cancel_paste();
                self.clear_snap_focus();
            }
            Msg::UndoGrid => {
                self.model.undo_grid();
                if let Some(target) = self.row_notice_focus_target() {
                    self.request_snap_focus(target, 80, context);
                }
            }
            Msg::DismissUndo => {
                self.model.undo = None;
                self.clear_snap_focus();
            }
            Msg::DismissRowNotice => {
                self.model.row_notice = None;
                self.clear_snap_focus();
            }
            Msg::ImportLayouts => {
                self.model.import_layouts();
                if self.model.import_export_notice.is_some() {
                    self.request_snap_focus(SnapFocusTarget::ImportExport, 80, context);
                }
            }
            Msg::ImportConflictChoice(res) => {
                let strategy = match res {
                    ContentDialogResult::Primary => Some(ImportConflict::Duplicate),
                    ContentDialogResult::Secondary => Some(ImportConflict::Replace),
                    _ => None,
                };
                self.model.resolve_import(strategy);
                if self.model.import_export_notice.is_some() {
                    // Let ContentDialog finish closing and restoring focus before moving focus to the bar.
                    self.request_snap_focus(SnapFocusTarget::ImportExport, 120, context);
                }
            }
            Msg::ExportAllLayouts => {
                self.model.export_all_layouts();
                if self.model.import_export_notice.is_some() {
                    self.request_snap_focus(SnapFocusTarget::ImportExport, 80, context);
                }
            }
            Msg::DismissImportExportNotice => {
                self.model.import_export_notice = None;
                self.clear_snap_focus();
            }
            Msg::ToggleImportExportDetails(open) => {
                if let Some(n) = self.model.import_export_notice.as_mut() {
                    n.details_open = open;
                }
            }
            Msg::FocusSnapFeedback(seq) => {
                if self.page == Page::Snap
                    && self.snap_focus_seq == seq
                    && let Some(target) = self.snap_focus_target.take()
                {
                    self.apply_snap_focus(target);
                }
            }
            Msg::ToggleScreenshot(on) => {
                self.model.save_and_notify(|s| s.screenshot.enabled = on);
                schedule_hotkey_status_refresh(context);
            }
            Msg::ToggleSaveToPictures(on) => {
                self.model.save_and_notify(|s| s.screenshot.save_to_pictures = on)
            }
            Msg::ToggleCaptureAfterResize(on) => {
                self.model.save_and_notify(|s| s.screenshot.capture_after_resize = on)
            }
            Msg::ToggleToast(on) => self.model.save_and_notify(|s| s.screenshot.show_confirmation = on),
            Msg::SetRegionAspect(Some(idx)) => {
                let aspect = if idx == 0 {
                    None
                } else {
                    AspectRatio::standard_presets().get(idx - 1).map(|a| a.id.clone())
                };
                self.model.save_and_notify(|s| s.screenshot.region_aspect = aspect);
            }
            Msg::SetRegionAspect(None) => {}
            Msg::OpenScreenshots => self.model.open_screenshots(),
            Msg::ToggleHotkey(action, on) => {
                self.model.set_hotkey_enabled(action, on);
                schedule_hotkey_status_refresh(context);
            }
            Msg::SetHotkeyCombo(action, Some(idx)) => {
                if let Some(&combo) = action.choices().get(idx) {
                    self.model.set_hotkey_combo(action, combo);
                    schedule_hotkey_status_refresh(context);
                }
            }
            Msg::SetHotkeyCombo(_, None) => {}
            Msg::ToggleWindowMenu(on) => {
                self.model.save_and_notify(|s| s.window_menu.enabled = on);
                schedule_hotkey_status_refresh(context);
            }
            Msg::SetWindowMenuShortcut(Some(idx)) => {
                if let Some(&sc) = WindowMenuShortcut::ALL.get(idx) {
                    self.model.save_and_notify(|s| s.window_menu.shortcut = sc);
                    schedule_hotkey_status_refresh(context);
                }
            }
            Msg::SetWindowMenuShortcut(None) => {}
            Msg::RefreshHotkeyStatus => self.model.refresh_hotkey_status(),
            Msg::ToggleDisplays(on) => {
                self.model.save_and_notify(|s| s.displays.enabled = on);
                self.model.refresh_hardware();
            }
            Msg::ApplyDuo(arr) => self.model.notify_tray(&TrayCommand::ApplyDuoPreset { arrangement: arr }),
            Msg::IdentifyDuoScreens => self.model.identify_duo_screens(),
            Msg::PickDuoUpper(idx) => {
                self.model.duo_pick_upper = idx
                    .and_then(|i| i.checked_sub(1))
                    .and_then(|i| self.model.duo.externals.get(i))
                    .map(|e| e.id);
            }
            Msg::PickDuoLower(idx) => {
                self.model.duo_pick_lower = idx
                    .and_then(|i| i.checked_sub(1))
                    .and_then(|i| self.model.duo.externals.get(i))
                    .map(|e| e.id);
            }
            Msg::SaveDuoScreens => self.model.save_duo_enrollment(),
            Msg::ForgetDuoScreens => self.model.forget_duo_enrollment(),
            Msg::SwapDuo => self.model.swap_duo_enrollment(),
            Msg::ToggleDuoAutoRestore(on) => self.model.set_duo_auto_restore(on),
            Msg::SetTopStripOffset(v) => self.model.set_top_strip_offset(v.round() as i32),
            Msg::CopyDisplayDiagnostics => self.model.copy_display_diagnostics(),
            Msg::OpenDisplaySettings => self.model.open_display_settings(),
            Msg::CheckForUpdates => {
                if !self.model.update_checking {
                    self.model.update_checking = true;
                    let fallback = UpdateCheckResult::Failed(newborg_core::update::MSG_UNREACHABLE.into());
                    context.spawn_background_with_rejection(
                        move |_cancel| Msg::UpdatesChecked(SettingsModel::check_updates_blocking()),
                        Msg::UpdatesChecked(fallback),
                    );
                }
            }
            Msg::UpdatesChecked(res) => {
                self.model.update_checking = false;
                self.model.update_result = Some(res);
            }
            Msg::OpenUrl(url) => self.model.open_update_url(&url),
        }
    }

    fn view(&self, input: &SettingsInit, cx: &mut ViewContext<Self>) -> View {
        let (init_w, init_h) = self.initial_client_dip;
        let min_w = flyout::SETTINGS_MIN_SIZE_DIP.0.min(init_w);
        let min_h = flyout::SETTINGS_MIN_SIZE_DIP.1.min(init_h);
        cx.window_title(SETTINGS_WINDOW_TITLE);
        cx.window_visuals(
            WindowVisuals::new()
                .backdrop(WindowBackdrop::Mica)
                .theme(window_theme_of(input.theme))
                .client_size(init_w, init_h)
                .constraints(WindowConstraints {
                    min_width: Some(min_w),
                    min_height: Some(min_h),
                    max_width: None,
                    max_height: None,
                }),
        );
        cx.use_effect("settings-clamp-work-area", (), move || {
            if let Some(hwnd) = plat_flyout::find_own_window_by_title(SETTINGS_WINDOW_TITLE) {
                let _ = plat_flyout::clamp_window_to_monitor_work_area(hwnd);
            }
            None
        });
        let snap_focus_target = (self.page == Page::Snap).then_some(self.snap_focus_target).flatten();
        let ie_ref = self.import_export_focus.clone();
        let paste_ref = self.paste_apply_focus.clone();
        let row_btn_ref = self.row_notice_btn_focus.clone();
        let row_link_ref = self.row_notice_link_focus.clone();
        let undo_ref = self.undo_focus.clone();
        cx.use_effect("snap-feedback-focus", (self.page == Page::Snap, self.snap_focus_seq), move || {
            if let Some(target) = snap_focus_target {
                let _ = match target {
                    SnapFocusTarget::ImportExport => ie_ref.request_focus(),
                    SnapFocusTarget::PasteConfirm => paste_ref.request_focus(),
                    SnapFocusTarget::RowNoticeButton => row_btn_ref.request_focus(),
                    SnapFocusTarget::RowNoticeLink => row_link_ref.request_focus(),
                    SnapFocusTarget::Undo => undo_ref.request_focus(),
                };
            }
            None
        });

        let nav_items = [
            nav_item(Page::General, features::NAV_LABELS[0], Symbol::Setting, self.page),
            nav_item(Page::Screenshot, features::NAV_LABELS[1], Symbol::Camera, self.page),
            nav_item(Page::WindowMenu, features::NAV_LABELS[2], Symbol::More, self.page),
            nav_item(Page::Snap, features::NAV_LABELS[3], Symbol::TwoPage, self.page),
            nav_item(Page::Displays, features::NAV_LABELS[4], Symbol::Video, self.page),
            nav_item(Page::About, features::NAV_LABELS[5], Symbol::Help, self.page),
        ];

        let page_content = match self.page {
            Page::General => self.view_general(cx),
            Page::Snap => self.view_snap(cx),
            Page::Screenshot => self.view_screenshot(cx),
            Page::WindowMenu => self.view_window_menu(cx),
            Page::Displays => self.view_displays(cx),
            Page::About => self.view_about(cx),
        };

        let mut body_items: Vec<KeyedView> = Vec::new();
        if let Some((text, is_err)) = &self.model.notice {
            body_items.push(KeyedView::new(
                "notice",
                InfoBar::new()
                    .title(if *is_err { "Notice" } else { "Done" })
                    .message(text.clone())
                    .severity(if *is_err { InfoBarSeverity::Warning } else { InfoBarSeverity::Success })
                    .is_open(true)
                    .is_closable(true)
                    .on_closed(cx.message(Msg::DismissNotice)),
            ));
        }
        if let Some(err) = self.model.load_error_banner() {
            body_items.push(KeyedView::new(
                "store_err",
                card(
                    Grid::new()
                        .columns([GridLength::Star(1.0), GridLength::Auto])
                        .column_spacing(16.0)
                        .children((
                            TextBlock::new()
                                .grid_column(0)
                                .vertical_alignment(VerticalAlignment::Center)
                                .text(err)
                                .text_wrapping(TextWrapping::Wrap),
                            Button::new()
                                .grid_column(1)
                                .vertical_alignment(VerticalAlignment::Center)
                                .automation_name(features::USE_THESE_SETTINGS)
                                .on_click(cx.message(Msg::RepairStores))
                                .content(features::USE_THESE_SETTINGS),
                        )),
                ),
            ));
        }
        body_items.push(KeyedView::new("page", page_content));
        if let Some(pending) = &self.model.pending_import {
            body_items.push(KeyedView::new(
                "import-conflict-dialog",
                ContentDialog::new()
                    .is_open(true)
                    .title(layout_rows::IMPORT_CONFLICT_TITLE)
                    .primary_button_text(layout_rows::IMPORT_KEEP_BOTH)
                    .secondary_button_text(layout_rows::IMPORT_REPLACE)
                    .close_button_text(layout_rows::IMPORT_CANCEL)
                    .on_closed(cx.callback(Msg::ImportConflictChoice))
                    .content(
                        TextBlock::new()
                            .text(layout_rows::import_conflict_message(pending.conflicts, pending.total))
                            .text_wrapping(TextWrapping::Wrap),
                    ),
            ));
        }

        let pinned: Vec<KeyedView> =
            if self.page == Page::Snap { self.snap_feedback(cx) } else { Vec::new() };
        let has_pinned = !pinned.is_empty();
        let scroller = ScrollViewer::new()
            .grid_row(1)
            .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
            .horizontal_scroll_bar_visibility(ScrollBarVisibility::Disabled)
            .content(
                StackPanel::new()
                    .spacing(16.0)
                    .margin(Thickness::uniform(24.0))
                    .max_width(760.0)
                    .horizontal_alignment(HorizontalAlignment::Stretch)
                    .keyed_children(body_items),
            );

        NavigationView::new()
            .pane_display_mode(NavigationViewPaneDisplayMode::Left)
            .is_pane_toggle_button_visible(false)
            .is_back_button_visible(NavigationViewBackButtonVisible::Collapsed)
            .is_settings_visible(false)
            .open_pane_length(210.0)
            .pane_title("Newborg Win Utils")
            .on_selected_tag_changed(cx.callback(Msg::SelectPage))
            .slots([
                SlotView::collection(NavigationViewSlot::MenuItems, nav_items),
                SlotView::new(
                    NavigationViewSlot::Content,
                    Grid::new().rows([GridLength::Auto, GridLength::Star(1.0)]).children((
                        ScrollViewer::new()
                            .grid_row(0)
                            .max_height(320.0)
                            .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
                            .horizontal_scroll_bar_visibility(ScrollBarVisibility::Disabled)
                            .content(
                                StackPanel::new()
                                    .spacing(8.0)
                                    .margin(if has_pinned {
                                        Thickness::new(24.0, 12.0, 24.0, 4.0)
                                    } else {
                                        Thickness::uniform(0.0)
                                    })
                                    .max_width(760.0)
                                    .horizontal_alignment(HorizontalAlignment::Stretch)
                                    .keyed_children(pinned),
                            ),
                        scroller,
                    )),
                ),
            ])
    }
}

impl SettingsApp {
    fn view_general(&self, cx: &mut ViewContext<Self>) -> View {
        let startup_desc = if !self.model.startup.supported {
            "Available when installed from the Microsoft Store (MSIX package)."
        } else if self.model.startup.locked {
            "Managed by Windows Settings or Task Manager (Startup Apps)."
        } else {
            "Launch Newborg Win Utils automatically in the tray when you sign in."
        };
        let theme_label = flyout::theme_row_label(self.model.system_light, self.model.theme_override);
        let tray_label = if self.model.tray_running { "Running" } else { "Not detected" };

        let modifier = self.model.settings.value.snap.modifier;
        let feature_rows: Vec<KeyedView> = Module::ALL
            .into_iter()
            .map(|module| {
                let sym = match module {
                    Module::Screenshot => Symbol::Camera,
                    Module::WindowMenu => Symbol::More,
                    Module::Snap => Symbol::TwoPage,
                    Module::Displays => Symbol::Video,
                };
                let enabled = module.is_enabled(&self.model.settings.value);
                KeyedView::new(
                    format!("feat-{module:?}"),
                    Grid::new()
                        .columns([GridLength::Auto, GridLength::Star(1.0), GridLength::Auto])
                        .column_spacing(12.0)
                        .children((
                            SymbolIcon::new()
                                .grid_column(0)
                                .symbol(sym)
                                .vertical_alignment(VerticalAlignment::Center),
                            StackPanel::new()
                                .spacing(2.0)
                                .grid_column(1)
                                .vertical_alignment(VerticalAlignment::Center)
                                .children((
                                    TextBlock::new()
                                        .text(module.title())
                                        .font_weight(FontWeight::SEMI_BOLD)
                                        .text_wrapping(TextWrapping::Wrap),
                                    TextBlock::new()
                                        .text(module.summary(modifier))
                                        .font_size(12.0)
                                        .text_wrapping(TextWrapping::Wrap),
                                )),
                            ToggleSwitch::new()
                                .grid_column(2)
                                .vertical_alignment(VerticalAlignment::Center)
                                .automation_name(module.title())
                                .is_on(enabled)
                                .on_toggled(cx.callback(move |on| Msg::ToggleModule(module, on))),
                        )),
                )
            })
            .collect();

        StackPanel::new().spacing(8.0).children((
            page_header("General", "Features, keyboard, feedback, and Windows startup."),
            section_heading_icon("Features", Symbol::AllApps),
            card(StackPanel::new().spacing(12.0).keyed_children(feature_rows)),
            section_heading_icon("Keyboard", Symbol::Keyboard),
            self.view_keyboard(cx),
            section_heading_icon("Feedback", Symbol::Volume),
            setting_row(
                features::PLAY_SOUNDS_LABEL,
                "Play subtle Windows sounds on successful window resizes and captures.",
                ToggleSwitch::new()
                    .automation_name(features::PLAY_SOUNDS_LABEL)
                    .is_on(self.model.settings.value.feedback.play_sounds)
                    .on_toggled(cx.callback(Msg::TogglePlaySounds)),
            ),
            section_heading_icon("Windows", Symbol::Setting),
            setting_row(
                "Start at login",
                startup_desc,
                ToggleSwitch::new()
                    .automation_name("Start at login")
                    .is_on(self.model.startup.enabled)
                    .is_enabled(self.model.startup.supported && !self.model.startup.locked)
                    .on_toggled(cx.callback(Msg::ToggleStartup)),
            ),
            setting_row(
                "Theme",
                "Appearance automatically follows your Windows light or dark mode.",
                TextBlock::new()
                    .text(theme_label)
                    .vertical_alignment(VerticalAlignment::Center)
                    .font_weight(FontWeight::SEMI_BOLD),
            ),
            setting_row(
                "Background tray service",
                "Snapping, hotkeys, and overlays run in a separate lightweight tray process.",
                TextBlock::new()
                    .text(tray_label)
                    .vertical_alignment(VerticalAlignment::Center)
                    .font_weight(FontWeight::SEMI_BOLD),
            ),
            setting_row(
                "Version",
                if self.model.packaged { "Packaged (MSIX)" } else { "Unpackaged desktop build" },
                TextBlock::new()
                    .text(format!("v{}", newborg_core::VERSION))
                    .vertical_alignment(VerticalAlignment::Center)
                    .font_weight(FontWeight::SEMI_BOLD),
            ),
        ))
    }

    /// General → Keyboard: the Caps2Ctrl toggle, its state notes and the result of the last change.
    fn view_keyboard(&self, cx: &mut ViewContext<Self>) -> View {
        let m = &self.model;
        let busy = m.caps_busy.is_some();
        let (is_on, can_toggle) = match (&m.caps, m.caps_busy) {
            // While the helper runs, show where the user is going.
            (_, Some(target)) => (target, false),
            (CapsView::On, None) => (true, true),
            (CapsView::Off | CapsView::Elsewhere(_), None) => (false, true),
            (CapsView::Unrecognised | CapsView::Unreadable(_), None) => (false, false),
        };
        let toggle = ToggleSwitch::new()
            .automation_name("Caps2Ctrl")
            .is_on(is_on)
            .is_enabled(can_toggle)
            .on_toggled(cx.callback(Msg::ToggleCaps2Ctrl));

        let mut items: Vec<KeyedView> = vec![KeyedView::new(
            // Rebuilt when a change is refused before anything ran (see `caps_epoch`).
            format!("caps2ctrl-{}", m.caps_epoch),
            setting_row(
                "Caps2Ctrl",
                "Make Caps Lock work as an extra Ctrl key. Windows asks for administrator permission each time you change this, and the change takes effect after you sign out or restart.",
                toggle,
            ),
        )];

        let state_note = match (&m.caps, busy) {
            (_, true) => Some((
                "Waiting for administrator permission…".to_string(),
                InfoBarSeverity::Informational,
            )),
            (CapsView::Elsewhere(_), false) => Some((
                "Caps Lock already does something else on this PC. Turning Caps2Ctrl on replaces that, and turning it off brings it back.".to_string(),
                InfoBarSeverity::Informational,
            )),
            (CapsView::Unrecognised, false) => {
                Some((CAPS_UNRECOGNISED.to_string(), InfoBarSeverity::Informational))
            }
            (CapsView::Unreadable(e), false) => Some((
                format!("Couldn't read Windows' key remapping setting ({e})."),
                InfoBarSeverity::Warning,
            )),
            _ => None,
        };
        if let Some((text, severity)) = state_note {
            items.push(KeyedView::new(
                "caps_state",
                InfoBar::new()
                    .automation_name("Caps2Ctrl status")
                    .message(text)
                    .severity(severity)
                    .is_open(true)
                    .is_closable(false),
            ));
        }

        if let (false, Some(notice)) = (busy, &m.caps_notice) {
            items.push(KeyedView::new("caps_result", caps_notice_view(notice, cx)));
        }
        StackPanel::new().spacing(8.0).keyed_children(items)
    }

    /// N1: Snap feedback (paste preview, undo, row notices) is pinned above the scrolling page
    /// so it is always fully visible, wherever the user had scrolled when they clicked.
    fn snap_feedback(&self, cx: &mut ViewContext<Self>) -> Vec<KeyedView> {
        let mut feedback: Vec<KeyedView> = Vec::new();
        if let Some(p) = self.model.pending_paste.as_ref() {
            feedback.push(KeyedView::new(
                "paste-confirm",
                paste_confirmation(p, Some(&self.paste_apply_focus), cx),
            ));
        }
        if let Some(entry) = self.model.undo.as_ref() {
            feedback.push(KeyedView::new("undo", undo_view(&entry.message, Some(&self.undo_focus), cx)));
        }
        if let Some(n) = self.model.row_notice.as_ref() {
            let bar = InfoBar::new()
                .automation_name(if n.is_err { "Grid problem" } else { "Grid copied" })
                .message(n.text.clone())
                .severity(if n.is_err { InfoBarSeverity::Warning } else { InfoBarSeverity::Success })
                .is_open(true)
                .is_closable(false);
            let mut notice_actions: Vec<KeyedView> = Vec::new();
            if let Some((label, url)) = &n.link {
                let mut link_btn = HyperlinkButton::new()
                    .automation_name(label.clone())
                    .horizontal_alignment(HorizontalAlignment::Left)
                    .on_click(cx.message(Msg::OpenUrl(url.clone())));
                link_btn = link_btn.element_ref(&self.row_notice_link_focus);
                notice_actions
                    .push(KeyedView::new("link", link_btn.content(label.clone()).tooltip(url.clone())));
            }
            let mut dismiss_btn = Button::new()
                .style(ButtonStyle::Subtle)
                .automation_name(if n.is_err { "Dismiss grid problem" } else { "Dismiss grid message" })
                .grid_column(1)
                .vertical_alignment(VerticalAlignment::Center)
                .on_click(cx.message(Msg::DismissRowNotice));
            if n.link.is_none() {
                dismiss_btn = dismiss_btn.element_ref(&self.row_notice_btn_focus);
            }
            // Dismiss sits on the bar's own row so the whole notice is one short strip.
            let bar_row = Grid::new()
                .columns([GridLength::Star(1.0), GridLength::Auto])
                .column_spacing(8.0)
                .children((bar.grid_column(0), dismiss_btn.content("Dismiss")));
            let notice_view = StackPanel::new().spacing(4.0).keyed_children(vec![
                KeyedView::new("bar", bar_row),
                KeyedView::new(
                    "actions",
                    StackPanel::new()
                        .orientation(Orientation::Horizontal)
                        .spacing(8.0)
                        .keyed_children(notice_actions),
                ),
            ]);
            feedback.push(KeyedView::new("row-notice", notice_view));
        }

        feedback
    }

    fn view_snap(&self, cx: &mut ViewContext<Self>) -> View {
        let snap = &self.model.settings.value.snap;
        let mod_idx = SnapModifier::ALL.iter().position(|&m| m == snap.modifier).unwrap_or(0);
        let mod_labels: Vec<String> = SnapModifier::ALL.iter().map(|m| m.label().to_string()).collect();

        let mut display_cards: Vec<KeyedView> = Vec::new();
        let mut inactive_cards: Vec<KeyedView> = Vec::new();
        for row in &self.model.display_rows {
            let card_view = KeyedView::new(row.source.row_key(), self.display_card(row, cx));
            if row.inactive {
                inactive_cards.push(card_view);
            } else {
                display_cards.push(card_view);
            }
        }
        if !inactive_cards.is_empty() {
            display_cards.push(KeyedView::new(
                "inactive-hdr",
                StackPanel::new().spacing(2.0).margin(Thickness::new(0.0, 8.0, 0.0, 0.0)).children((
                    TextBlock::new()
                        .text("Saved screens that aren't connected")
                        .font_size(13.0)
                        .font_weight(FontWeight::SEMI_BOLD)
                        .text_wrapping(TextWrapping::Wrap),
                    TextBlock::new()
                        .text("Grids you saved for other screens. Copy one to a connected screen with the same pixel size, or copy it to the clipboard for another PC or Mac.")
                        .font_size(12.0)
                        .text_wrapping(TextWrapping::Wrap),
                )),
            ));
            display_cards.extend(inactive_cards);
        }

        let mut items: Vec<KeyedView> = vec![KeyedView::new(
            "hdr",
            page_header("Snap", "Hold a key while you drag a window to snap it into a zone."),
        )];
        if let Some(conflict) = self.model.fancyzones_conflict() {
            items.push(KeyedView::new("fancyzones", fancyzones_warning(conflict, cx)));
        }
        items.push(KeyedView::new(
            "settings",
            self.view_snap_settings(cx, mod_idx, mod_labels, display_cards),
        ));
        StackPanel::new().spacing(8.0).keyed_children(items)
    }

    fn view_snap_settings(
        &self,
        cx: &mut ViewContext<Self>,
        mod_idx: usize,
        mod_labels: Vec<String>,
        display_cards: Vec<KeyedView>,
    ) -> View {
        let snap = &self.model.settings.value.snap;
        let has_layouts = !self.model.library.document.layouts.is_empty();
        StackPanel::new().spacing(8.0).children((
            section_heading_icon("Snapping", Symbol::TwoPage),
            setting_row(
                "Hold while dragging",
                "Hold this key while dragging a window to show the zones.",
                ComboBox::new()
                    .automation_name("Hold while dragging")
                    .width(140.0)
                    .items_source(mod_labels)
                    .selected_index(mod_idx)
                    .on_selection_changed(cx.callback(Msg::SetModifier)),
            ),
            setting_row(
                "Show the size of the target zone",
                "Render zone numbers and dimensions in pixels on the drag overlay.",
                ToggleSwitch::new()
                    .automation_name("Show the size of the target zone")
                    .is_on(snap.show_zone_numbers)
                    .on_toggled(cx.callback(Msg::ToggleZoneNumbers)),
            ),
            setting_row(
                "Enable Snap",
                "Snap windows into zones when you release them while holding the snap key.",
                ToggleSwitch::new()
                    .automation_name("Enable Snap")
                    .is_on(snap.enabled)
                    .on_toggled(cx.callback(Msg::ToggleSnap)),
            ),
            setting_row(
                "Show zone overlay",
                "Display translucent zone rectangles on the monitor under the pointer.",
                ToggleSwitch::new()
                    .automation_name("Show zone overlay")
                    .is_on(snap.show_overlay)
                    .on_toggled(cx.callback(Msg::ToggleOverlay)),
            ),
            setting_row(
                "Combine zones near a border",
                &format!(
                    "Release within {} px of the line between two zones to fill both.",
                    snap.clamped_band()
                ),
                Slider::new()
                    .automation_name("Combine zones near a border")
                    .width(180.0)
                    .minimum(4.0)
                    .maximum(48.0)
                    .step_frequency(2.0)
                    .value(f64::from(snap.clamped_band()))
                    .on_value_changed(cx.callback(Msg::SetBand)),
            ),
            section_heading_icon("Layouts", Symbol::ViewAll),
            StackPanel::new().spacing(8.0).keyed_children(display_cards),
            self.view_import_export_bar(cx, has_layouts),
        ))
    }

    fn view_import_export_bar(&self, cx: &mut ViewContext<Self>, has_layouts: bool) -> View {
        // N1: the Import/Export result is shown above the Import…/Export All… buttons so it is
        // visible without scrolling when the user clicked them at the bottom of the Snap page.
        let mut items: Vec<KeyedView> = Vec::new();
        if let Some(n) = &self.model.import_export_notice {
            items.push(KeyedView::new(
                "import-export-notice",
                InfoBar::new()
                    .automation_name(if n.is_err {
                        "Import or export problem"
                    } else {
                        "Import or export done"
                    })
                    .title(n.title.clone())
                    .message(n.message.clone())
                    .severity(if n.is_err { InfoBarSeverity::Warning } else { InfoBarSeverity::Success })
                    .is_open(true)
                    .is_closable(false),
            ));
            if let Some(detail) = &n.details {
                items.push(KeyedView::new(
                    "import-export-details",
                    Expander::new()
                        .automation_name("Details")
                        .horizontal_alignment(HorizontalAlignment::Stretch)
                        .is_expanded(n.details_open)
                        .on_is_expanded_changed(cx.callback(Msg::ToggleImportExportDetails))
                        .slots([
                            SlotView::new(
                                ExpanderSlot::Header,
                                TextBlock::new().text("Details").font_size(12.0),
                            ),
                            SlotView::new(
                                ExpanderSlot::Content,
                                TextBlock::new()
                                    .text(detail.clone())
                                    .font_size(12.0)
                                    .text_wrapping(TextWrapping::Wrap),
                            ),
                        ]),
                ));
            }
            items.push(KeyedView::new(
                "import-export-dismiss",
                Button::new()
                    .element_ref(&self.import_export_focus)
                    .style(ButtonStyle::Subtle)
                    .automation_name("Dismiss import or export message")
                    .horizontal_alignment(HorizontalAlignment::Left)
                    .on_click(cx.message(Msg::DismissImportExportNotice))
                    .content("Dismiss"),
            ));
        }
        items.push(KeyedView::new(
            "buttons",
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(8.0)
                .margin(Thickness::new(0.0, 4.0, 0.0, 0.0))
                .children((
                    Button::new()
                        .automation_name("Import layouts")
                        .on_click(cx.message(Msg::ImportLayouts))
                        .content("Import…"),
                    Button::new()
                        .automation_name("Export all layouts")
                        .is_enabled(has_layouts)
                        .on_click(cx.message(Msg::ExportAllLayouts))
                        .content("Export All…"),
                )),
        ));
        StackPanel::new().spacing(8.0).keyed_children(items)
    }

    /// One display row on the Snap page: connected (thumbnail, status, Edit Layout / Reset /
    /// Copy to ▾ / Copy Grid / Paste Grid…) or inactive (greyed thumbnail, Inactive badge,
    /// Copy to ▾ / Copy Grid / reason).
    fn display_card(&self, row: &DisplayRow, cx: &mut ViewContext<Self>) -> View {
        let mut items: Vec<KeyedView> = Vec::new();

        let title = if row.is_primary { format!("{} (Primary)", row.name) } else { row.name.clone() };
        let title_text =
            TextBlock::new().text(title).font_weight(FontWeight::SEMI_BOLD).text_wrapping(TextWrapping::Wrap);
        let title_row: View = if row.inactive {
            Grid::new().columns([GridLength::Star(1.0), GridLength::Auto]).column_spacing(8.0).children((
                Border::new()
                    .grid_column(0)
                    .vertical_alignment(VerticalAlignment::Center)
                    .content(title_text),
                Border::new()
                    .grid_column(1)
                    .vertical_alignment(VerticalAlignment::Center)
                    .content(inactive_badge()),
            ))
        } else {
            title_text.into()
        };

        let mut info_lines: Vec<KeyedView> = vec![
            KeyedView::new("title", title_row),
            KeyedView::new(
                "size",
                TextBlock::new()
                    .text(row.size_label.clone())
                    .font_size(12.0)
                    .text_wrapping(TextWrapping::Wrap),
            ),
            KeyedView::new(
                "status",
                if row.needs_adjusting {
                    TextBlock::new()
                        .text(row.layout_summary.clone())
                        .font_size(12.0)
                        .foreground(Brush::Theme(ThemeBrush::SystemCritical))
                        .text_wrapping(TextWrapping::Wrap)
                } else {
                    TextBlock::new()
                        .text(row.layout_summary.clone())
                        .font_size(12.0)
                        .text_wrapping(TextWrapping::Wrap)
                },
            ),
        ];
        if let Some(shared) = &row.shared_with {
            info_lines.push(KeyedView::new(
                "shared",
                TextBlock::new().text(shared.clone()).font_size(12.0).text_wrapping(TextWrapping::Wrap),
            ));
        }
        for (i, why) in row.incompat_reasons.iter().enumerate() {
            info_lines.push(KeyedView::new(
                format!("incompat-{i}"),
                TextBlock::new().text(why.clone()).font_size(11.0).text_wrapping(TextWrapping::Wrap),
            ));
        }

        let header: View = if let Some(png_bytes) = &row.thumbnail {
            let mut img = Image::new()
                .source_data(EncodedImage::new(png_bytes.clone()))
                .width(120.0)
                .height(70.0)
                .stretch(Stretch::Uniform);
            if row.inactive {
                img = img.opacity(0.65);
            }
            let thumb: View = if row.has_layout {
                img.into()
            } else {
                Grid::new().width(120.0).height(70.0).children((
                    img,
                    TextBlock::new()
                        .text("No zones yet")
                        .font_size(11.0)
                        .foreground(Brush::Theme(ThemeBrush::PrimaryText))
                        .opacity(0.75)
                        .horizontal_alignment(HorizontalAlignment::Center)
                        .vertical_alignment(VerticalAlignment::Center),
                ))
            };
            Grid::new().columns([GridLength::Auto, GridLength::Star(1.0)]).column_spacing(12.0).children((
                Border::new().grid_column(0).vertical_alignment(VerticalAlignment::Top).content(thumb),
                StackPanel::new().grid_column(1).spacing(2.0).keyed_children(info_lines),
            ))
        } else {
            StackPanel::new().spacing(2.0).keyed_children(info_lines)
        };
        items.push(KeyedView::new("header", header));

        // Primary row actions: Edit Layout, Reset (Windows extra), Copy to ▾
        let mut primary_btns: Vec<KeyedView> = Vec::new();
        if !row.inactive {
            primary_btns.push(KeyedView::new(
                "edit",
                Button::new()
                    .automation_name(format!("Edit Layout of {}", row.name))
                    .style(ButtonStyle::Accent)
                    .on_click(cx.message(Msg::EditLayout(row.device.clone())))
                    .content("Edit Layout"),
            ));
            primary_btns.push(KeyedView::new(
                "reset",
                Button::new()
                    .automation_name(format!("Reset layout of {}", row.name))
                    .on_click(cx.message(Msg::ResetLayout(row.device.clone())))
                    .content("Reset"),
            ));
        }
        if !row.copy_targets.is_empty() {
            let targets = row.copy_targets.clone();
            let from = row.source.clone();
            let menu_items: Vec<MenuItem> =
                targets.iter().map(|(dev, label)| MenuItem::item(dev.clone(), label.clone())).collect();
            let copy_menu = Menu::new(
                menu_items,
                cx.callback(move |chosen_label: String| {
                    let dev = targets
                        .iter()
                        .find(|(_, lbl)| *lbl == chosen_label)
                        .map(|(d, _)| d.clone())
                        .unwrap_or_default();
                    Msg::CopyLayout { from: from.clone(), to: dev }
                }),
            );
            primary_btns.push(KeyedView::new(
                "copy-to",
                DropDownButton::new()
                    .automation_name(layout_rows::copy_to_automation_name(&row.name))
                    .content("Copy to")
                    .menu(copy_menu),
            ));
        }
        if !primary_btns.is_empty() {
            items.push(KeyedView::new(
                "primary-actions",
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(8.0)
                    .keyed_children(primary_btns),
            ));
        }

        // Clipboard actions: Copy Grid on every row, Paste Grid… on connected rows.
        let mut grid_btns: Vec<KeyedView> =
            vec![KeyedView::new(
                "copy-grid",
                Button::new()
                    .automation_name(layout_rows::copy_grid_automation_name(&row.name))
                    .on_click(cx.message(Msg::CopyGrid(row.source.clone())))
                    .content(StackPanel::new().orientation(Orientation::Horizontal).spacing(8.0).children((
                        SymbolIcon::new().symbol(Symbol::Copy),
                        TextBlock::new().text("Copy Grid"),
                    )))
                    .tooltip("Copy Grid to the clipboard as text, to paste on another Mac or PC"),
            )];
        if !row.inactive {
            grid_btns.push(KeyedView::new(
                "paste-grid",
                Button::new()
                    .automation_name(layout_rows::paste_grid_automation_name(&row.name))
                    .on_click(cx.message(Msg::PasteGrid(row.device.clone())))
                    .content(StackPanel::new().orientation(Orientation::Horizontal).spacing(8.0).children((
                        SymbolIcon::new().symbol(Symbol::Paste),
                        TextBlock::new().text("Paste Grid…"),
                    )))
                    .tooltip("Paste Grid… copied in Newborg Mac Utils or Newborg Win Utils onto this screen"),
            ));
        }
        items.push(KeyedView::new(
            "grid-actions",
            StackPanel::new().orientation(Orientation::Horizontal).spacing(8.0).keyed_children(grid_btns),
        ));

        if let Some(reason) = &row.copy_blocked {
            items.push(KeyedView::new(
                "copy-blocked",
                TextBlock::new().text(reason.clone()).font_size(12.0).text_wrapping(TextWrapping::Wrap),
            ));
        }

        card(StackPanel::new().spacing(8.0).keyed_children(items))
    }

    fn view_screenshot(&self, cx: &mut ViewContext<Self>) -> View {
        let shot = &self.model.settings.value.screenshot;
        let aspects = AspectRatio::standard_presets();
        let mut aspect_labels = vec!["Free (unlocked)".to_string()];
        aspect_labels.extend(aspects.iter().map(|a| a.name.clone()));
        let aspect_idx = shot
            .region_aspect
            .as_deref()
            .and_then(|id| aspects.iter().position(|a| a.id == id))
            .map(|i| i + 1)
            .unwrap_or(0);

        let preset_views: Vec<KeyedView> = WindowSizePreset::standard_presets()
            .into_iter()
            .map(|p| {
                KeyedView::new(
                    p.id.clone(),
                    TextBlock::new()
                        .text(format!(
                            "• {} — {} ({})",
                            p.size_description(),
                            p.name,
                            p.aspect_ratio_description()
                        ))
                        .font_size(13.0),
                )
            })
            .collect();

        let hotkey_cards: Vec<KeyedView> = HotkeyAction::ALL
            .into_iter()
            .map(|action| {
                let enabled = self.model.settings.value.hotkeys.get(&action).copied().unwrap_or(true);
                let active_combo = self.model.settings.value.hotkey_combo(action);
                let active_label = active_combo.label();
                let choices = action.choices();
                let choice_labels: Vec<String> = choices.iter().map(|c| c.label()).collect();
                let choice_idx = choices.iter().position(|&c| c == active_combo).unwrap_or(0);
                let in_use = self.model.settings.value.hotkey_enabled(action)
                    && self.model.hotkey_status.in_use(action, &active_label);

                let mut rows: Vec<KeyedView> = vec![
                    KeyedView::new(
                        "toggle",
                        Grid::new()
                            .columns([GridLength::Star(1.0), GridLength::Auto])
                            .column_spacing(16.0)
                            .children((
                                TextBlock::new()
                                    .grid_column(0)
                                    .vertical_alignment(VerticalAlignment::Center)
                                    .text(action.title())
                                    .font_weight(FontWeight::SEMI_BOLD)
                                    .text_wrapping(TextWrapping::Wrap),
                                Border::new()
                                    .grid_column(1)
                                    .vertical_alignment(VerticalAlignment::Center)
                                    .horizontal_alignment(HorizontalAlignment::Right)
                                    .content(
                                        ToggleSwitch::new()
                                            .automation_name(action.title())
                                            .is_on(enabled)
                                            .on_toggled(cx.callback(move |on| Msg::ToggleHotkey(action, on))),
                                    ),
                            )),
                    ),
                    KeyedView::new(
                        "shortcut",
                        Grid::new()
                            .columns([GridLength::Star(1.0), GridLength::Auto])
                            .column_spacing(16.0)
                            .children((
                                TextBlock::new()
                                    .grid_column(0)
                                    .vertical_alignment(VerticalAlignment::Center)
                                    .text("Shortcut")
                                    .font_size(12.0),
                                Border::new()
                                    .grid_column(1)
                                    .vertical_alignment(VerticalAlignment::Center)
                                    .horizontal_alignment(HorizontalAlignment::Right)
                                    .content(
                                        ComboBox::new()
                                            .automation_name(format!("{} shortcut", action.title()))
                                            .width(200.0)
                                            .is_enabled(enabled)
                                            .items_source(choice_labels)
                                            .selected_index(choice_idx)
                                            .on_selection_changed(
                                                cx.callback(move |idx| Msg::SetHotkeyCombo(action, idx)),
                                            ),
                                    ),
                            )),
                    ),
                ];
                if in_use {
                    rows.push(KeyedView::new(
                        "in-use",
                        TextBlock::new()
                            .text(hotkeys::SHORTCUT_IN_USE)
                            .font_size(12.0)
                            .foreground(Brush::Theme(ThemeBrush::SystemCritical))
                            .text_wrapping(TextWrapping::Wrap),
                    ));
                }
                KeyedView::new(
                    format!("{action:?}"),
                    card(StackPanel::new().spacing(8.0).keyed_children(rows)),
                )
            })
            .collect();

        StackPanel::new().spacing(8.0).children((
            page_header(
                "Screenshot",
                "Capture windows or regions directly to the clipboard and optional folder.",
            ),
            section_heading_icon("Capture", Symbol::Camera),
            setting_row(
                "Enable Screenshot",
                "Allow window and region capture via tray menu and hotkeys.",
                ToggleSwitch::new()
                    .automation_name("Enable Screenshot")
                    .is_on(shot.enabled)
                    .on_toggled(cx.callback(Msg::ToggleScreenshot)),
            ),
            setting_row(
                "Save captures to folder",
                &format!(
                    "Also save each capture as a PNG in {}",
                    paths::screenshots_dir()
                        .file_name()
                        .map(|n| format!("Pictures\\{}", n.to_string_lossy()))
                        .unwrap_or_else(|| paths::screenshots_dir().display().to_string())
                ),
                StackPanel::new().orientation(Orientation::Horizontal).spacing(8.0).children((
                    Button::new()
                        .automation_name("Open screenshots folder")
                        .on_click(cx.message(Msg::OpenScreenshots))
                        .content("Open folder"),
                    ToggleSwitch::new()
                        .automation_name("Save captures to folder")
                        .is_on(shot.save_to_pictures)
                        .on_toggled(cx.callback(Msg::ToggleSaveToPictures)),
                )),
            ),
            setting_row(
                "Capture after resizing",
                "Automatically capture a window right after applying a resize preset.",
                ToggleSwitch::new()
                    .automation_name("Capture after resizing")
                    .is_on(shot.capture_after_resize)
                    .on_toggled(cx.callback(Msg::ToggleCaptureAfterResize)),
            ),
            setting_row(
                "Show capture confirmation",
                "Display a brief non-activating toast with the captured dimensions.",
                ToggleSwitch::new()
                    .automation_name("Show capture confirmation")
                    .is_on(shot.show_confirmation)
                    .on_toggled(cx.callback(Msg::ToggleToast)),
            ),
            setting_row(
                "Default region aspect lock",
                "Press A or right-click during region capture to cycle aspect locks live.",
                ComboBox::new()
                    .automation_name("Default region aspect lock")
                    .width(180.0)
                    .items_source(aspect_labels)
                    .selected_index(aspect_idx)
                    .on_selection_changed(cx.callback(Msg::SetRegionAspect)),
            ),
            section_heading_icon(EXACT_SIZE_TITLE, Symbol::Crop),
            card(StackPanel::new().spacing(4.0).keyed_children(preset_views)),
            section_heading_icon("Global hotkeys", Symbol::Keyboard),
            StackPanel::new().spacing(8.0).keyed_children(hotkey_cards),
        ))
    }

    fn view_window_menu(&self, cx: &mut ViewContext<Self>) -> View {
        let wm = &self.model.settings.value.window_menu;
        let sc_idx = WindowMenuShortcut::ALL.iter().position(|&s| s == wm.shortcut).unwrap_or(0);
        let sc_labels: Vec<String> = WindowMenuShortcut::ALL.iter().map(|s| s.label()).collect();
        let active_label = wm.shortcut.label();
        let in_use = wm.enabled && self.model.hotkey_status.in_use(HotkeyAction::WindowMenu, &active_label);

        let mut card_items: Vec<KeyedView> = vec![
            KeyedView::new(
                "enabled",
                Grid::new().columns([GridLength::Star(1.0), GridLength::Auto]).column_spacing(16.0).children(
                    (
                        TextBlock::new()
                            .grid_column(0)
                            .vertical_alignment(VerticalAlignment::Center)
                            .text("Enabled")
                            .font_weight(FontWeight::SEMI_BOLD),
                        Border::new()
                            .grid_column(1)
                            .vertical_alignment(VerticalAlignment::Center)
                            .horizontal_alignment(HorizontalAlignment::Right)
                            .content(
                                ToggleSwitch::new()
                                    .automation_name("Window Menu")
                                    .is_on(wm.enabled)
                                    .on_toggled(cx.callback(Msg::ToggleWindowMenu)),
                            ),
                    ),
                ),
            ),
            KeyedView::new(
                "shortcut",
                Grid::new().columns([GridLength::Star(1.0), GridLength::Auto]).column_spacing(16.0).children(
                    (
                        TextBlock::new()
                            .grid_column(0)
                            .vertical_alignment(VerticalAlignment::Center)
                            .text("Shortcut")
                            .font_weight(FontWeight::SEMI_BOLD),
                        Border::new()
                            .grid_column(1)
                            .vertical_alignment(VerticalAlignment::Center)
                            .horizontal_alignment(HorizontalAlignment::Right)
                            .content(
                                ComboBox::new()
                                    .automation_name("Window Menu shortcut")
                                    .width(200.0)
                                    .items_source(sc_labels)
                                    .selected_index(sc_idx)
                                    .on_selection_changed(cx.callback(Msg::SetWindowMenuShortcut)),
                            ),
                    ),
                ),
            ),
        ];
        if in_use {
            card_items.push(KeyedView::new(
                "in-use",
                TextBlock::new()
                    .text(hotkeys::SHORTCUT_IN_USE)
                    .font_size(12.0)
                    .foreground(Brush::Theme(ThemeBrush::SystemCritical))
                    .text_wrapping(TextWrapping::Wrap),
            ));
        }

        StackPanel::new().spacing(8.0).children((
            page_header("Window Menu", "Compact action menu anchored at the foreground window's title bar."),
            section_heading_icon("Window Menu", Symbol::More),
            card(StackPanel::new().spacing(12.0).keyed_children(card_items)),
            card(
                StackPanel::new().spacing(6.0).children((
                    TextBlock::new().text("Available actions").font_weight(FontWeight::SEMI_BOLD),
                    TextBlock::new()
                        .text("• Always on top (toggle with checkmark)")
                        .text_wrapping(TextWrapping::Wrap),
                    TextBlock::new()
                        .text("• Move to display (scales proportionally to target work area)")
                        .text_wrapping(TextWrapping::Wrap),
                    TextBlock::new()
                        .text("• Snap to zone (single zones and adjacent combined halves)")
                        .text_wrapping(TextWrapping::Wrap),
                    TextBlock::new()
                        .text("• Aspect ratio (13 presets, keep width or keep height)")
                        .text_wrapping(TextWrapping::Wrap),
                    TextBlock::new()
                        .text("• Exact size (pixels) and Custom size… (min 50 px)")
                        .text_wrapping(TextWrapping::Wrap),
                    TextBlock::new().text("• Center on current display").text_wrapping(TextWrapping::Wrap),
                    TextBlock::new()
                        .text("• Capture this window (tight visible frame, no shadow)")
                        .text_wrapping(TextWrapping::Wrap),
                )),
            ),
        ))
    }

    fn view_displays(&self, cx: &mut ViewContext<Self>) -> View {
        let enabled = self.model.settings.value.displays.enabled;
        let profiles = &self.model.profiles.value;
        let duo = &self.model.duo;
        let screen_rows: Vec<KeyedView> = self
            .model
            .monitors
            .iter()
            .map(|m| {
                let role = if m.is_primary { "Primary" } else { "Secondary" };
                KeyedView::new(
                    m.device.clone(),
                    TextBlock::new().text_wrapping(TextWrapping::Wrap).text(format!(
                        "• {} [{}] — {} at ({}, {})",
                        m.name,
                        role,
                        m.key.size_label(),
                        m.bounds.x,
                        m.bounds.y
                    )),
                )
            })
            .collect();

        // #38 Your Duo screens (Identify, Upper/Lower ComboBoxes, Save, Forget, Swap).
        let mut picker_labels = vec!["Choose…".to_string()];
        picker_labels.extend(duo.externals.iter().map(|e| format!("{} · {}", e.label, e.name)));
        let upper_idx = self
            .model
            .duo_pick_upper
            .and_then(|id| duo.externals.iter().position(|e| e.id == id))
            .map(|i| i + 1)
            .unwrap_or(0);
        let lower_idx = self
            .model
            .duo_pick_lower
            .and_then(|id| duo.externals.iter().position(|e| e.id == id))
            .map(|i| i + 1)
            .unwrap_or(0);
        let can_save = self.model.duo_pick_upper.is_some()
            && self.model.duo_pick_lower.is_some()
            && self.model.duo_pick_upper != self.model.duo_pick_lower;
        let can_swap = profiles.enrollment.is_some() || duo.proposed_pair.is_some();

        let mut setup_items: Vec<KeyedView> = vec![KeyedView::new(
            "intro",
            TextBlock::new().text(duo::DUO_SETUP_INTRO).font_size(13.0).text_wrapping(TextWrapping::Wrap),
        )];
        if let Some(warn) = duo::external_screens_warning(duo.externals.len()) {
            setup_items.push(KeyedView::new(
                "ext-warn",
                TextBlock::new()
                    .text(warn)
                    .font_size(12.0)
                    .foreground(Brush::Theme(ThemeBrush::SystemCritical))
                    .text_wrapping(TextWrapping::Wrap),
            ));
        }
        let has_externals = !duo.externals.is_empty();
        setup_items.push(KeyedView::new(
            "identify",
            Button::new()
                .automation_name("Identify Screens")
                .horizontal_alignment(HorizontalAlignment::Left)
                .is_enabled(has_externals)
                .on_click(cx.message(Msg::IdentifyDuoScreens))
                .content("Identify Screens"),
        ));
        setup_items.push(KeyedView::new(
            "pick-upper",
            Grid::new().columns([GridLength::Star(1.0), GridLength::Auto]).column_spacing(16.0).children((
                TextBlock::new()
                    .grid_column(0)
                    .vertical_alignment(VerticalAlignment::Center)
                    .text("Upper screen")
                    .font_weight(FontWeight::SEMI_BOLD),
                Border::new()
                    .grid_column(1)
                    .vertical_alignment(VerticalAlignment::Center)
                    .horizontal_alignment(HorizontalAlignment::Right)
                    .content(
                        ComboBox::new()
                            .automation_name("Upper screen")
                            .width(240.0)
                            .is_enabled(has_externals)
                            .items_source(picker_labels.clone())
                            .selected_index(upper_idx)
                            .on_selection_changed(cx.callback(Msg::PickDuoUpper)),
                    ),
            )),
        ));
        setup_items.push(KeyedView::new(
            "pick-lower",
            Grid::new().columns([GridLength::Star(1.0), GridLength::Auto]).column_spacing(16.0).children((
                TextBlock::new()
                    .grid_column(0)
                    .vertical_alignment(VerticalAlignment::Center)
                    .text("Lower screen")
                    .font_weight(FontWeight::SEMI_BOLD),
                Border::new()
                    .grid_column(1)
                    .vertical_alignment(VerticalAlignment::Center)
                    .horizontal_alignment(HorizontalAlignment::Right)
                    .content(
                        ComboBox::new()
                            .automation_name("Lower screen")
                            .width(240.0)
                            .is_enabled(has_externals)
                            .items_source(picker_labels)
                            .selected_index(lower_idx)
                            .on_selection_changed(cx.callback(Msg::PickDuoLower)),
                    ),
            )),
        ));
        let mut setup_btns: Vec<KeyedView> = vec![KeyedView::new(
            "save",
            Button::new()
                .automation_name("Save Duo Screens")
                .style(ButtonStyle::Accent)
                .is_enabled(can_save)
                .on_click(cx.message(Msg::SaveDuoScreens))
                .content("Save Duo Screens"),
        )];
        if profiles.enrollment.is_some() {
            setup_btns.push(KeyedView::new(
                "forget",
                Button::new()
                    .automation_name("Forget Duo screens")
                    .on_click(cx.message(Msg::ForgetDuoScreens))
                    .content("Forget"),
            ));
        }
        setup_btns.push(KeyedView::new(
            "swap",
            Button::new()
                .automation_name("Swap upper and lower screens")
                .is_enabled(can_swap)
                .on_click(cx.message(Msg::SwapDuo))
                .content("Swap upper / lower"),
        ));
        setup_items.push(KeyedView::new(
            "setup-btns",
            StackPanel::new().orientation(Orientation::Horizontal).spacing(8.0).keyed_children(setup_btns),
        ));
        if let Some(status) = &self.model.duo_status {
            setup_items.push(KeyedView::new(
                "setup-status",
                TextBlock::new().text(status.clone()).font_size(12.0).text_wrapping(TextWrapping::Wrap),
            ));
        }

        // #39, #40 Connection status + 2×2 arrangement tiles.
        let conn_text = if enabled {
            flyout::duo_connection_text(&duo.connection, duo.remembered)
        } else {
            "Displays presets are turned off.".into()
        };
        let mut duo_card_items: Vec<KeyedView> = vec![
            KeyedView::new(
                "duo-head",
                Grid::new().columns([GridLength::Star(1.0), GridLength::Auto]).column_spacing(8.0).children(
                    (
                        StackPanel::new()
                            .grid_column(0)
                            .orientation(Orientation::Horizontal)
                            .spacing(8.0)
                            .vertical_alignment(VerticalAlignment::Center)
                            .children((
                                SymbolIcon::new().symbol(Symbol::Video),
                                TextBlock::new()
                                    .text("Zenbook Duo")
                                    .font_weight(FontWeight::SEMI_BOLD)
                                    .vertical_alignment(VerticalAlignment::Center),
                            )),
                        Border::new()
                            .grid_column(1)
                            .vertical_alignment(VerticalAlignment::Center)
                            .content(duo_badge_view(flyout::duo_badge(&duo.connection))),
                    ),
                ),
            ),
            KeyedView::new(
                "duo-text",
                TextBlock::new().text(conn_text).font_size(12.0).text_wrapping(TextWrapping::Wrap),
            ),
        ];
        if let (Some(u), Some(l)) = (&duo.upper, &duo.lower) {
            duo_card_items.push(KeyedView::new(
                "duo-pair",
                TextBlock::new()
                    .text(format!("Upper: {u} · Lower: {l}"))
                    .font_size(12.0)
                    .text_wrapping(TextWrapping::Wrap),
            ));
        }

        let tiles = duo_tiles_grid(duo, enabled, |arr| cx.message(Msg::ApplyDuo(arr)));
        let offset = duo::clamp_top_strip_offset(profiles.top_strip_offset);
        let copy_label =
            if self.model.duo_diagnostics_copied { "Copied" } else { "Copy Display Diagnostics" };

        let items: Vec<KeyedView> = vec![
            KeyedView::new(
                "hdr",
                page_header("Displays", "Zenbook Duo presets with 15-second automatic revert protection."),
            ),
            KeyedView::new(
                "enable",
                setting_row(
                    "Enable Displays presets",
                    "Arrange the Duo screens with one click. Changes go back automatically after 15 seconds unless you click Keep Arrangement.",
                    ToggleSwitch::new()
                        .automation_name("Enable Displays presets")
                        .is_on(enabled)
                        .on_toggled(cx.callback(Msg::ToggleDisplays)),
                ),
            ),
            KeyedView::new("setup_hdr", section_heading_icon("Your Duo screens", Symbol::Video)),
            KeyedView::new("setup_card", card(StackPanel::new().spacing(10.0).keyed_children(setup_items))),
            KeyedView::new("duo_status", card(StackPanel::new().spacing(6.0).keyed_children(duo_card_items))),
            KeyedView::new("duo_tiles", tiles),
            KeyedView::new("auto_hdr", section_heading_icon("Automatic restore", Symbol::Sync)),
            KeyedView::new(
                "auto_card",
                setting_row(
                    duo::AUTO_RESTORE_TOGGLE_LABEL,
                    duo::AUTO_RESTORE_NOTE,
                    ToggleSwitch::new()
                        .automation_name(duo::AUTO_RESTORE_TOGGLE_LABEL)
                        .is_on(profiles.auto_restore)
                        .on_toggled(cx.callback(Msg::ToggleDuoAutoRestore)),
                ),
            ),
            KeyedView::new("top_hdr", section_heading_icon("Top Strip", Symbol::AlignCenter)),
            KeyedView::new(
                "top_card",
                card(
                    StackPanel::new().spacing(8.0).children((
                        Grid::new()
                            .columns([GridLength::Auto, GridLength::Star(1.0), GridLength::Pixel(64.0)])
                            .column_spacing(12.0)
                            .children((
                                TextBlock::new()
                                    .grid_column(0)
                                    .vertical_alignment(VerticalAlignment::Center)
                                    .text("Horizontal offset")
                                    .font_weight(FontWeight::SEMI_BOLD),
                                Slider::new()
                                    .grid_column(1)
                                    .vertical_alignment(VerticalAlignment::Center)
                                    .horizontal_alignment(HorizontalAlignment::Stretch)
                                    .automation_name("Top Strip horizontal offset")
                                    .minimum(f64::from(duo::TOP_STRIP_OFFSET_MIN))
                                    .maximum(f64::from(duo::TOP_STRIP_OFFSET_MAX))
                                    .step_frequency(f64::from(duo::TOP_STRIP_OFFSET_STEP))
                                    .value(f64::from(offset))
                                    .on_value_changed(cx.callback(Msg::SetTopStripOffset)),
                                TextBlock::new()
                                    .grid_column(2)
                                    .vertical_alignment(VerticalAlignment::Center)
                                    .horizontal_alignment(HorizontalAlignment::Right)
                                    .text(format!("{offset} px")),
                            )),
                        TextBlock::new()
                            .text(duo::TOP_STRIP_NOTE)
                            .font_size(12.0)
                            .text_wrapping(TextWrapping::Wrap),
                    )),
                ),
            ),
            KeyedView::new("diag_hdr", section_heading_icon("Troubleshooting", Symbol::Repair)),
            KeyedView::new(
                "diag_card",
                card(
                    StackPanel::new().spacing(8.0).children((
                        StackPanel::new().orientation(Orientation::Horizontal).spacing(8.0).children((
                            Button::new()
                                .automation_name("Copy Display Diagnostics")
                                .on_click(cx.message(Msg::CopyDisplayDiagnostics))
                                .content(copy_label),
                            Button::new()
                                .automation_name("Open Display settings")
                                .on_click(cx.message(Msg::OpenDisplaySettings))
                                .content("Open Display settings"),
                        )),
                        TextBlock::new()
                            .text(duo::DIAGNOSTICS_PRIVACY_NOTE)
                            .font_size(12.0)
                            .text_wrapping(TextWrapping::Wrap),
                    )),
                ),
            ),
            KeyedView::new("screens_hdr", section_heading_icon("Detected screens", Symbol::Refresh)),
            KeyedView::new(
                "screens_card",
                card(
                    StackPanel::new().spacing(8.0).children((
                        StackPanel::new().spacing(4.0).keyed_children(screen_rows),
                        Button::new()
                            .automation_name("Refresh displays")
                            .horizontal_alignment(HorizontalAlignment::Left)
                            .on_click(cx.message(Msg::Refresh))
                            .content("Refresh displays"),
                    )),
                ),
            ),
        ];

        StackPanel::new().spacing(8.0).keyed_children(items)
    }

    fn view_about(&self, cx: &mut ViewContext<Self>) -> View {
        let identity_text =
            StackPanel::new().spacing(2.0).vertical_alignment(VerticalAlignment::Center).children((
                TextBlock::new().text("Newborg Win Utils").font_size(18.0).font_weight(FontWeight::SEMI_BOLD),
                TextBlock::new().text(features::version_line(newborg_core::VERSION)).font_size(13.0),
                TextBlock::new().text(features::build_line(newborg_core::BUILD_COMMIT)).font_size(12.0),
                TextBlock::new().text(features::LICENCE_LINE).font_size(12.0),
            ));
        let identity_content: View = if let Some(png_bytes) = &self.model.app_glyph {
            StackPanel::new().orientation(Orientation::Horizontal).spacing(14.0).children((
                Image::new()
                    .source_data(EncodedImage::new(png_bytes.clone()))
                    .width(56.0)
                    .height(56.0)
                    .stretch(Stretch::Uniform),
                identity_text,
            ))
        } else {
            identity_text
        };

        let mut update_items: Vec<KeyedView> = Vec::new();
        let mut btn_row: Vec<KeyedView> = vec![KeyedView::new(
            "check-btn",
            Button::new()
                .automation_name("Check for Updates")
                .is_enabled(!self.model.update_checking)
                .on_click(cx.message(Msg::CheckForUpdates))
                .content(if self.model.update_checking { "Checking…" } else { "Check for Updates" }),
        )];
        if self.model.update_checking {
            btn_row.push(KeyedView::new(
                "spinner",
                ProgressRing::new()
                    .automation_name("Checking for updates")
                    .width(18.0)
                    .height(18.0)
                    .is_active(true)
                    .is_indeterminate(true),
            ));
        }
        update_items.push(KeyedView::new(
            "controls",
            StackPanel::new().orientation(Orientation::Horizontal).spacing(10.0).keyed_children(btn_row),
        ));
        if let Some(res) = &self.model.update_result {
            update_items.push(KeyedView::new("result", update_result_view(res, cx)));
        }

        StackPanel::new().spacing(8.0).children((
            page_header("About & Updates", "Newborg Win Utils — native Rust desktop utility for Windows."),
            card(identity_content),
            section_heading_icon("Updates", Symbol::Download),
            card(StackPanel::new().spacing(10.0).keyed_children(update_items)),
            section_heading_icon("Diagnostics", Symbol::Repair),
            card(
                StackPanel::new().spacing(8.0).children((
                    TextBlock::new()
                        .text(newborg_core::diagnostics::report_count_label(
                            self.model.diagnostic_report_count,
                        ))
                        .font_size(13.0)
                        .font_weight(FontWeight::SEMI_BOLD)
                        .text_wrapping(TextWrapping::Wrap),
                    Button::new()
                        .automation_name("Open Logs Folder")
                        .horizontal_alignment(HorizontalAlignment::Left)
                        .on_click(cx.message(Msg::OpenLogs))
                        .content("Open Logs Folder"),
                    TextBlock::new()
                        .text(features::DIAGNOSTICS_NOTE)
                        .font_size(12.0)
                        .text_wrapping(TextWrapping::Wrap),
                )),
            ),
            card(
                StackPanel::new().spacing(6.0).children((
                    TextBlock::new().text("Privacy").font_weight(FontWeight::SEMI_BOLD),
                    TextBlock::new()
                        .text("Zero telemetry, zero analytics, and no account required. Newborg makes no network connections except when you press Check for Updates. All settings, layouts, display profiles, screenshots, and diagnostic logs stay on this device.")
                        .text_wrapping(TextWrapping::Wrap),
                )),
            ),
            card(
                StackPanel::new().spacing(6.0).children((
                    TextBlock::new().text("Third-party notices").font_weight(FontWeight::SEMI_BOLD),
                    TextBlock::new()
                        .text("Screenshot aspect-ratio presets and frame math adapted from MacScreenshot (MIT). All dependencies use permissive open-source licences (MIT, Apache-2.0, BSD, ISC, Zlib, Unicode-3.0, BSL-1.0, CC0-1.0).")
                        .text_wrapping(TextWrapping::Wrap),
                )),
            ),
        ))
    }
}

/// Schedules a one-shot delayed read of `hotkeys-status.json` after sending `Reload` to the tray.
/// No continuous polling: waits briefly for the tray's IPC drain and registration pass, then reads once.
fn schedule_hotkey_status_refresh(context: &ComponentContext<SettingsApp>) {
    context.spawn_background_with_rejection(
        |_cancel| {
            std::thread::sleep(std::time::Duration::from_millis(200));
            Msg::RefreshHotkeyStatus
        },
        Msg::RefreshHotkeyStatus,
    );
}

fn update_result_view(result: &UpdateCheckResult, cx: &mut ViewContext<SettingsApp>) -> View {
    match result {
        UpdateCheckResult::UpToDate { .. } => InfoBar::new()
            .automation_name("Up to date")
            .message(result.headline())
            .severity(InfoBarSeverity::Success)
            .is_open(true)
            .is_closable(false)
            .into(),
        UpdateCheckResult::NeedsNewerWindows(_) => InfoBar::new()
            .automation_name("Newer Windows required")
            .message(result.headline())
            .severity(InfoBarSeverity::Informational)
            .is_open(true)
            .is_closable(false)
            .into(),
        UpdateCheckResult::Failed(detail) => StackPanel::new().spacing(6.0).children((
            InfoBar::new()
                .automation_name("Update check failed")
                .title(result.headline())
                .message(detail.clone())
                .severity(InfoBarSeverity::Warning)
                .is_open(true)
                .is_closable(false),
            HyperlinkButton::new()
                .automation_name(update::LABS_LINK_LABEL)
                .horizontal_alignment(HorizontalAlignment::Left)
                .on_click(cx.message(Msg::OpenUrl(update::LABS_PAGE_URL.to_string())))
                .content(update::LABS_LINK_LABEL)
                .tooltip(update::LABS_PAGE_URL),
        )),
        UpdateCheckResult::Available(m) => {
            let mut rows: Vec<KeyedView> = vec![KeyedView::new(
                "headline",
                TextBlock::new().text(result.headline()).font_size(15.0).font_weight(FontWeight::SEMI_BOLD),
            )];
            let notes = m.notes_preview();
            if !notes.is_empty() {
                rows.push(KeyedView::new(
                    "notes",
                    TextBlock::new().text(notes).font_size(12.0).text_wrapping(TextWrapping::Wrap),
                ));
            }
            rows.push(KeyedView::new(
                "sha",
                TextBlock::new()
                    .text(newborg_core::update::sha256_caption(&m.sha256))
                    .font_size(11.0)
                    .text_wrapping(TextWrapping::Wrap),
            ));
            rows.push(KeyedView::new(
                "download",
                Button::new()
                    .automation_name("Download update")
                    .style(ButtonStyle::Accent)
                    .horizontal_alignment(HorizontalAlignment::Left)
                    .on_click(cx.message(Msg::OpenUrl(m.msixbundle_url.clone())))
                    .content("Download"),
            ));
            StackPanel::new().spacing(6.0).keyed_children(rows)
        }
    }
}

fn nav_item(page: Page, label: &'static str, symbol: Symbol, active: Page) -> KeyedView {
    KeyedView::new(
        page.tag(),
        NavigationViewItem::new().tag(page.tag()).is_selected(page == active).slots([
            SlotView::new(NavigationViewItemSlot::Icon, SymbolIcon::new().symbol(symbol)),
            SlotView::new(NavigationViewItemSlot::Content, TextBlock::new().text(label)),
        ]),
    )
}

/// Warning shown at the top of the Snap page when PowerToys FancyZones would react to the same
/// drags. windows-reactor 0.100's `InfoBar` exposes neither `ActionButton` nor `Content`, so the
/// fix-it button sits directly under the bar in the same group.
fn fancyzones_warning(conflict: FancyZonesConflict, cx: &mut ViewContext<SettingsApp>) -> View {
    let (title, message, button, fix) = match conflict {
        FancyZonesConflict::BothUseShift => (
            "FancyZones also uses Shift",
            "PowerToys FancyZones is running and snaps windows when you hold Shift while dragging, so both apps would move the same window. Use a different key for Newborg.",
            "Use Ctrl instead",
            SnapModifier::Ctrl,
        ),
        FancyZonesConflict::SnapsEveryDrag => (
            "FancyZones is snapping windows too",
            "PowerToys FancyZones snaps every window you drag unless you hold Shift, so both apps would move the same window. Use Shift for Newborg to keep them apart.",
            "Use Shift",
            SnapModifier::Shift,
        ),
    };
    StackPanel::new().spacing(8.0).children((
        InfoBar::new()
            .automation_name(title)
            .title(title)
            .message(message)
            .severity(InfoBarSeverity::Warning)
            .is_open(true)
            .is_closable(false),
        Button::new()
            .automation_name(button)
            .horizontal_alignment(HorizontalAlignment::Left)
            .on_click(cx.message(Msg::UseModifier(fix)))
            .content(button),
    ))
}

/// Result of the last Caps2Ctrl change. Like the FancyZones warning, the action button sits
/// directly under the bar (windows-reactor 0.100's `InfoBar` has no `ActionButton`).
fn caps_notice_view(notice: &CapsNotice, cx: &mut ViewContext<SettingsApp>) -> View {
    let (message, severity) = match notice {
        CapsNotice::Restart { on } => (
            format!(
                "Sign out or restart Windows to finish turning Caps2Ctrl {}.",
                if *on { "on" } else { "off" }
            ),
            InfoBarSeverity::Success,
        ),
        CapsNotice::Cancelled => (
            "Nothing changed — administrator permission wasn't given.".to_string(),
            InfoBarSeverity::Informational,
        ),
        CapsNotice::Failed(text) => (text.clone(), InfoBarSeverity::Warning),
    };
    let bar = InfoBar::new()
        .automation_name("Caps2Ctrl result")
        .message(message)
        .severity(severity)
        .is_open(true)
        .is_closable(true)
        .on_closed(cx.message(Msg::DismissCapsNotice));
    if matches!(notice, CapsNotice::Restart { .. }) {
        StackPanel::new().spacing(8.0).children((
            bar,
            Button::new()
                .automation_name("Sign out now")
                .horizontal_alignment(HorizontalAlignment::Left)
                .on_click(cx.message(Msg::SignOut))
                .content("Sign out now"),
        ))
    } else {
        bar.into()
    }
}

/// Small neutral pill marking a saved screen that isn't connected (theme brushes only, so it
/// reads in light and dark).
fn inactive_badge() -> View {
    Border::new()
        .background(ThemeBrush::SolidBackground)
        .border_brush(ThemeBrush::CardStroke)
        .border_thickness(Thickness::uniform(1.0))
        .corner_radius(CornerRadius::uniform(4.0))
        .padding(Thickness::new(8.0, 2.0, 8.0, 2.0))
        .content(TextBlock::new().text("Inactive").font_size(12.0).font_weight(FontWeight::SEMI_BOLD))
}

/// Inline confirmation for a pasted grid (Mac PasteGridSheet rows & preview, kept inline so the
/// tray and the rest of the window stay usable).
fn paste_confirmation(
    p: &PendingPaste,
    apply_focus: Option<&ElementRef<Button>>,
    cx: &mut ViewContext<SettingsApp>,
) -> View {
    let l = &p.plan.layout;
    let source = layout_rows::paste_source_line(&p.source_name, p.source_platform.as_deref());
    let layout_line = layout_rows::layout_line(l);
    let replace_line = layout_rows::paste_replace_line(p.replaces_name.as_deref());

    let mut rows: Vec<KeyedView> = vec![KeyedView::new(
        "head",
        StackPanel::new().spacing(2.0).children((
            TextBlock::new()
                .text(layout_rows::paste_title(&p.target_name))
                .font_weight(FontWeight::SEMI_BOLD)
                .text_wrapping(TextWrapping::Wrap),
            TextBlock::new()
                .text(layout_rows::PASTE_SUBTITLE)
                .font_size(12.0)
                .text_wrapping(TextWrapping::Wrap),
        )),
    )];
    let meta = StackPanel::new().spacing(3.0).children((
        paste_meta_row("From", &source),
        paste_meta_row("Size", &p.source_size),
        paste_meta_row("Layout", &layout_line),
    ));
    // The preview sits beside the details so the pinned card stays short.
    if let Some(png_bytes) = &p.thumbnail {
        rows.push(KeyedView::new(
            "preview",
            Grid::new().columns([GridLength::Auto, GridLength::Star(1.0)]).column_spacing(12.0).children((
                Image::new()
                    .grid_column(0)
                    .source_data(EncodedImage::new(png_bytes.clone()))
                    .width(150.0)
                    .height(88.0)
                    .stretch(Stretch::Uniform)
                    .vertical_alignment(VerticalAlignment::Top),
                Border::new().grid_column(1).content(meta),
            )),
        ));
    } else {
        rows.push(KeyedView::new("meta", meta));
    }
    if p.plan.adjusted {
        rows.push(KeyedView::new(
            "adjusted",
            TextBlock::new()
                .text(format!("{ADJUSTED_NOTE}."))
                .font_size(12.0)
                .foreground(Brush::Theme(ThemeBrush::SystemCritical))
                .text_wrapping(TextWrapping::Wrap),
        ));
    }
    rows.push(KeyedView::new(
        "replace",
        TextBlock::new().text(replace_line).font_size(12.0).text_wrapping(TextWrapping::Wrap),
    ));
    let mut apply_btn = Button::new()
        .automation_name("Apply grid")
        .style(ButtonStyle::Accent)
        .on_click(cx.message(Msg::ApplyPaste));
    if let Some(r) = apply_focus {
        apply_btn = apply_btn.element_ref(r);
    }
    rows.push(KeyedView::new(
        "buttons",
        StackPanel::new().orientation(Orientation::Horizontal).spacing(8.0).children((
            apply_btn.content("Apply"),
            Button::new()
                .automation_name("Cancel pasted grid")
                .on_click(cx.message(Msg::CancelPaste))
                .content("Cancel"),
        )),
    ));
    Border::new()
        .background(ThemeBrush::SolidBackground)
        .border_brush(ThemeBrush::CardStroke)
        .border_thickness(Thickness::uniform(1.0))
        .corner_radius(CornerRadius::uniform(6.0))
        .padding(Thickness::uniform(12.0))
        .content(StackPanel::new().spacing(8.0).keyed_children(rows))
}

fn paste_meta_row(label: &str, value: &str) -> View {
    Grid::new().columns([GridLength::Pixel(58.0), GridLength::Star(1.0)]).column_spacing(8.0).children((
        TextBlock::new().grid_column(0).text(label).font_size(12.0).font_weight(FontWeight::SEMI_BOLD),
        TextBlock::new().grid_column(1).text(value).font_size(12.0).text_wrapping(TextWrapping::Wrap),
    ))
}

/// Success notice after a grid was applied, with the one-shot Undo.
fn undo_view(
    message: &str,
    undo_focus: Option<&ElementRef<Button>>,
    cx: &mut ViewContext<SettingsApp>,
) -> View {
    let mut undo_btn = Button::new()
        .automation_name("Undo grid change")
        .grid_column(1)
        .vertical_alignment(VerticalAlignment::Center)
        .on_click(cx.message(Msg::UndoGrid));
    if let Some(r) = undo_focus {
        undo_btn = undo_btn.element_ref(r);
    }
    Grid::new().columns([GridLength::Star(1.0), GridLength::Auto]).column_spacing(8.0).children((
        InfoBar::new()
            .grid_column(0)
            .automation_name("Grid applied")
            .title("Grid applied")
            .message(message.to_string())
            .severity(InfoBarSeverity::Success)
            .is_open(true)
            .is_closable(true)
            .on_closed(cx.message(Msg::DismissUndo)),
        undo_btn.content("Undo"),
    ))
}

/// Connection status pill shared between Settings → Displays and the flyout Displays tab (#40).
pub(crate) fn duo_badge_view(kind: DuoBadgeKind) -> View {
    let (bg, stroke, fg) = match kind {
        DuoBadgeKind::Connected => (
            Brush::Solid(Color { a: 36, r: 16, g: 124, b: 16 }),
            Brush::Solid(Color { a: 140, r: 16, g: 124, b: 16 }),
            Brush::Theme(ThemeBrush::PrimaryText),
        ),
        DuoBadgeKind::OneScreen | DuoBadgeKind::Unsure => (
            Brush::Solid(Color { a: 36, r: 216, g: 122, b: 0 }),
            Brush::Solid(Color { a: 150, r: 216, g: 122, b: 0 }),
            Brush::Theme(ThemeBrush::PrimaryText),
        ),
        DuoBadgeKind::NotConnected => (
            Brush::Theme(ThemeBrush::SolidBackground),
            Brush::Theme(ThemeBrush::CardStroke),
            Brush::Theme(ThemeBrush::PrimaryText),
        ),
    };
    Border::new()
        .background(bg)
        .border_brush(stroke)
        .border_thickness(Thickness::uniform(1.0))
        .corner_radius(CornerRadius::uniform(10.0))
        .padding(Thickness::new(8.0, 2.0, 8.0, 2.0))
        .content(
            TextBlock::new()
                .text(kind.label())
                .font_size(11.0)
                .font_weight(FontWeight::SEMI_BOLD)
                .foreground(fg),
        )
}

/// 2×2 grid of Zenbook Duo arrangement tiles shared by Settings → Displays and the flyout (#39).
pub(crate) fn duo_tiles_grid(
    duo: &DuoSummary,
    module_enabled: bool,
    mut on_apply: impl FnMut(Arrangement) -> Callback<()>,
) -> View {
    let mut cells: Vec<KeyedView> = Vec::with_capacity(4);
    for (idx, arr) in Arrangement::ALL.into_iter().enumerate() {
        let state = flyout::arrangement_tile_state(&duo.connection, arr);
        let enabled = module_enabled && state.enabled;
        let remembered = duo.remembered == Some(arr);
        let subtitle = state.disabled_reason.unwrap_or_else(|| arr.subtitle());

        let mut stack_items: Vec<KeyedView> = Vec::new();
        if let Some(png_bytes) = duo.diagram(arr) {
            let mut img = Image::new()
                .source_data(EncodedImage::new(png_bytes.clone()))
                .width(80.0)
                .height(44.0)
                .stretch(Stretch::Uniform)
                .horizontal_alignment(HorizontalAlignment::Center);
            if !enabled {
                img = img.opacity(0.55);
            }
            stack_items.push(KeyedView::new("diagram", img));
        }
        let mut title_tb = TextBlock::new()
            .text(arr.title())
            .font_size(13.0)
            .font_weight(FontWeight::SEMI_BOLD)
            .horizontal_alignment(HorizontalAlignment::Center);
        let mut sub_tb = TextBlock::new()
            .text(subtitle)
            .font_size(11.0)
            .max_lines(2)
            .text_wrapping(TextWrapping::Wrap)
            .horizontal_alignment(HorizontalAlignment::Center);
        if !enabled {
            title_tb = title_tb.foreground(Brush::Theme(ThemeBrush::PrimaryText)).opacity(0.78);
            sub_tb = sub_tb.foreground(Brush::Theme(ThemeBrush::PrimaryText)).opacity(0.72);
        }
        stack_items.push(KeyedView::new("title", title_tb));
        stack_items.push(KeyedView::new("sub", sub_tb));

        let btn = Button::new()
            .automation_name(format!("{}: {subtitle}", arr.title()))
            .horizontal_alignment(HorizontalAlignment::Stretch)
            .vertical_alignment(VerticalAlignment::Stretch)
            .horizontal_content_alignment(HorizontalAlignment::Stretch)
            .min_height(112.0)
            .is_enabled(enabled)
            .on_click(on_apply(arr));

        let border_brush = if remembered { ThemeBrush::Accent } else { ThemeBrush::CardStroke };
        let border_thick = if remembered { 2.0 } else { 1.0 };
        let tile = Border::new()
            .grid_row((idx / 2) as i32)
            .grid_column((idx % 2) as i32)
            .border_brush(border_brush)
            .border_thickness(Thickness::uniform(border_thick))
            .corner_radius(CornerRadius::uniform(8.0))
            .content(
                btn.content(
                    StackPanel::new()
                        .spacing(4.0)
                        .margin(Thickness::new(2.0, 4.0, 2.0, 4.0))
                        .keyed_children(stack_items),
                ),
            );
        cells.push(KeyedView::new(format!("tile-{arr:?}"), tile));
    }
    Grid::new()
        .columns([GridLength::Star(1.0), GridLength::Star(1.0)])
        .rows([GridLength::Auto, GridLength::Auto])
        .column_spacing(8.0)
        .row_spacing(8.0)
        .keyed_children(cells)
}

fn page_header(title: &str, subtitle: &str) -> View {
    StackPanel::new().spacing(4.0).margin(Thickness::new(0.0, 0.0, 0.0, 8.0)).children((
        TextBlock::new().text(title).font_size(24.0).font_weight(FontWeight::SEMI_BOLD),
        TextBlock::new().text(subtitle).font_size(13.0).text_wrapping(TextWrapping::Wrap),
    ))
}

fn section_heading_icon(title: &str, symbol: Symbol) -> View {
    StackPanel::new()
        .orientation(Orientation::Horizontal)
        .spacing(8.0)
        .margin(Thickness::new(0.0, 12.0, 0.0, 4.0))
        .children((
            SymbolIcon::new().symbol(symbol).vertical_alignment(VerticalAlignment::Center),
            TextBlock::new()
                .text(title)
                .font_size(15.0)
                .font_weight(FontWeight::SEMI_BOLD)
                .vertical_alignment(VerticalAlignment::Center),
        ))
}

fn card(content: impl Into<View>) -> View {
    Border::new()
        .horizontal_alignment(HorizontalAlignment::Stretch)
        .background(ThemeBrush::CardBackground)
        .border_brush(ThemeBrush::CardStroke)
        .border_thickness(Thickness::uniform(1.0))
        .corner_radius(CornerRadius::uniform(8.0))
        .padding(Thickness::uniform(16.0))
        .content(content)
}

fn setting_row(title: &str, description: &str, control: impl Into<View>) -> View {
    card(
        Grid::new().columns([GridLength::Star(1.0), GridLength::Auto]).column_spacing(16.0).children((
            StackPanel::new()
                .spacing(2.0)
                .grid_column(0)
                .vertical_alignment(VerticalAlignment::Center)
                .children((
                    TextBlock::new()
                        .text(title)
                        .font_weight(FontWeight::SEMI_BOLD)
                        .text_wrapping(TextWrapping::Wrap),
                    TextBlock::new().text(description).font_size(12.0).text_wrapping(TextWrapping::Wrap),
                )),
            Border::new()
                .grid_column(1)
                .vertical_alignment(VerticalAlignment::Center)
                .horizontal_alignment(HorizontalAlignment::Right)
                .content(control),
        )),
    )
}
