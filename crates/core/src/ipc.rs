//! The tiny JSON IPC between the WebView2 settings page and the app.
//!
//! Page → app: `window.ipc.postMessage(JSON.stringify(request))` with one [`IpcRequest`].
//! App → page: `window.newborg.receive(<IpcEvent JSON>)` via `evaluate_script`.
//! Parsing never panics; oversized or unknown messages are rejected with an error string.

use crate::duo::Arrangement;
use crate::flyout::FlyoutTab;
use crate::hotkeys::{HotkeyAction, HotkeyStatus};
use crate::screenshot::DimensionPreservation;
use crate::settings::AppSettings;
use serde::{Deserialize, Serialize};

pub const MAX_MESSAGE_BYTES: usize = 64 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum IpcRequest {
    /// Page loaded: send the full state.
    Ready,
    /// Replace all settings (the page edits a copy and sends it back).
    SaveSettings {
        settings: AppSettings,
    },
    EditLayout {
        device: String,
    },
    ResetLayout {
        device: String,
    },
    CopyLayout {
        from: String,
        to: String,
    },
    ApplyDuoPreset {
        arrangement: Arrangement,
    },
    /// Swap which Duo screen is upper/lower (re-enrol).
    SwapDuoScreens,
    SetStartAtLogin {
        enabled: bool,
    },
    OpenLogsFolder,
    OpenScreenshotsFolder,
    RepairSettings,
}

impl IpcRequest {
    pub fn parse(body: &str) -> Result<IpcRequest, String> {
        if body.len() > MAX_MESSAGE_BYTES {
            return Err("message too large".into());
        }
        serde_json::from_str(body).map_err(|e| e.to_string())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DisplayView {
    pub device: String,
    pub name: String,
    pub size_label: String,
    pub scale_percent: u32,
    pub is_primary: bool,
    /// Monitor bounds in virtual-screen pixels (for the arrangement preview).
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub zone_count: usize,
    pub layout_name: Option<String>,
    /// Devices this display's layout may be copied to.
    pub copy_targets: Vec<String>,
    /// Displays with the same identity (they already share the layout).
    pub shares_with: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HotkeyView {
    pub action: HotkeyAction,
    pub title: String,
    pub label: String,
    pub status: HotkeyStatus,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DuoView {
    pub available: bool,
    /// Why presets are disabled, in plain words.
    pub reason: Option<String>,
    pub upper: Option<String>,
    pub lower: Option<String>,
    pub remembered: Option<Arrangement>,
    pub pending_confirmation: bool,
    pub tent_supported: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartupView {
    /// False when running unpackaged (StartupTask needs the MSIX identity).
    pub supported: bool,
    pub enabled: bool,
    /// Disabled by the user in Task Manager / Settings or by policy: cannot be enabled here.
    pub locked: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StateView {
    pub version: String,
    pub settings: AppSettings,
    pub settings_error: Option<String>,
    pub layouts_error: Option<String>,
    pub displays: Vec<DisplayView>,
    pub hotkeys: Vec<HotkeyView>,
    pub duo: DuoView,
    pub startup: StartupView,
    pub logs_path: String,
    pub screenshots_path: String,
    pub packaged: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum IpcEvent {
    State { state: Box<StateView> },
    Notice { text: String, is_error: bool },
}

impl IpcEvent {
    /// The JavaScript to evaluate in the page. JSON is valid JS; U+2028/2029 are escaped.
    pub fn to_script(&self) -> String {
        let json = serde_json::to_string(self).unwrap_or_else(|_| "null".into());
        let json = json.replace('\u{2028}', "\\u2028").replace('\u{2029}', "\\u2029");
        format!("window.newborg && window.newborg.receive({json});")
    }
}

/// Tag passed in `COPYDATASTRUCT.dwData` for commands sent to the tray process.
pub const COPYDATA_TRAY_COMMAND: usize = 0x4E42_5755; // "NBWU"

/// Commands sent via `WM_COPYDATA` (JSON) from `newborg-settings.exe` or a second instance
/// to the tray process's message-only window (`NewborgWinUtils.Tray`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum TrayCommand {
    /// Reload settings.json, layouts.json, and display-profiles.json from disk.
    Reload,
    /// Open or focus the Settings window (sent by a second launch of the tray exe).
    OpenSettings,
    /// Open the Settings window directly on a specific page tag (`"snap"`, `"displays"`, …).
    OpenSettingsPage { page: String },
    /// Quit the tray application cleanly (sent by the flyout footer Quit button).
    Quit,
    /// Launch the native full-screen layout editor on the given display device or key.
    EditLayout { device: String },
    /// Reset the layout on the given display device to its starter default.
    ResetLayout { device: String },
    /// Copy a display's active layout to another compatible display device.
    CopyLayout { from: String, to: String },
    /// Apply a Zenbook Duo display arrangement preset (shows the 15 s Keep/Revert dialog).
    ApplyDuoPreset { arrangement: Arrangement },
    /// Show numbered layered Identify overlays on every connected screen for 8 seconds.
    IdentifyScreens,
    /// Undo the last automatic Duo restore (restores the pre-restore display configuration).
    UndoDuoRestore,
    /// Swap upper/lower Duo enrollment and persist.
    SwapDuoScreens,
    /// Trigger interactive region screenshot capture.
    CaptureRegion,
    /// Trigger foreground window screenshot capture.
    CaptureWindow,
    /// Show the native window menu for the foreground window.
    ShowWindowMenu,
    /// Resize the target window to an aspect ratio (`AspectRatio::id`), keeping width or height.
    /// The target is the foreground window (the phase-B flyout passes the remembered one).
    ResizeTargetAspect { id: String, keep: DimensionPreservation },
    /// Resize the target window to an exact-size preset (`WindowSizePreset::id`).
    ResizeTargetPreset { id: String },
    /// Resize the target window to a custom size in px (each side at least 50).
    ResizeTargetCustom { width: i32, height: i32 },
    /// Open the logs folder in Explorer.
    OpenLogsFolder,
    /// Open the screenshots folder in Explorer.
    OpenScreenshotsFolder,
    /// Repair corrupt settings/layouts files.
    RepairStores,
    /// The flyout switched tabs: remember it as `flyoutTab` in settings.json. Only that field is
    /// written (no full reload of the tray).
    SetFlyoutTab { tab: FlyoutTab },
    /// Developer flag (`--simulate-hang`): block the tray UI thread for `millis` ms to test
    /// the hang watchdog end-to-end.
    SimulateHang { millis: u32 },
}

impl TrayCommand {
    pub fn parse(body: &str) -> Result<TrayCommand, String> {
        if body.len() > MAX_MESSAGE_BYTES {
            return Err("message too large".into());
        }
        serde_json::from_str(body).map_err(|e| e.to_string())
    }

    pub fn to_json(&self) -> Result<String, String> {
        serde_json::to_string(self).map_err(|e| e.to_string())
    }

    /// Developer-only commands (`SimulateHang` freezes the tray UI thread on request). A release
    /// tray rejects them, so no other local process can use them to hang the tray.
    pub fn is_dev_only(&self) -> bool {
        matches!(self, TrayCommand::SimulateHang { .. })
    }

    /// Whether a tray built as a dev build (`dev_build`) or a release build may run this command.
    pub fn allowed_in(&self, dev_build: bool) -> bool {
        dev_build || !self.is_dev_only()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_requests() {
        assert_eq!(IpcRequest::parse(r#"{"type":"ready"}"#), Ok(IpcRequest::Ready));
        assert_eq!(
            IpcRequest::parse(r#"{"type":"copyLayout","from":"\\\\.\\DISPLAY1","to":"\\\\.\\DISPLAY2"}"#),
            Ok(IpcRequest::CopyLayout { from: r"\\.\DISPLAY1".into(), to: r"\\.\DISPLAY2".into() })
        );
        assert_eq!(
            IpcRequest::parse(r#"{"type":"applyDuoPreset","arrangement":"topStrip"}"#),
            Ok(IpcRequest::ApplyDuoPreset { arrangement: Arrangement::TopStrip })
        );
        assert!(IpcRequest::parse(r#"{"type":"formatDisk"}"#).is_err());
        assert!(IpcRequest::parse("not json").is_err());
        assert!(IpcRequest::parse(&"x".repeat(MAX_MESSAGE_BYTES + 1)).is_err());
        let s =
            serde_json::to_string(&IpcRequest::SaveSettings { settings: AppSettings::default() }).unwrap();
        assert!(matches!(IpcRequest::parse(&s), Ok(IpcRequest::SaveSettings { .. })));
    }

    #[test]
    fn script_escapes_line_separators() {
        let e = IpcEvent::Notice { text: "a\u{2028}b</script>".into(), is_error: false };
        let js = e.to_script();
        assert!(js.contains("\\u2028"));
        assert!(js.starts_with("window.newborg"));
        assert!(js.contains("\"isError\":false"));
    }

    #[test]
    fn dev_only_commands_are_rejected_by_release_builds() {
        let hang = TrayCommand::SimulateHang { millis: 3_000 };
        assert!(hang.is_dev_only());
        assert!(hang.allowed_in(true));
        assert!(!hang.allowed_in(false));
        // Parsed from the wire, it is still recognised as dev-only.
        let wire = TrayCommand::parse(r#"{"type":"simulateHang","millis":30000}"#).unwrap();
        assert!(!wire.allowed_in(false));
        for c in [
            TrayCommand::Reload,
            TrayCommand::Quit,
            TrayCommand::OpenSettingsPage { page: "snap".into() },
            TrayCommand::SetFlyoutTab { tab: FlyoutTab::Displays },
        ] {
            assert!(!c.is_dev_only());
            assert!(c.allowed_in(false) && c.allowed_in(true));
        }
    }

    #[test]
    fn tray_command_round_trip() {
        let cmds = [
            TrayCommand::Reload,
            TrayCommand::OpenSettings,
            TrayCommand::OpenSettingsPage { page: "snap".into() },
            TrayCommand::Quit,
            TrayCommand::EditLayout { device: r"\\.\DISPLAY1".into() },
            TrayCommand::ApplyDuoPreset { arrangement: Arrangement::TopStrip },
            TrayCommand::IdentifyScreens,
            TrayCommand::UndoDuoRestore,
            TrayCommand::CaptureRegion,
            TrayCommand::ResizeTargetAspect {
                id: "16:9".into(),
                keep: DimensionPreservation::PreserveHeight,
            },
            TrayCommand::ResizeTargetPreset { id: "1080p".into() },
            TrayCommand::ResizeTargetCustom { width: 1280, height: 720 },
            TrayCommand::SimulateHang { millis: 3_000 },
            TrayCommand::SetFlyoutTab { tab: FlyoutTab::Displays },
        ];
        for c in cmds {
            let s = c.to_json().unwrap();
            assert_eq!(TrayCommand::parse(&s), Ok(c));
        }
        assert!(TrayCommand::parse(&"x".repeat(MAX_MESSAGE_BYTES + 1)).is_err());
        assert_eq!(
            TrayCommand::SetFlyoutTab { tab: FlyoutTab::Snap }.to_json().unwrap(),
            r#"{"type":"setFlyoutTab","tab":"snap"}"#
        );
        assert!(TrayCommand::parse(r#"{"type":"setFlyoutTab","tab":"nope"}"#).is_err());
        assert_eq!(
            TrayCommand::parse(r#"{"type":"resizeTargetAspect","id":"4:3","keep":"preserveWidth"}"#),
            Ok(TrayCommand::ResizeTargetAspect {
                id: "4:3".into(),
                keep: DimensionPreservation::PreserveWidth
            })
        );
    }
}
