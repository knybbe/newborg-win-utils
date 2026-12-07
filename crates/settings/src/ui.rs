//! Fluent WinUI 3 settings UI built with `windows-reactor` 0.100.
//! Follows Windows 11 Settings guidelines: NavigationView left rail, 8 px spacing grid,
//! rounded cards (`CardBackground` / `CardStroke`), compact buttons, readable at 100–175% DPI.

use crate::data::{
    CAPS_UNRECOGNISED, CapsDone, CapsNotice, CapsView, DisplayRow, GridSource, PendingPaste, SettingsModel,
    zones_label,
};
use newborg_core::conflicts::FancyZonesConflict;
use newborg_core::duo::Arrangement;
use newborg_core::gridtransfer::ADJUSTED_NOTE;
use newborg_core::hotkeys::HotkeyAction;
use newborg_core::ipc::TrayCommand;
use newborg_core::screenshot::{AspectRatio, WindowSizePreset};
use newborg_core::settings::SnapModifier;
use newborg_platform::paths;
use newborg_platform::process::SETTINGS_WINDOW_TITLE;
use windows_reactor::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    General,
    Snap,
    Screenshot,
    WindowMenu,
    Displays,
    About,
}

impl Page {
    fn tag(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Snap => "snap",
            Self::Screenshot => "screenshot",
            Self::WindowMenu => "window_menu",
            Self::Displays => "displays",
            Self::About => "about",
        }
    }

    fn from_tag(tag: &str) -> Self {
        match tag {
            "snap" => Self::Snap,
            "screenshot" => Self::Screenshot,
            "window_menu" => Self::WindowMenu,
            "displays" => Self::Displays,
            "about" => Self::About,
            _ => Self::General,
        }
    }
}

#[derive(Clone, Debug)]
pub enum Msg {
    SelectPage(Option<String>),
    Refresh,
    DismissNotice,
    // General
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
    /// "Copy grid": the row's grid as JSON on the clipboard.
    CopyGrid(GridSource),
    /// "Paste grid" on a connected row (device).
    PasteGrid(String),
    ApplyPaste,
    CancelPaste,
    UndoGrid,
    DismissUndo,
    DismissRowNotice,
    // Screenshot
    ToggleScreenshot(bool),
    ToggleSaveToPictures(bool),
    ToggleCaptureAfterResize(bool),
    ToggleToast(bool),
    SetRegionAspect(Option<usize>),
    OpenScreenshots,
    ToggleHotkey(HotkeyAction, bool),
    // Window menu
    ToggleWindowMenu(bool),
    // Displays
    ToggleDisplays(bool),
    ApplyDuo(Arrangement),
    SwapDuo,
}

pub struct SettingsApp {
    page: Page,
    model: SettingsModel,
}

impl Component for SettingsApp {
    type Input = ();
    type Message = Msg;

    fn create(_input: &(), _context: &ComponentContext<Self>) -> Self {
        SettingsApp { page: Page::General, model: SettingsModel::load() }
    }

    fn update(&mut self, msg: Msg, context: &ComponentContext<Self>) {
        match msg {
            Msg::SelectPage(Some(tag)) => {
                self.page = Page::from_tag(&tag);
                self.model.refresh_hardware();
                match self.page {
                    Page::Snap => self.model.refresh_conflicts(),
                    Page::General => self.model.refresh_keyboard(),
                    _ => {}
                }
            }
            Msg::SelectPage(None) => {}
            Msg::Refresh => self.model.refresh_hardware(),
            Msg::DismissNotice => self.model.notice = None,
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
            Msg::ToggleSnap(on) => self.model.save_and_notify(|s| s.snap.enabled = on),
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
            Msg::CopyLayout { from, to } => self.model.copy_layout(&from, &to),
            Msg::CopyGrid(source) => self.model.copy_grid_to_clipboard(&source),
            Msg::PasteGrid(device) => self.model.paste_grid(&device),
            Msg::ApplyPaste => self.model.apply_paste(),
            Msg::CancelPaste => self.model.cancel_paste(),
            Msg::UndoGrid => self.model.undo_grid(),
            Msg::DismissUndo => self.model.undo = None,
            Msg::DismissRowNotice => self.model.row_notice = None,
            Msg::ToggleScreenshot(on) => self.model.save_and_notify(|s| s.screenshot.enabled = on),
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
            Msg::ToggleHotkey(action, on) => self.model.set_hotkey_enabled(action, on),
            Msg::ToggleWindowMenu(on) => self.model.save_and_notify(|s| s.window_menu.enabled = on),
            Msg::ToggleDisplays(on) => {
                self.model.save_and_notify(|s| s.displays.enabled = on);
                self.model.refresh_hardware();
            }
            Msg::ApplyDuo(arr) => self.model.notify_tray(&TrayCommand::ApplyDuoPreset { arrangement: arr }),
            Msg::SwapDuo => {
                self.model.notify_tray(&TrayCommand::SwapDuoScreens);
                self.model.refresh_hardware();
            }
        }
    }

    fn view(&self, _input: &(), cx: &mut ViewContext<Self>) -> View {
        cx.window_title(SETTINGS_WINDOW_TITLE);
        cx.window_visuals(
            WindowVisuals::new()
                .backdrop(WindowBackdrop::Mica)
                .theme(WindowTheme::System)
                .client_size(920.0, 660.0)
                .constraints(WindowConstraints {
                    min_width: Some(680.0),
                    min_height: Some(500.0),
                    max_width: None,
                    max_height: None,
                }),
        );

        let nav_items = [
            nav_item(Page::General, "General", Symbol::Setting, self.page),
            nav_item(Page::Snap, "Snap", Symbol::TwoPage, self.page),
            nav_item(Page::Screenshot, "Screenshot", Symbol::Camera, self.page),
            nav_item(Page::WindowMenu, "Window menu", Symbol::More, self.page),
            nav_item(Page::Displays, "Displays", Symbol::Video, self.page),
            nav_item(Page::About, "About", Symbol::Help, self.page),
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
        if let Some(err) = self.model.store_error() {
            body_items.push(KeyedView::new(
                "store_err",
                card(
                    Grid::new()
                        .columns([GridLength::Star(1.0), GridLength::Auto])
                        .column_spacing(16.0)
                        .children((
                            StackPanel::new().spacing(4.0).grid_column(0).children((
                                TextBlock::new()
                                    .text("Configuration file could not be read")
                                    .font_weight(FontWeight::SEMI_BOLD),
                                TextBlock::new()
                                    .text(format!("Running on backup/defaults ({err})."))
                                    .text_wrapping(TextWrapping::Wrap),
                            )),
                            Button::new()
                                .grid_column(1)
                                .vertical_alignment(VerticalAlignment::Center)
                                .on_click(cx.message(Msg::RepairStores))
                                .content("Repair files"),
                        )),
                ),
            ));
        }
        body_items.push(KeyedView::new("page", page_content));

        let scroller = ScrollViewer::new()
            .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
            .horizontal_scroll_bar_visibility(ScrollBarVisibility::Disabled)
            .content(
                StackPanel::new()
                    .spacing(16.0)
                    .margin(Thickness::uniform(24.0))
                    .max_width(760.0)
                    .horizontal_alignment(HorizontalAlignment::Left)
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
                SlotView::new(NavigationViewSlot::Content, scroller),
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
        let theme_label =
            if self.model.system_light { "Light (follows Windows)" } else { "Dark (follows Windows)" };
        let tray_label = if self.model.tray_running { "Running" } else { "Not detected" };

        StackPanel::new().spacing(8.0).children((
            page_header("General", "Startup, appearance, and local diagnostics."),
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
                "Diagnostic logs",
                &format!("Stored locally in {}", paths::logs_dir().display()),
                Button::new().on_click(cx.message(Msg::OpenLogs)).content("Open logs folder"),
            ),
            setting_row(
                "Version",
                if self.model.packaged { "Packaged (MSIX)" } else { "Unpackaged desktop build" },
                TextBlock::new()
                    .text(format!("v{}", newborg_core::VERSION))
                    .vertical_alignment(VerticalAlignment::Center)
                    .font_weight(FontWeight::SEMI_BOLD),
            ),
            section_heading("Keyboard"),
            self.view_keyboard(cx),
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

    fn view_snap(&self, cx: &mut ViewContext<Self>) -> View {
        let snap = &self.model.settings.value.snap;
        let mod_idx = SnapModifier::ALL.iter().position(|&m| m == snap.modifier).unwrap_or(0);
        let mod_labels: Vec<String> = SnapModifier::ALL.iter().map(|m| m.label().to_string()).collect();

        let mut display_cards: Vec<KeyedView> = Vec::new();
        let mut inactive_cards: Vec<KeyedView> = Vec::new();
        // The undo notice sits in its screen's row; if that screen is gone, above the list.
        let orphan_undo = self
            .model
            .undo
            .as_ref()
            .filter(|u| !self.model.display_rows.iter().any(|r| !r.inactive && r.device == u.device));
        if let Some(entry) = orphan_undo {
            display_cards.push(KeyedView::new("undo-orphan", undo_view(&entry.message, cx)));
        }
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
        StackPanel::new().spacing(8.0).children((
            setting_row(
                "Enable Snap",
                "Snap windows into zones when you release them while holding the snap key.",
                ToggleSwitch::new()
                    .automation_name("Enable Snap")
                    .is_on(snap.enabled)
                    .on_toggled(cx.callback(Msg::ToggleSnap)),
            ),
            setting_row(
                "Snap key",
                "Hold this key while dragging a window to show the zones.",
                ComboBox::new()
                    .automation_name("Snap key")
                    .width(140.0)
                    .items_source(mod_labels)
                    .selected_index(mod_idx)
                    .on_selection_changed(cx.callback(Msg::SetModifier)),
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
                "Show zone numbers",
                "Render zone numbers and dimensions on the drag overlay.",
                ToggleSwitch::new()
                    .automation_name("Show zone numbers")
                    .is_on(snap.show_zone_numbers)
                    .on_toggled(cx.callback(Msg::ToggleZoneNumbers)),
            ),
            setting_row(
                "Combine zones near a border",
                &format!(
                    "Release within {} px of the line between two zones to fill both.",
                    snap.clamped_band()
                ),
                Slider::new()
                    .width(180.0)
                    .minimum(4.0)
                    .maximum(48.0)
                    .step_frequency(2.0)
                    .value(f64::from(snap.clamped_band()))
                    .on_value_changed(cx.callback(Msg::SetBand)),
            ),
            section_heading("Display layouts"),
            StackPanel::new().spacing(8.0).keyed_children(display_cards),
        ))
    }

    /// One display row on the Snap page: connected (edit / reset / copy / paste) or inactive
    /// (a saved grid of a screen that isn't connected: copy only).
    fn display_card(&self, row: &DisplayRow, cx: &mut ViewContext<Self>) -> View {
        let m = &self.model;
        let row_key = row.source.row_key();
        let mut items: Vec<KeyedView> = Vec::new();

        let title = if row.is_primary { format!("{} (Primary)", row.name) } else { row.name.clone() };
        let title_text =
            TextBlock::new().text(title).font_weight(FontWeight::SEMI_BOLD).text_wrapping(TextWrapping::Wrap);
        if row.inactive {
            items.push(KeyedView::new(
                "title",
                Grid::new().columns([GridLength::Star(1.0), GridLength::Auto]).column_spacing(8.0).children(
                    (
                        Border::new()
                            .grid_column(0)
                            .vertical_alignment(VerticalAlignment::Center)
                            .content(title_text),
                        Border::new()
                            .grid_column(1)
                            .vertical_alignment(VerticalAlignment::Center)
                            .content(inactive_badge()),
                    ),
                ),
            ));
        } else {
            items.push(KeyedView::new("title", title_text));
        }
        let subtitle = if row.inactive {
            format!("Not connected · {} · {}", row.size_label, row.layout_summary)
        } else {
            format!("{} · {}", row.size_label, row.layout_summary)
        };
        items.push(KeyedView::new(
            "subtitle",
            TextBlock::new().text(subtitle).font_size(12.0).text_wrapping(TextWrapping::Wrap),
        ));

        // Edit / Reset only for connected screens.
        if !row.inactive {
            items.push(KeyedView::new(
                "layout-actions",
                StackPanel::new().orientation(Orientation::Horizontal).spacing(8.0).children((
                    Button::new()
                        .automation_name(format!("Edit layout of {}", row.name))
                        .style(ButtonStyle::Accent)
                        .on_click(cx.message(Msg::EditLayout(row.device.clone())))
                        .content("Edit layout"),
                    Button::new()
                        .automation_name(format!("Reset layout of {}", row.name))
                        .on_click(cx.message(Msg::ResetLayout(row.device.clone())))
                        .content("Reset"),
                )),
            ));
        }

        // Clipboard: Copy grid on every row, Paste grid on connected rows.
        let mut grid_btns: Vec<KeyedView> =
            vec![KeyedView::new(
                "copy-grid",
                Button::new()
                    .automation_name("Copy grid")
                    .on_click(cx.message(Msg::CopyGrid(row.source.clone())))
                    .content(StackPanel::new().orientation(Orientation::Horizontal).spacing(8.0).children((
                        SymbolIcon::new().symbol(Symbol::Copy),
                        TextBlock::new().text("Copy grid"),
                    ))),
            )];
        if !row.inactive {
            grid_btns.push(KeyedView::new(
                "paste-grid",
                Button::new()
                    .automation_name("Paste grid")
                    .on_click(cx.message(Msg::PasteGrid(row.device.clone())))
                    .content(StackPanel::new().orientation(Orientation::Horizontal).spacing(8.0).children((
                        SymbolIcon::new().symbol(Symbol::Paste),
                        TextBlock::new().text("Paste grid"),
                    ))),
            ));
        }
        items.push(KeyedView::new(
            "grid-actions",
            StackPanel::new().orientation(Orientation::Horizontal).spacing(8.0).keyed_children(grid_btns),
        ));

        // Copy to connected screens with the same pixel size: one per line so long names wrap.
        if !row.copy_targets.is_empty() {
            let copy_btns: Vec<KeyedView> = row
                .copy_targets
                .iter()
                .map(|(dev, name)| {
                    let label = format!("Copy grid to {name}");
                    KeyedView::new(
                        format!("copy-to-{dev}"),
                        Button::new()
                            .automation_name(label.clone())
                            .horizontal_alignment(HorizontalAlignment::Left)
                            .on_click(
                                cx.message(Msg::CopyLayout { from: row.source.clone(), to: dev.clone() }),
                            )
                            .content(TextBlock::new().text(label).text_wrapping(TextWrapping::Wrap)),
                    )
                })
                .collect();
            items.push(KeyedView::new("copy-to", StackPanel::new().spacing(8.0).keyed_children(copy_btns)));
        }
        if let Some(reason) = &row.copy_blocked {
            items.push(KeyedView::new(
                "copy-blocked",
                TextBlock::new().text(reason.clone()).font_size(12.0).text_wrapping(TextWrapping::Wrap),
            ));
        }

        if let Some(p) = m.pending_paste.as_ref().filter(|p| !row.inactive && p.device == row.device) {
            items.push(KeyedView::new("paste-confirm", paste_confirmation(p, cx)));
        }
        if let Some(entry) = m.undo.as_ref().filter(|u| !row.inactive && u.device == row.device) {
            items.push(KeyedView::new("undo", undo_view(&entry.message, cx)));
        }
        if let Some(n) = m.row_notice.as_ref().filter(|n| n.row_key == row_key) {
            items.push(KeyedView::new(
                "row-notice",
                InfoBar::new()
                    .automation_name(if n.is_err { "Grid problem" } else { "Grid copied" })
                    .message(n.text.clone())
                    .severity(if n.is_err { InfoBarSeverity::Warning } else { InfoBarSeverity::Success })
                    .is_open(true)
                    .is_closable(true)
                    .on_closed(cx.message(Msg::DismissRowNotice)),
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
                let combo = action.combo().label();
                KeyedView::new(
                    format!("{action:?}"),
                    setting_row(
                        action.title(),
                        &format!(
                            "Shortcut: {combo} (if taken by another app, the conflict is logged safely)"
                        ),
                        ToggleSwitch::new()
                            .automation_name(action.title())
                            .is_on(enabled)
                            .on_toggled(cx.callback(move |on| Msg::ToggleHotkey(action, on))),
                    ),
                )
            })
            .collect();

        StackPanel::new().spacing(8.0).children((
            page_header(
                "Screenshot",
                "Capture windows or regions directly to the clipboard and optional folder.",
            ),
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
                    Button::new().on_click(cx.message(Msg::OpenScreenshots)).content("Open folder"),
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
            section_heading("Window resize presets"),
            card(StackPanel::new().spacing(4.0).keyed_children(preset_views)),
            section_heading("Global hotkeys"),
            StackPanel::new().spacing(8.0).keyed_children(hotkey_cards),
        ))
    }

    fn view_window_menu(&self, cx: &mut ViewContext<Self>) -> View {
        let enabled = self.model.settings.value.window_menu.enabled;
        StackPanel::new().spacing(8.0).children((
            page_header("Window menu", "Compact action menu anchored at the foreground window's title bar."),
            setting_row(
                "Enable Window menu",
                "Open with Ctrl+Alt+Shift+M or from the system tray menu.",
                ToggleSwitch::new()
                    .automation_name("Enable Window menu")
                    .is_on(enabled)
                    .on_toggled(cx.callback(Msg::ToggleWindowMenu)),
            ),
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
                        .text("• Resize to standard presets (720p, 1080p, 1440p, 4K, 1:1, 4:3, 16:10)")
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

        let preset_cards: Vec<KeyedView> = Arrangement::ALL
            .into_iter()
            .map(|arr| {
                let remembered = self.model.duo.remembered == Some(arr);
                let title =
                    if remembered { format!("{} (Last kept)", arr.title()) } else { arr.title().to_string() };
                KeyedView::new(
                    format!("{arr:?}"),
                    setting_row(
                        &title,
                        arr.subtitle(),
                        Button::new()
                            .is_enabled(self.model.duo.available)
                            .on_click(cx.message(Msg::ApplyDuo(arr)))
                            .content("Apply"),
                    ),
                )
            })
            .collect();

        let mut items: Vec<KeyedView> = vec![
            KeyedView::new(
                "hdr",
                page_header("Displays", "Zenbook Duo presets with 15-second automatic revert protection."),
            ),
            KeyedView::new(
                "enable",
                setting_row(
                    "Enable Displays presets",
                    "Arrange the Duo screens with one click. Changes revert automatically after 15 seconds unless you click Keep.",
                    ToggleSwitch::new()
                        .automation_name("Enable Displays presets")
                        .is_on(enabled)
                        .on_toggled(cx.callback(Msg::ToggleDisplays)),
                ),
            ),
            KeyedView::new("screens_hdr", section_heading("Detected screens")),
            KeyedView::new(
                "screens_card",
                card(
                    StackPanel::new().spacing(8.0).children((
                        StackPanel::new().spacing(4.0).keyed_children(screen_rows),
                        StackPanel::new().orientation(Orientation::Horizontal).spacing(8.0).children((
                            Button::new().on_click(cx.message(Msg::Refresh)).content("Refresh displays"),
                            Button::new()
                                .is_enabled(self.model.duo.available)
                                .on_click(cx.message(Msg::SwapDuo))
                                .content("Swap upper / lower"),
                        )),
                    )),
                ),
            ),
            KeyedView::new("presets_hdr", section_heading("Duo presets")),
        ];

        if let Some(reason) = &self.model.duo.reason {
            items.push(KeyedView::new(
                "duo_reason",
                InfoBar::new()
                    .title("Duo presets unavailable")
                    .message(reason.clone())
                    .severity(InfoBarSeverity::Informational)
                    .is_open(true)
                    .is_closable(false),
            ));
        } else if let (Some(u), Some(l)) = (&self.model.duo.upper, &self.model.duo.lower) {
            items.push(KeyedView::new(
                "duo_pair",
                InfoBar::new()
                    .title("Duo pair ready")
                    .message(format!("Upper: {u} · Lower: {l}"))
                    .severity(InfoBarSeverity::Success)
                    .is_open(true)
                    .is_closable(false),
            ));
        }
        items.extend(preset_cards);

        StackPanel::new().spacing(8.0).keyed_children(items)
    }

    fn view_about(&self, cx: &mut ViewContext<Self>) -> View {
        StackPanel::new().spacing(8.0).children((
            page_header("About", "Newborg Win Utils — native Rust desktop utility for Windows."),
            card(
                StackPanel::new().spacing(8.0).children((
                    TextBlock::new()
                        .text(format!("Newborg Win Utils v{}", newborg_core::VERSION))
                        .font_size(18.0)
                        .font_weight(FontWeight::SEMI_BOLD),
                    TextBlock::new().text("Copyright (c) 2026 Kim Nyberg · MIT License"),
                    TextBlock::new()
                        .text("Snap windows into exact zones, take pixel-perfect screenshots and arrange your displays. Small, fast and private.")
                        .text_wrapping(TextWrapping::Wrap),
                )),
            ),
            card(
                StackPanel::new().spacing(6.0).children((
                    TextBlock::new().text("Privacy").font_weight(FontWeight::SEMI_BOLD),
                    TextBlock::new()
                        .text("Zero telemetry, zero analytics, zero network connections, and no account required. All settings, layouts, display profiles, screenshots, and diagnostic logs stay exclusively on this device.")
                        .text_wrapping(TextWrapping::Wrap),
                )),
            ),
            card(
                StackPanel::new().spacing(6.0).children((
                    TextBlock::new().text("Third-party notices").font_weight(FontWeight::SEMI_BOLD),
                    TextBlock::new()
                        .text("Screenshot aspect-ratio presets and frame math adapted from MacScreenshot (MIT). All dependencies use permissive open-source licences (MIT, Apache-2.0, BSD, ISC, Zlib, Unicode-3.0, BSL-1.0, CC0-1.0).")
                        .text_wrapping(TextWrapping::Wrap),
                    Button::new().on_click(cx.message(Msg::OpenLogs)).content("Open logs folder"),
                )),
            ),
        ))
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

/// Inline confirmation for a pasted grid (in the target row; never modal, so the tray and the
/// rest of the window stay usable). Like the other notices, the buttons sit under the bar
/// because windows-reactor 0.100's `InfoBar` has no `ActionButton`.
fn paste_confirmation(p: &PendingPaste, cx: &mut ViewContext<SettingsApp>) -> View {
    let l = &p.plan.layout;
    let mut message =
        format!("“{}” ({}) from {} · {}.", l.name, zones_label(l.zones.len()), p.source_name, p.source_size);
    if p.plan.adjusted {
        message.push_str(&format!(" {ADJUSTED_NOTE}."));
    }
    match &p.replaces_name {
        Some(old) => message.push_str(&format!(
            " It replaces the current grid “{old}” on {} (that grid stays saved).",
            p.target_name
        )),
        None => message.push_str(&format!(" {} has no saved grid yet.", p.target_name)),
    }
    StackPanel::new().spacing(8.0).children((
        InfoBar::new()
            .automation_name("Pasted grid preview")
            .title(format!("Use this grid on {}?", p.target_name))
            .message(message)
            .severity(InfoBarSeverity::Informational)
            .is_open(true)
            .is_closable(false),
        StackPanel::new().orientation(Orientation::Horizontal).spacing(8.0).children((
            Button::new()
                .automation_name("Apply pasted grid")
                .style(ButtonStyle::Accent)
                .on_click(cx.message(Msg::ApplyPaste))
                .content("Apply"),
            Button::new()
                .automation_name("Cancel pasted grid")
                .on_click(cx.message(Msg::CancelPaste))
                .content("Cancel"),
        )),
    ))
}

/// Success notice after a grid was applied, with the one-shot Undo.
fn undo_view(message: &str, cx: &mut ViewContext<SettingsApp>) -> View {
    StackPanel::new().spacing(8.0).children((
        InfoBar::new()
            .automation_name("Grid applied")
            .title("Grid applied")
            .message(message.to_string())
            .severity(InfoBarSeverity::Success)
            .is_open(true)
            .is_closable(true)
            .on_closed(cx.message(Msg::DismissUndo)),
        Button::new()
            .automation_name("Undo grid change")
            .horizontal_alignment(HorizontalAlignment::Left)
            .on_click(cx.message(Msg::UndoGrid))
            .content("Undo"),
    ))
}

fn page_header(title: &str, subtitle: &str) -> View {
    StackPanel::new().spacing(4.0).margin(Thickness::new(0.0, 0.0, 0.0, 8.0)).children((
        TextBlock::new().text(title).font_size(24.0).font_weight(FontWeight::SEMI_BOLD),
        TextBlock::new().text(subtitle).font_size(13.0).text_wrapping(TextWrapping::Wrap),
    ))
}

fn section_heading(title: &str) -> View {
    TextBlock::new()
        .text(title)
        .font_size(15.0)
        .font_weight(FontWeight::SEMI_BOLD)
        .margin(Thickness::new(0.0, 12.0, 0.0, 4.0))
        .into()
}

fn card(content: impl Into<View>) -> View {
    Border::new()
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
