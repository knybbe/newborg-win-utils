//! Borderless WinUI 3 tray flyout (`newborg-settings.exe --flyout`), mirroring
//! `M:NewborgMacUtils/MenuBarView.swift` and its hosted panels (Screenshot, Snap, Displays)
//! with physical pixels (`px`), light/dark theme support, lazy-loaded tabs, and anchored placement.

use crate::data::{
    DisplayRow, DuoSummary, GridSource, build_duo_summary, build_snap_rows, encode_app_glyph, log_flyout_line,
};
use crate::ui::{duo_badge_view, duo_tiles_grid, window_theme_of};
use newborg_core::display::MonitorInfo;
use newborg_core::duo::{Arrangement, DisplayProfiles, DuoConnection};
use newborg_core::features::Module;
use newborg_core::feedback::{CUSTOM_SIZE_INVALID, custom_size_hint, parse_custom_size};
use newborg_core::flyout::{
    self, CAPTURING_LABEL, COPY_SCREENSHOT_LABEL, FLYOUT_MARGIN_DIP, FLYOUT_STATE_FILE, FLYOUT_WIDTH_DIP,
    FlyoutStateFile, FlyoutTab, NO_WINDOW_SUBTITLE, NO_WINDOW_TITLE, SettingsPage, TargetWindowInfo,
    ThemeOverride,
};
use newborg_core::geometry::{PixelRect, scale_px};
use newborg_core::gridtransfer::DisplayCatalog;
use newborg_core::ipc::TrayCommand;
use newborg_core::layout::LayoutDocument;
use newborg_core::layout_rows;
use newborg_core::library::LayoutLibrary;
use newborg_core::raster::Color as CoreColor;
use newborg_core::screenshot::{AspectRatio, DimensionPreservation, WindowSizePreset};
use newborg_core::settings::AppSettings;
use newborg_core::store::{JsonFileStore, Persisted, StdFs};
use newborg_platform::process::FLYOUT_WINDOW_TITLE;
use newborg_platform::{Hwnd, flyout as plat_flyout, input, ipc, monitors, paths, theme, winpos};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows_reactor::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FlyoutInit {
    pub icon_rect: Option<PixelRect>,
    pub target_hwnd: Option<u64>,
    pub theme: Option<ThemeOverride>,
    pub start: Instant,
}

#[derive(Clone, Debug)]
pub enum FlyoutMsg {
    OpenSettings(Option<SettingsPage>),
    ToggleWindowMenu(bool),
    SelectTab(FlyoutTab),
    EnableModule(Module),
    // Screenshot
    SetPreservation(DimensionPreservation),
    ResizeAspect(String),
    ResizePreset(String),
    CustomWidthChanged(String),
    CustomHeightChanged(String),
    ApplyCustomSize,
    CaptureWindow,
    ActionFeedback(Option<FlyoutStateFile>),
    // Snap
    EditLayout(String),
    CopyLayout { from: GridSource, to: String, to_name: String },
    // Displays
    ApplyDuo(Arrangement),
    // Footer
    QuitApp,
}

pub struct FlyoutApp {
    settings: Persisted<AppSettings>,
    tab: FlyoutTab,
    accent: CoreColor,
    dark_theme: bool,
    app_glyph: Option<Arc<[u8]>>,
    // Flyout geometry computed once on startup
    height_dip: f64,
    anchor_rect: PixelRect,
    // Screenshot tab state
    state_seq: u64,
    target: Option<TargetWindowInfo>,
    target_icon: Option<Arc<[u8]>>,
    custom_w: String,
    custom_h: String,
    is_capturing: bool,
    status_message: Option<String>,
    // Lazy-loaded Snap tab state
    snap_loaded: bool,
    monitors: Vec<MonitorInfo>,
    layouts: Option<Persisted<LayoutDocument>>,
    library: LayoutLibrary,
    display_rows: Vec<DisplayRow>,
    snap_message: Option<String>,
    // Lazy-loaded Displays tab state
    displays_loaded: bool,
    duo: DuoSummary,
}

impl FlyoutApp {
    fn read_state_file() -> FlyoutStateFile {
        let path = paths::local_state_dir().join(FLYOUT_STATE_FILE);
        std::fs::read(&path).ok().and_then(|b| FlyoutStateFile::parse(&b)).unwrap_or_default()
    }

    /// Live metadata (and, when asked, the 64×64 icon) of the target window the tray passed with
    /// `--target-hwnd`. Read in this process so the title and icon never touch the disk.
    fn read_target(hwnd: Option<u64>, with_icon: bool) -> (Option<TargetWindowInfo>, Option<Arc<[u8]>>) {
        let Some(h) = hwnd.map(Hwnd::from_u64) else {
            return (None, None);
        };
        let Some(frame) = winpos::visible_frame(h).filter(PixelRect::is_positive) else {
            return (None, None);
        };
        let icon = if with_icon {
            winpos::extract_window_icon_png(h, 64).filter(|b| !b.is_empty()).map(Arc::from)
        } else {
            None
        };
        let info = TargetWindowInfo {
            hwnd: h.as_u64(),
            app_name: winpos::app_display_name(h),
            title: winpos::title(h),
            width: frame.width,
            height: frame.height,
            has_icon: icon.is_some(),
        };
        (Some(info), icon)
    }

    fn save_settings_and_reload(&mut self, mutate: impl FnOnce(&mut AppSettings)) {
        if let Err(e) = self.settings.update(|s| {
            mutate(s);
            *s = s.clone().sanitized();
        }) {
            self.status_message = Some(format!("Could not save settings: {e}"));
            return;
        }
        let _ = ipc::send_tray_command(&TrayCommand::Reload);
    }

    fn ensure_tab_loaded(&mut self, tab: FlyoutTab) {
        match tab {
            FlyoutTab::Screenshot => {}
            FlyoutTab::Snap if !self.snap_loaded => self.load_snap(),
            FlyoutTab::Displays if !self.displays_loaded => self.load_displays(),
            _ => {}
        }
    }

    fn load_snap(&mut self) {
        let dir = paths::local_state_dir();
        let layouts_store = JsonFileStore::new(dir.join("layouts.json"), StdFs)
            .with_decoder(|b| LayoutDocument::decode(b).map_err(|e| e.to_string()));
        let layouts = Persisted::load(layouts_store, LayoutDocument::default);
        let library = LayoutLibrary::new(layouts.value.clone());
        let mons = monitors::enumerate();
        let catalog_store = DisplayCatalog::store(&dir, StdFs);
        let catalog = DisplayCatalog::load(&catalog_store);
        self.display_rows = build_snap_rows(&mons, &library, &catalog, self.accent, self.dark_theme);
        self.monitors = mons;
        self.library = library;
        self.layouts = Some(layouts);
        self.snap_loaded = true;
    }

    fn load_displays(&mut self) {
        let dir = paths::local_state_dir();
        let profiles_store = JsonFileStore::new(dir.join("display-profiles.json"), StdFs);
        let profiles = Persisted::load(profiles_store, DisplayProfiles::default);
        self.duo = build_duo_summary(
            &profiles.value,
            self.settings.value.displays.enabled,
            self.accent,
            self.dark_theme,
        );
        self.displays_loaded = true;
    }

    fn copy_layout(&mut self, from: &GridSource, to_device: &str, to_name: &str) {
        let Some(dst) = self.monitors.iter().find(|m| m.device == to_device).cloned() else {
            return;
        };
        let src_layout = match from {
            GridSource::Connected(dev) => self
                .monitors
                .iter()
                .find(|m| m.device == *dev)
                .and_then(|m| self.library.active_layout(&m.key))
                .cloned(),
            GridSource::Saved(id) => self.library.layout(*id).cloned(),
        };
        let Some(src_layout) = src_layout else {
            self.snap_message = Some("Create a layout on the source screen first.".into());
            return;
        };
        match self.library.copy_and_activate(src_layout.id, &dst.key, Some(dst.usable_local())) {
            Ok(_) => {
                if let Some(layouts) = self.layouts.as_mut() {
                    let doc = self.library.document.clone();
                    if let Err(e) = layouts.update(|d| *d = doc) {
                        self.snap_message = Some(format!("Could not save layouts: {e}"));
                        return;
                    }
                }
                let _ = ipc::send_tray_command(&TrayCommand::Reload);
                self.snap_message = Some(format!("Copied to {to_name}."));
                self.load_snap();
            }
            Err(e) => {
                self.snap_message = Some(e.to_string());
            }
        }
    }

    /// One-shot background waiter for the tray's updated `flyout-state.json` after a resize or
    /// capture command (runs only while an action is in flight; zero idle polling).
    fn await_action_feedback(&self, context: &ComponentContext<Self>) {
        let prev_seq = self.state_seq;
        context.spawn_background_with_rejection(
            move |cancel| {
                let path = paths::local_state_dir().join(FLYOUT_STATE_FILE);
                for _ in 0..24 {
                    if cancel.is_cancelled() {
                        return FlyoutMsg::ActionFeedback(None);
                    }
                    std::thread::sleep(Duration::from_millis(65));
                    if let Some(st) = std::fs::read(&path).ok().and_then(|b| FlyoutStateFile::parse(&b))
                        && st.seq > prev_seq
                    {
                        return FlyoutMsg::ActionFeedback(Some(st));
                    }
                }
                FlyoutMsg::ActionFeedback(None)
            },
            FlyoutMsg::ActionFeedback(None),
        );
    }

    fn compute_anchor(icon_rect: Option<PixelRect>) -> (f64, PixelRect) {
        let geoms = monitors::enumerate_geometry();
        let pairs: Vec<(PixelRect, bool)> = geoms.iter().map(|(b, _, _, p)| (*b, *p)).collect();
        let cursor = input::cursor_pos();
        let idx = flyout::pick_flyout_monitor_index(&pairs, icon_rect, cursor);
        if let Some((bounds, work, scale, _)) = idx.and_then(|i| geoms.get(i).copied()) {
            let h_dip = flyout::flyout_height_dip(work.height, scale);
            let size_px = flyout::flyout_size_px(work.height, scale);
            let margin_px = scale_px(FLYOUT_MARGIN_DIP, scale);
            let rect = flyout::anchor_flyout(icon_rect, bounds, work, size_px, margin_px);
            (h_dip, rect)
        } else {
            let fallback_h = flyout::FLYOUT_PREFERRED_HEIGHT_DIP;
            let rect = PixelRect::new(100, 100, FLYOUT_WIDTH_DIP as i32, fallback_h as i32);
            (fallback_h, rect)
        }
    }
}

impl Component for FlyoutApp {
    type Input = FlyoutInit;
    type Message = FlyoutMsg;

    fn create(input: &FlyoutInit, _context: &ComponentContext<Self>) -> Self {
        let dir = paths::local_state_dir();
        let settings_store = JsonFileStore::new(dir.join("settings.json"), StdFs);
        let mut settings = Persisted::load(settings_store, AppSettings::default);
        settings.value = settings.value.clone().sanitized();

        let accent = theme::accent_color();
        let dark_theme = match input.theme {
            Some(ThemeOverride::Light) => false,
            Some(ThemeOverride::Dark) => true,
            None => !theme::is_app_light_theme(),
        };
        let app_glyph = encode_app_glyph(accent, dark_theme);
        let state = Self::read_state_file();
        let (target, target_icon) = Self::read_target(input.target_hwnd, true);
        let tab = settings.value.flyout_tab;
        let custom_w = settings.value.screenshot.custom_width.to_string();
        let custom_h = settings.value.screenshot.custom_height.to_string();
        let (height_dip, anchor_rect) = Self::compute_anchor(input.icon_rect);

        let mut app = FlyoutApp {
            settings,
            tab,
            accent,
            dark_theme,
            app_glyph,
            height_dip,
            anchor_rect,
            state_seq: state.seq,
            target,
            target_icon,
            custom_w,
            custom_h,
            is_capturing: false,
            status_message: state.last_message,
            snap_loaded: false,
            monitors: Vec::new(),
            layouts: None,
            library: LayoutLibrary::default(),
            display_rows: Vec::new(),
            snap_message: None,
            displays_loaded: false,
            duo: DuoSummary::empty(),
        };
        // Only load the initially selected tab so cold start stays minimal.
        app.ensure_tab_loaded(tab);
        app
    }

    fn update(&mut self, msg: FlyoutMsg, context: &ComponentContext<Self>) {
        match msg {
            FlyoutMsg::OpenSettings(page) => {
                let cmd = match page {
                    Some(p) => TrayCommand::OpenSettingsPage { page: p.tag().into() },
                    None => TrayCommand::OpenSettings,
                };
                let _ = ipc::send_tray_command(&cmd);
                let _ = context.window().request_close();
            }
            FlyoutMsg::ToggleWindowMenu(on) => {
                self.save_settings_and_reload(|s| s.window_menu.enabled = on);
            }
            FlyoutMsg::SelectTab(tab) => {
                if self.tab != tab {
                    self.tab = tab;
                    // The tray stores just this field; no settings.json rewrite + full reload.
                    self.settings.value.flyout_tab = tab;
                    let _ = ipc::send_tray_command(&TrayCommand::SetFlyoutTab { tab });
                    self.ensure_tab_loaded(tab);
                }
            }
            FlyoutMsg::EnableModule(module) => {
                self.save_settings_and_reload(|s| module.set_enabled(s, true));
                match module {
                    Module::Snap => self.load_snap(),
                    Module::Displays => self.load_displays(),
                    _ => {}
                }
            }
            FlyoutMsg::SetPreservation(keep) => {
                if self.settings.value.screenshot.preservation != keep {
                    self.save_settings_and_reload(|s| s.screenshot.preservation = keep);
                }
            }
            FlyoutMsg::ResizeAspect(id) => {
                let keep = self.settings.value.screenshot.preservation;
                if let Err(e) = ipc::send_tray_command(&TrayCommand::ResizeTargetAspect { id, keep }) {
                    self.status_message = Some(format!("Tray app is not running ({e})."));
                } else {
                    self.await_action_feedback(context);
                }
            }
            FlyoutMsg::ResizePreset(id) => {
                if let Err(e) = ipc::send_tray_command(&TrayCommand::ResizeTargetPreset { id }) {
                    self.status_message = Some(format!("Tray app is not running ({e})."));
                } else {
                    self.await_action_feedback(context);
                }
            }
            FlyoutMsg::CustomWidthChanged(v) => self.custom_w = v,
            FlyoutMsg::CustomHeightChanged(v) => self.custom_h = v,
            FlyoutMsg::ApplyCustomSize => {
                let Some((width, height)) = parse_custom_size(&self.custom_w, &self.custom_h) else {
                    self.status_message = Some(CUSTOM_SIZE_INVALID.into());
                    return;
                };
                if let Err(e) = ipc::send_tray_command(&TrayCommand::ResizeTargetCustom { width, height }) {
                    self.status_message = Some(format!("Tray app is not running ({e})."));
                } else {
                    self.await_action_feedback(context);
                }
            }
            FlyoutMsg::CaptureWindow => {
                if self.is_capturing {
                    return;
                }
                self.is_capturing = true;
                if let Err(e) = ipc::send_tray_command(&TrayCommand::CaptureWindow) {
                    self.is_capturing = false;
                    self.status_message = Some(format!("Tray app is not running ({e})."));
                } else {
                    self.await_action_feedback(context);
                }
            }
            FlyoutMsg::ActionFeedback(state) => {
                self.is_capturing = false;
                if let Some(st) = state {
                    self.state_seq = st.seq;
                    // Refresh the size shown for the target after a resize (live, no icon).
                    let hwnd = self.target.as_ref().map(|t| t.hwnd);
                    if let (Some(mut info), _) = Self::read_target(hwnd, false) {
                        info.has_icon = self.target_icon.is_some();
                        self.target = Some(info);
                    }
                    if st.last_message.is_some() {
                        self.status_message = st.last_message;
                    }
                }
            }
            FlyoutMsg::EditLayout(device) => {
                let _ = ipc::send_tray_command(&TrayCommand::EditLayout { device });
                let _ = context.window().request_close();
            }
            FlyoutMsg::CopyLayout { from, to, to_name } => {
                self.copy_layout(&from, &to, &to_name);
            }
            FlyoutMsg::ApplyDuo(arrangement) => {
                let _ = ipc::send_tray_command(&TrayCommand::ApplyDuoPreset { arrangement });
                let _ = context.window().request_close();
            }
            FlyoutMsg::QuitApp => {
                let _ = ipc::send_tray_command(&TrayCommand::Quit);
                let _ = context.window().request_close();
            }
        }
    }

    fn view(&self, input: &FlyoutInit, cx: &mut ViewContext<Self>) -> View {
        cx.window_title(FLYOUT_WINDOW_TITLE);
        cx.window_visuals(
            WindowVisuals::new()
                .backdrop(WindowBackdrop::Acrylic)
                .theme(window_theme_of(input.theme))
                .client_size(FLYOUT_WIDTH_DIP, self.height_dip)
                .constraints(WindowConstraints {
                    min_width: Some(FLYOUT_WIDTH_DIP),
                    min_height: Some(flyout::FLYOUT_MIN_HEIGHT_DIP),
                    max_width: Some(FLYOUT_WIDTH_DIP),
                    max_height: Some(self.height_dip),
                }),
        );

        let anchor_rect = self.anchor_rect;
        let start = input.start;
        cx.use_effect("flyout-hwnd-setup", (), move || {
            if let Some(hwnd) = plat_flyout::find_own_window_by_title(FLYOUT_WINDOW_TITLE) {
                let _ = plat_flyout::configure_flyout_window(hwnd, anchor_rect);
                let elapsed_ms = start.elapsed().as_millis();
                log_flyout_line(&format!("flyout visible in {elapsed_ms} ms"));
            }
            None
        });

        let header = self.view_header(cx);
        let top_controls = self.view_top_controls(cx);
        let panel_view = self.view_panel(cx);
        let bottom = self.view_pinned_bottom(cx);

        let scroller = ScrollViewer::new()
            .grid_row(2)
            .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
            .horizontal_scroll_bar_visibility(ScrollBarVisibility::Disabled)
            .content(Border::new().padding(Thickness::new(0.0, 0.0, 0.0, 2.0)).content(panel_view));

        Border::new()
            .border_brush(ThemeBrush::CardStroke)
            .border_thickness(Thickness::uniform(1.0))
            .corner_radius(CornerRadius::uniform(8.0))
            .padding(Thickness::uniform(12.0))
            .content(
                Grid::new()
                    .rows([GridLength::Auto, GridLength::Auto, GridLength::Star(1.0), GridLength::Auto])
                    .row_spacing(8.0)
                    .children((
                        Border::new().grid_row(0).content(header),
                        Border::new().grid_row(1).content(top_controls),
                        scroller,
                        Border::new().grid_row(3).content(bottom),
                    )),
            )
    }
}

impl FlyoutApp {
    fn view_header(&self, cx: &mut ViewContext<Self>) -> View {
        let glyph: View = if let Some(png_bytes) = &self.app_glyph {
            Image::new()
                .source_data(EncodedImage::new(png_bytes.clone()))
                .width(28.0)
                .height(28.0)
                .stretch(Stretch::Uniform)
                .vertical_alignment(VerticalAlignment::Center)
                .into()
        } else {
            SymbolIcon::new().symbol(Symbol::AllApps).vertical_alignment(VerticalAlignment::Center).into()
        };

        Grid::new()
            .columns([GridLength::Auto, GridLength::Star(1.0), GridLength::Auto])
            .column_spacing(10.0)
            .children((
                Border::new().grid_column(0).vertical_alignment(VerticalAlignment::Center).content(glyph),
                TextBlock::new()
                    .grid_column(1)
                    .text("Newborg Win Utils")
                    .font_size(15.0)
                    .font_weight(FontWeight::SEMI_BOLD)
                    .vertical_alignment(VerticalAlignment::Center),
                Button::new()
                    .grid_column(2)
                    .style(ButtonStyle::Subtle)
                    .automation_name("Settings")
                    .on_click(cx.message(FlyoutMsg::OpenSettings(None)))
                    .content(SymbolIcon::new().symbol(Symbol::Setting))
                    .tooltip("Settings"),
            ))
    }

    fn view_top_controls(&self, cx: &mut ViewContext<Self>) -> View {
        let window_menu_row = Grid::new()
            .horizontal_alignment(HorizontalAlignment::Stretch)
            .columns([GridLength::Auto, GridLength::Star(1.0), GridLength::Auto])
            .column_spacing(8.0)
            .children((
                SymbolIcon::new()
                    .grid_column(0)
                    .symbol(Symbol::More)
                    .vertical_alignment(VerticalAlignment::Center),
                TextBlock::new()
                    .grid_column(1)
                    .text("Window Menu")
                    .font_size(13.0)
                    .vertical_alignment(VerticalAlignment::Center),
                Border::new()
                    .grid_column(2)
                    .horizontal_alignment(HorizontalAlignment::Right)
                    .vertical_alignment(VerticalAlignment::Center)
                    .content(
                        ToggleSwitch::new()
                            .min_width(0.0)
                            .horizontal_alignment(HorizontalAlignment::Right)
                            .automation_name("Window Menu")
                            .is_on(self.settings.value.window_menu.enabled)
                            .on_toggled(cx.callback(FlyoutMsg::ToggleWindowMenu)),
                    ),
            ));

        let tab_btn = |col: i32, tab: FlyoutTab, symbol: Symbol, cx: &mut ViewContext<Self>| {
            let selected = self.tab == tab;
            Button::new()
                .grid_column(col)
                .automation_name(tab.title())
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .style(if selected { ButtonStyle::Accent } else { ButtonStyle::Subtle })
                .on_click(cx.message(FlyoutMsg::SelectTab(tab)))
                .content(
                    StackPanel::new()
                        .orientation(Orientation::Horizontal)
                        .spacing(5.0)
                        .horizontal_alignment(HorizontalAlignment::Center)
                        .children((
                            SymbolIcon::new().symbol(symbol).vertical_alignment(VerticalAlignment::Center),
                            TextBlock::new()
                                .text(tab.title())
                                .font_size(12.0)
                                .font_weight(if selected {
                                    FontWeight::SEMI_BOLD
                                } else {
                                    FontWeight::NORMAL
                                })
                                .vertical_alignment(VerticalAlignment::Center),
                        )),
                )
        };

        let tabs = Border::new()
            .background(ThemeBrush::CardBackground)
            .border_brush(ThemeBrush::CardStroke)
            .border_thickness(Thickness::uniform(1.0))
            .corner_radius(CornerRadius::uniform(6.0))
            .padding(Thickness::uniform(2.0))
            .content(
                Grid::new()
                    .columns([GridLength::Star(1.0), GridLength::Star(1.0), GridLength::Star(1.0)])
                    .column_spacing(2.0)
                    .children((
                        tab_btn(0, FlyoutTab::Screenshot, Symbol::Camera, cx),
                        tab_btn(1, FlyoutTab::Snap, Symbol::TwoPage, cx),
                        tab_btn(2, FlyoutTab::Displays, Symbol::Video, cx),
                    )),
            );

        StackPanel::new().spacing(8.0).children((window_menu_row, tabs))
    }

    fn view_panel(&self, cx: &mut ViewContext<Self>) -> View {
        let module = self.tab.module();
        if !module.is_enabled(&self.settings.value) {
            return flyout_card(
                StackPanel::new().spacing(10.0).children((
                    TextBlock::new()
                        .text(self.tab.disabled_heading())
                        .font_size(15.0)
                        .font_weight(FontWeight::SEMI_BOLD),
                    Button::new()
                        .automation_name("Turn On")
                        .style(ButtonStyle::Accent)
                        .horizontal_alignment(HorizontalAlignment::Left)
                        .on_click(cx.message(FlyoutMsg::EnableModule(module)))
                        .content("Turn On"),
                )),
            );
        }
        match self.tab {
            FlyoutTab::Screenshot => self.view_screenshot_tab(cx),
            FlyoutTab::Snap => self.view_snap_tab(cx),
            FlyoutTab::Displays => self.view_displays_tab(cx),
        }
    }

    fn view_screenshot_tab(&self, cx: &mut ViewContext<Self>) -> View {
        let target_card = self.view_target_card();

        // Aspect ratio card
        let keep = self.settings.value.screenshot.preservation;
        let keep_toggle = Border::new()
            .grid_column(1)
            .background(ThemeBrush::SolidBackground)
            .border_brush(ThemeBrush::CardStroke)
            .border_thickness(Thickness::uniform(1.0))
            .corner_radius(CornerRadius::uniform(5.0))
            .padding(Thickness::uniform(2.0))
            .content(
                Grid::new().columns([GridLength::Auto, GridLength::Auto]).column_spacing(2.0).children((
                    Button::new()
                        .grid_column(0)
                        .automation_name(DimensionPreservation::PreserveWidth.menu_label())
                        .style(if keep == DimensionPreservation::PreserveWidth {
                            ButtonStyle::Accent
                        } else {
                            ButtonStyle::Subtle
                        })
                        .on_click(
                            cx.message(FlyoutMsg::SetPreservation(DimensionPreservation::PreserveWidth)),
                        )
                        .content(TextBlock::new().text("Width").font_size(11.0))
                        .tooltip(DimensionPreservation::PreserveWidth.menu_label()),
                    Button::new()
                        .grid_column(1)
                        .automation_name(DimensionPreservation::PreserveHeight.menu_label())
                        .style(if keep == DimensionPreservation::PreserveHeight {
                            ButtonStyle::Accent
                        } else {
                            ButtonStyle::Subtle
                        })
                        .on_click(
                            cx.message(FlyoutMsg::SetPreservation(DimensionPreservation::PreserveHeight)),
                        )
                        .content(TextBlock::new().text("Height").font_size(11.0))
                        .tooltip(DimensionPreservation::PreserveHeight.menu_label()),
                )),
            );

        let aspect_header =
            Grid::new().columns([GridLength::Star(1.0), GridLength::Auto]).column_spacing(8.0).children((
                StackPanel::new()
                    .grid_column(0)
                    .orientation(Orientation::Horizontal)
                    .spacing(6.0)
                    .vertical_alignment(VerticalAlignment::Center)
                    .children((
                        SymbolIcon::new().symbol(Symbol::Crop),
                        TextBlock::new()
                            .text("Aspect ratio")
                            .font_size(13.0)
                            .font_weight(FontWeight::SEMI_BOLD)
                            .vertical_alignment(VerticalAlignment::Center),
                    )),
                keep_toggle,
            ));

        let ratios = AspectRatio::standard_presets();
        let aspect_cols = 5usize;
        let aspect_rows = ratios.len().div_ceil(aspect_cols);
        let mut aspect_cells: Vec<KeyedView> = Vec::with_capacity(ratios.len());
        for (i, r) in ratios.into_iter().enumerate() {
            let label = r.display_label();
            let id = r.id;
            aspect_cells.push(KeyedView::new(
                format!("ar-{id}"),
                Button::new()
                    .grid_row((i / aspect_cols) as i32)
                    .grid_column((i % aspect_cols) as i32)
                    .automation_name(format!("Aspect ratio {label}"))
                    .horizontal_alignment(HorizontalAlignment::Stretch)
                    .on_click(cx.message(FlyoutMsg::ResizeAspect(id)))
                    .content(TextBlock::new().text(label).font_size(11.5))
                    .tooltip(r.name),
            ));
        }
        let aspect_grid = Grid::new()
            .columns([GridLength::Star(1.0); 5])
            .rows(vec![GridLength::Auto; aspect_rows])
            .column_spacing(4.0)
            .row_spacing(4.0)
            .keyed_children(aspect_cells);

        let aspect_card = flyout_card(StackPanel::new().spacing(6.0).children((aspect_header, aspect_grid)));

        // Exact size (pixels) card
        let presets = WindowSizePreset::standard_presets();
        let preset_rows = presets.len().div_ceil(2);
        let mut preset_cells: Vec<KeyedView> = Vec::with_capacity(presets.len());
        for (i, p) in presets.into_iter().enumerate() {
            let size_desc = p.size_description();
            let name = p.name;
            let id = p.id;
            preset_cells.push(KeyedView::new(
                format!("preset-{id}"),
                Button::new()
                    .grid_row((i / 2) as i32)
                    .grid_column((i % 2) as i32)
                    .automation_name(format!("{size_desc} {name}"))
                    .horizontal_alignment(HorizontalAlignment::Stretch)
                    .horizontal_content_alignment(HorizontalAlignment::Center)
                    .on_click(cx.message(FlyoutMsg::ResizePreset(id)))
                    .content(
                        StackPanel::new().spacing(0.0).children((
                            TextBlock::new()
                                .text(size_desc)
                                .font_size(11.5)
                                .font_weight(FontWeight::SEMI_BOLD)
                                .horizontal_alignment(HorizontalAlignment::Center),
                            TextBlock::new()
                                .text(name)
                                .font_size(10.0)
                                .max_lines(1)
                                .text_trimming(TextTrimming::CharacterEllipsis)
                                .horizontal_alignment(HorizontalAlignment::Center),
                        )),
                    ),
            ));
        }
        let preset_grid = Grid::new()
            .columns([GridLength::Star(1.0), GridLength::Star(1.0)])
            .rows(vec![GridLength::Auto; preset_rows])
            .column_spacing(4.0)
            .row_spacing(4.0)
            .keyed_children(preset_cells);

        let custom_hint = custom_size_hint(&self.custom_w, &self.custom_h);
        let custom_valid = custom_hint.is_none();
        let mut apply_btn =
            Button::new().grid_column(4).automation_name("Apply custom size").is_enabled(custom_valid);
        if custom_valid {
            apply_btn = apply_btn.on_click(cx.message(FlyoutMsg::ApplyCustomSize));
        }
        let apply_view = apply_btn.content("Apply");
        let custom_row = Grid::new()
            .columns([
                GridLength::Pixel(78.0),
                GridLength::Auto,
                GridLength::Pixel(78.0),
                GridLength::Star(1.0),
                GridLength::Auto,
            ])
            .column_spacing(6.0)
            .keyed_children([
                KeyedView::new(
                    "custom-w",
                    TextBox::new()
                        .grid_column(0)
                        .automation_name("Custom width")
                        .placeholder_text("Width")
                        .text(self.custom_w.clone())
                        .on_text_changed(cx.callback(FlyoutMsg::CustomWidthChanged)),
                ),
                KeyedView::new(
                    "custom-x",
                    TextBlock::new().grid_column(1).text("×").vertical_alignment(VerticalAlignment::Center),
                ),
                KeyedView::new(
                    "custom-h",
                    TextBox::new()
                        .grid_column(2)
                        .automation_name("Custom height")
                        .placeholder_text("Height")
                        .text(self.custom_h.clone())
                        .on_text_changed(cx.callback(FlyoutMsg::CustomHeightChanged)),
                ),
                KeyedView::new("custom-spacer", Border::new().grid_column(3)),
                KeyedView::new(if custom_valid { "apply-on" } else { "apply-off" }, apply_view),
            ]);

        // Reserve a fixed-height row below the custom inputs so "At least 50 px" / "At most 32768 px"
        // never shifts the card or clips at the bottom of the flyout viewport (N4).
        let hint_slot: View = if let Some(hint) = custom_hint {
            Border::new().min_height(18.0).content(
                TextBlock::new()
                    .text(hint)
                    .font_size(11.5)
                    .foreground(Brush::Theme(ThemeBrush::SystemCritical))
                    .text_wrapping(TextWrapping::Wrap),
            )
        } else {
            Border::new().min_height(18.0).into()
        };
        let exact_items: Vec<KeyedView> = vec![
            KeyedView::new(
                "exact-hdr",
                StackPanel::new().orientation(Orientation::Horizontal).spacing(6.0).children((
                    SymbolIcon::new().symbol(Symbol::Orientation),
                    TextBlock::new()
                        .text("Exact size (pixels)")
                        .font_size(13.0)
                        .font_weight(FontWeight::SEMI_BOLD)
                        .vertical_alignment(VerticalAlignment::Center),
                )),
            ),
            KeyedView::new("presets", preset_grid),
            KeyedView::new("custom", custom_row),
            KeyedView::new("custom-hint-slot", hint_slot),
        ];
        let exact_card = flyout_card(StackPanel::new().spacing(6.0).keyed_children(exact_items));

        let items: Vec<KeyedView> = vec![
            KeyedView::new("target", target_card),
            KeyedView::new("aspect", aspect_card),
            KeyedView::new("exact", exact_card),
        ];

        StackPanel::new().spacing(8.0).keyed_children(items)
    }

    /// Fixed area above the Quit footer (outside the ScrollViewer): on the Screenshot tab this
    /// pins the "Resized to…" status line and the Copy Window Screenshot button so they are
    /// always visible without scrolling.
    fn view_pinned_bottom(&self, cx: &mut ViewContext<Self>) -> View {
        let mut items: Vec<KeyedView> = Vec::new();
        if self.tab == FlyoutTab::Screenshot && self.settings.value.screenshot.enabled {
            if let Some(msg) = &self.status_message {
                items.push(KeyedView::new(
                    "status",
                    TextBlock::new().text(msg.clone()).font_size(12.0).text_wrapping(TextWrapping::Wrap),
                ));
            }
            items.push(KeyedView::new(
                "capture",
                Button::new()
                    .automation_name(COPY_SCREENSHOT_LABEL)
                    .style(ButtonStyle::Accent)
                    .horizontal_alignment(HorizontalAlignment::Stretch)
                    .is_enabled(!self.is_capturing)
                    .on_click(cx.message(FlyoutMsg::CaptureWindow))
                    .content(
                        StackPanel::new()
                            .orientation(Orientation::Horizontal)
                            .spacing(8.0)
                            .horizontal_alignment(HorizontalAlignment::Center)
                            .children((
                                SymbolIcon::new().symbol(Symbol::Camera),
                                TextBlock::new()
                                    .text(if self.is_capturing {
                                        CAPTURING_LABEL
                                    } else {
                                        COPY_SCREENSHOT_LABEL
                                    })
                                    .font_weight(FontWeight::SEMI_BOLD),
                            )),
                    ),
            ));
        }
        items.push(KeyedView::new("footer", self.view_footer(cx)));
        StackPanel::new().spacing(6.0).keyed_children(items)
    }

    fn view_target_card(&self) -> View {
        let icon_view: View = if let Some(png_bytes) = &self.target_icon {
            Image::new()
                .source_data(EncodedImage::new(png_bytes.clone()))
                .width(32.0)
                .height(32.0)
                .stretch(Stretch::Uniform)
                .into()
        } else {
            Border::new()
                .width(32.0)
                .height(32.0)
                .vertical_alignment(VerticalAlignment::Center)
                .horizontal_alignment(HorizontalAlignment::Center)
                .content(SymbolIcon::new().symbol(Symbol::NewWindow))
        };

        let (title, subtitle, size_text) = match &self.target {
            Some(t) => (t.app_name.as_str(), t.display_title(), Some(t.size_label())),
            None => (NO_WINDOW_TITLE, NO_WINDOW_SUBTITLE, None),
        };

        let mut cols: Vec<KeyedView> = vec![
            KeyedView::new(
                "icon",
                Border::new().grid_column(0).vertical_alignment(VerticalAlignment::Center).content(icon_view),
            ),
            KeyedView::new(
                "labels",
                StackPanel::new()
                    .grid_column(1)
                    .spacing(1.0)
                    .vertical_alignment(VerticalAlignment::Center)
                    .children((
                        TextBlock::new()
                            .text(title)
                            .font_size(13.0)
                            .font_weight(FontWeight::SEMI_BOLD)
                            .max_lines(1)
                            .text_trimming(TextTrimming::CharacterEllipsis),
                        TextBlock::new()
                            .text(subtitle)
                            .font_size(11.5)
                            .max_lines(1)
                            .text_trimming(TextTrimming::CharacterEllipsis),
                    )),
            ),
        ];
        if let Some(sz) = size_text {
            cols.push(KeyedView::new(
                "size",
                TextBlock::new()
                    .grid_column(2)
                    .text(sz)
                    .font_size(11.5)
                    .vertical_alignment(VerticalAlignment::Center),
            ));
        }

        flyout_card(
            Grid::new()
                .columns([GridLength::Auto, GridLength::Star(1.0), GridLength::Auto])
                .column_spacing(10.0)
                .keyed_children(cols),
        )
    }

    fn view_snap_tab(&self, cx: &mut ViewContext<Self>) -> View {
        let mut items: Vec<KeyedView> = vec![KeyedView::new(
            "how-to",
            flyout_card(
                StackPanel::new().spacing(6.0).children((
                    StackPanel::new().orientation(Orientation::Horizontal).spacing(6.0).children((
                        SymbolIcon::new().symbol(Symbol::TouchPointer),
                        TextBlock::new()
                            .text("How to snap")
                            .font_size(13.0)
                            .font_weight(FontWeight::SEMI_BOLD)
                            .vertical_alignment(VerticalAlignment::Center),
                    )),
                    TextBlock::new()
                        .text(flyout::how_to_snap_text(self.settings.value.snap.modifier.label()))
                        .font_size(12.0)
                        .text_wrapping(TextWrapping::Wrap),
                )),
            ),
        )];

        let mut inactive_count = 0usize;
        for row in &self.display_rows {
            if row.inactive {
                inactive_count += 1;
                continue;
            }
            items
                .push(KeyedView::new(format!("snap-{}", row.source.row_key()), self.view_snap_card(row, cx)));
        }

        if let Some(msg) = &self.snap_message {
            items.push(KeyedView::new(
                "snap-msg",
                TextBlock::new().text(msg.clone()).font_size(12.0).text_wrapping(TextWrapping::Wrap),
            ));
        }
        if let Some(note) = flyout::inactive_screens_note(inactive_count) {
            items.push(KeyedView::new(
                "inactive-note",
                TextBlock::new()
                    .text(note)
                    .font_size(11.5)
                    .max_lines(1)
                    .text_trimming(TextTrimming::CharacterEllipsis),
            ));
        }
        items.push(KeyedView::new(
            "snap-settings",
            Button::new()
                .automation_name("Layouts & Options…")
                .style(ButtonStyle::Subtle)
                .horizontal_alignment(HorizontalAlignment::Left)
                .on_click(cx.message(FlyoutMsg::OpenSettings(Some(SettingsPage::Snap))))
                .content("Layouts & Options…"),
        ));

        StackPanel::new().spacing(10.0).keyed_children(items)
    }

    fn view_snap_card(&self, row: &DisplayRow, cx: &mut ViewContext<Self>) -> View {
        let mut card_items: Vec<KeyedView> = vec![KeyedView::new(
            "hdr",
            StackPanel::new().orientation(Orientation::Horizontal).spacing(8.0).children((
                SymbolIcon::new().symbol(Symbol::Video).vertical_alignment(VerticalAlignment::Center),
                StackPanel::new().spacing(1.0).children((
                    TextBlock::new()
                        .text(row.name.clone())
                        .font_size(13.0)
                        .font_weight(FontWeight::SEMI_BOLD)
                        .text_wrapping(TextWrapping::Wrap),
                    TextBlock::new().text(row.size_label.clone()).font_size(11.5),
                )),
            )),
        )];

        if let Some(png_bytes) = &row.thumbnail {
            let img = Image::new()
                .source_data(EncodedImage::new(png_bytes.clone()))
                .height(70.0)
                .stretch(Stretch::Uniform)
                .horizontal_alignment(HorizontalAlignment::Center);
            let thumb_view: View = if row.has_layout {
                img.into()
            } else {
                // Empty state overlay "No zones yet" matching Mac LayoutThumbnail (#57).
                Grid::new().children((
                    img,
                    TextBlock::new()
                        .text("No zones yet")
                        .font_size(11.5)
                        .foreground(Brush::Theme(ThemeBrush::PrimaryText))
                        .opacity(0.75)
                        .horizontal_alignment(HorizontalAlignment::Center)
                        .vertical_alignment(VerticalAlignment::Center),
                ))
            };
            card_items.push(KeyedView::new("thumb", thumb_view));
        }

        if row.has_layout || row.thumbnail.is_none() {
            card_items.push(KeyedView::new(
                "status",
                if row.needs_adjusting {
                    TextBlock::new()
                        .text(row.layout_summary.clone())
                        .font_size(11.5)
                        .foreground(Brush::Theme(ThemeBrush::SystemCritical))
                        .text_wrapping(TextWrapping::Wrap)
                } else {
                    TextBlock::new()
                        .text(row.layout_summary.clone())
                        .font_size(11.5)
                        .text_wrapping(TextWrapping::Wrap)
                },
            ));
        }

        let edit_label = if row.has_layout { "Edit Layout" } else { "Create Layout" };
        let mut actions: Vec<KeyedView> = vec![KeyedView::new(
            "edit",
            Button::new()
                .automation_name(format!("{edit_label} for {}", row.name))
                .on_click(cx.message(FlyoutMsg::EditLayout(row.device.clone())))
                .content(StackPanel::new().orientation(Orientation::Horizontal).spacing(6.0).children((
                    SymbolIcon::new().symbol(Symbol::Edit),
                    TextBlock::new().text(edit_label).font_size(12.0),
                ))),
        )];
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
                    FlyoutMsg::CopyLayout { from: from.clone(), to: dev, to_name: chosen_label }
                }),
            );
            actions.push(KeyedView::new(
                "copy-to",
                DropDownButton::new()
                    .automation_name(layout_rows::copy_to_automation_name(&row.name))
                    .content("Copy to")
                    .menu(copy_menu),
            ));
        }
        card_items.push(KeyedView::new(
            "actions",
            StackPanel::new().orientation(Orientation::Horizontal).spacing(8.0).keyed_children(actions),
        ));

        if let Some(shared) = &row.shared_with {
            card_items.push(KeyedView::new(
                "shared",
                TextBlock::new().text(shared.clone()).font_size(11.0).text_wrapping(TextWrapping::Wrap),
            ));
        }

        flyout_card(StackPanel::new().spacing(8.0).keyed_children(card_items))
    }

    fn view_displays_tab(&self, cx: &mut ViewContext<Self>) -> View {
        let badge = flyout::duo_badge(&self.duo.connection);
        let conn_text = flyout::duo_connection_text(&self.duo.connection, self.duo.remembered);

        let mut status_items: Vec<KeyedView> = vec![
            KeyedView::new(
                "head",
                Grid::new().columns([GridLength::Star(1.0), GridLength::Auto]).column_spacing(8.0).children(
                    (
                        StackPanel::new()
                            .grid_column(0)
                            .orientation(Orientation::Horizontal)
                            .spacing(6.0)
                            .vertical_alignment(VerticalAlignment::Center)
                            .children((
                                SymbolIcon::new().symbol(Symbol::Video),
                                TextBlock::new()
                                    .text("Zenbook Duo")
                                    .font_size(13.0)
                                    .font_weight(FontWeight::SEMI_BOLD)
                                    .vertical_alignment(VerticalAlignment::Center),
                            )),
                        Border::new()
                            .grid_column(1)
                            .vertical_alignment(VerticalAlignment::Center)
                            .content(duo_badge_view(badge)),
                    ),
                ),
            ),
            KeyedView::new(
                "text",
                TextBlock::new().text(conn_text).font_size(12.0).text_wrapping(TextWrapping::Wrap),
            ),
        ];
        if matches!(self.duo.connection, DuoConnection::NotEnrolled) {
            status_items.push(KeyedView::new(
                "setup",
                Button::new()
                    .automation_name("Set Up Duo Screens")
                    .style(ButtonStyle::Accent)
                    .horizontal_alignment(HorizontalAlignment::Left)
                    .on_click(cx.message(FlyoutMsg::OpenSettings(Some(SettingsPage::Displays))))
                    .content("Set Up Duo Screens…"),
            ));
        }

        let status_card = flyout_card(StackPanel::new().spacing(8.0).keyed_children(status_items));
        let tiles = duo_tiles_grid(&self.duo, true, |arr| cx.message(FlyoutMsg::ApplyDuo(arr)));

        StackPanel::new().spacing(10.0).children((status_card, tiles))
    }

    fn view_footer(&self, cx: &mut ViewContext<Self>) -> View {
        Grid::new().columns([GridLength::Star(1.0), GridLength::Auto]).children((
            Border::new().grid_column(0),
            Button::new()
                .grid_column(1)
                .style(ButtonStyle::Subtle)
                .automation_name("Quit")
                .on_click(cx.message(FlyoutMsg::QuitApp))
                .content("Quit"),
        ))
    }
}

fn flyout_card(content: impl Into<View>) -> View {
    Border::new()
        .background(ThemeBrush::CardBackground)
        .border_brush(ThemeBrush::CardStroke)
        .border_thickness(Thickness::uniform(1.0))
        .corner_radius(CornerRadius::uniform(8.0))
        .padding(Thickness::uniform(10.0))
        .content(content)
}
