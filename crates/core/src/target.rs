//! Pure selection predicate for foreground target window tracking (flyout, Window Menu,
//! and screenshot actions).
//!
//! `newborg-platform::winpos` reads the Win32 window properties and feeds [`TargetCandidate`]
//! into [`evaluate_target`] / [`is_trackable_target`], so all accept/reject rules live here
//! and are unit-tested without Win32.

/// Executable names belonging to Newborg Win Utils (tray and settings/flyout).
pub const OUR_EXE_NAMES: [&str; 2] = ["newborg-win-utils.exe", "newborg-settings.exe"];

/// Class-name prefix shared by our own Win32 controller, IPC, overlay, editor, and dialog windows.
pub const OUR_CLASS_PREFIX: &str = "NewborgWinUtils.";

/// Windows shell, taskbar, tray overflow, desktop, transient popup, and tooltip window classes
/// that must never replace the tracked foreground target window.
pub const IGNORED_SYSTEM_CLASSES: &[&str] = &[
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "TopLevelWindowForOverflowXamlIsland",
    "NotifyIconOverflowWindow",
    "Progman",
    "WorkerW",
    "Windows.UI.Core.CoreWindow",
    "XamlExplorerHostIslandWindow",
    "Xaml_WindowedPopupClass",
    "#32768",
    "tooltips_class32",
    "Tooltip",
    "SysShadow",
    "TaskListThumbnailWnd",
    "Shell_InputSwitchTopLevelWindow",
    "Shell_InputSwitchDismissOverlay",
    "ForegroundStaging",
    "ApplicationManager_DesktopShellWindow",
    "MultitaskingViewFrame",
    "Windows.UI.Input.InputSite.WindowClass",
];

/// Why a candidate window was rejected as a tracked foreground target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetRejectReason {
    Invalid,
    OwnWindow,
    ShellOrSystem,
    Hidden,
    Minimized,
    Cloaked,
    ChildWindow,
    ToolWindow,
    Overlay,
    EmptyBounds,
}

/// Pure snapshot of a top-level Win32 window's properties for foreground target selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TargetCandidate<'a> {
    /// Window handle is non-null and `IsWindow(hwnd)` is true.
    pub is_valid: bool,
    /// `hwnd == GetShellWindow()`.
    pub is_shell_window: bool,
    /// Belongs to our own process (`GetWindowThreadProcessId == GetCurrentProcessId`).
    pub is_own_process: bool,
    /// Executable file name (e.g. `"notepad.exe"`, `"newborg-settings.exe"`), if known.
    pub exe_name: Option<&'a str>,
    /// Win32 window class name (`GetClassNameW`).
    pub class_name: &'a str,
    /// `IsWindowVisible(hwnd)`.
    pub visible: bool,
    /// `IsIconic(hwnd)`.
    pub minimized: bool,
    /// `DWMWA_CLOAKED != 0`.
    pub cloaked: bool,
    /// `GWL_STYLE & WS_CHILD != 0`.
    pub is_child: bool,
    /// `GWL_EXSTYLE & WS_EX_TOOLWINDOW != 0`.
    pub is_tool_window: bool,
    /// `GWL_EXSTYLE & WS_EX_NOACTIVATE != 0`.
    pub is_no_activate: bool,
    /// `GWL_EXSTYLE & WS_EX_TRANSPARENT != 0`.
    pub is_transparent: bool,
    /// Visible frame (or window rect) has positive width and height.
    pub has_positive_bounds: bool,
}

/// True when `exe_name` belongs to Newborg Win Utils (tray or settings/flyout).
pub fn is_our_exe_name(exe_name: &str) -> bool {
    OUR_EXE_NAMES.iter().any(|our| exe_name.eq_ignore_ascii_case(our))
}

/// True when `class_name` is one of our own Win32 window classes (controller, IPC, overlays, dialogs).
pub fn is_our_window_class(class_name: &str) -> bool {
    class_name.get(..OUR_CLASS_PREFIX.len()).is_some_and(|p| p.eq_ignore_ascii_case(OUR_CLASS_PREFIX))
}

/// True when `class_name` is a Windows shell, taskbar, overflow, desktop, popup menu, or tooltip class.
pub fn is_ignored_system_class(class_name: &str) -> bool {
    IGNORED_SYSTEM_CLASSES.iter().any(|ignored| class_name.eq_ignore_ascii_case(ignored))
}

/// Evaluates whether a top-level window may be tracked as the last real foreground target.
pub fn evaluate_target(c: &TargetCandidate<'_>) -> Result<(), TargetRejectReason> {
    if !c.is_valid {
        return Err(TargetRejectReason::Invalid);
    }
    if c.is_own_process || c.exe_name.is_some_and(is_our_exe_name) || is_our_window_class(c.class_name) {
        return Err(TargetRejectReason::OwnWindow);
    }
    if c.is_shell_window || c.class_name.is_empty() || is_ignored_system_class(c.class_name) {
        return Err(TargetRejectReason::ShellOrSystem);
    }
    if !c.visible {
        return Err(TargetRejectReason::Hidden);
    }
    if c.minimized {
        return Err(TargetRejectReason::Minimized);
    }
    if c.cloaked {
        return Err(TargetRejectReason::Cloaked);
    }
    if c.is_child {
        return Err(TargetRejectReason::ChildWindow);
    }
    if c.is_tool_window {
        return Err(TargetRejectReason::ToolWindow);
    }
    if c.is_no_activate && c.is_transparent {
        return Err(TargetRejectReason::Overlay);
    }
    if !c.has_positive_bounds {
        return Err(TargetRejectReason::EmptyBounds);
    }
    Ok(())
}

/// Convenience boolean wrapper around [`evaluate_target`].
pub fn is_trackable_target(c: &TargetCandidate<'_>) -> bool {
    evaluate_target(c).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn normal_window<'a>(class_name: &'a str, exe_name: Option<&'a str>) -> TargetCandidate<'a> {
        TargetCandidate {
            is_valid: true,
            is_shell_window: false,
            is_own_process: false,
            exe_name,
            class_name,
            visible: true,
            minimized: false,
            cloaked: false,
            is_child: false,
            is_tool_window: false,
            is_no_activate: false,
            is_transparent: false,
            has_positive_bounds: true,
        }
    }

    #[test]
    fn accepts_normal_app_windows() {
        for (cls, exe) in [
            ("Notepad", Some("notepad.exe")),
            ("Chrome_WidgetWin_1", Some("msedge.exe")),
            ("CASCADIA_HOSTING_WINDOW_CLASS", Some("WindowsTerminal.exe")),
            ("CabinetWClass", Some("explorer.exe")),
            ("HwndWrapper[TestApp;;1234]", None),
        ] {
            let c = normal_window(cls, exe);
            assert_eq!(evaluate_target(&c), Ok(()), "{cls} / {exe:?}");
            assert!(is_trackable_target(&c));
        }
    }

    #[test]
    fn rejects_own_process_controller_flyout_and_settings() {
        let mut own_pid = normal_window("WinUIDesktopWin32WindowClass", Some("other.exe"));
        own_pid.is_own_process = true;
        assert_eq!(evaluate_target(&own_pid), Err(TargetRejectReason::OwnWindow));

        for exe in
            ["newborg-win-utils.exe", "NEWBORG-WIN-UTILS.EXE", "newborg-settings.exe", "Newborg-Settings.exe"]
        {
            let c = normal_window("WinUIDesktopWin32WindowClass", Some(exe));
            assert_eq!(evaluate_target(&c), Err(TargetRejectReason::OwnWindow), "{exe}");
        }

        for cls in [
            "NewborgWinUtils.Controller",
            "NewborgWinUtils.Tray",
            "NewborgWinUtils.SnapOverlay",
            "NewborgWinUtils.RegionCapture",
            "newborgwinutils.dialog.keep",
        ] {
            let c = normal_window(cls, None);
            assert_eq!(evaluate_target(&c), Err(TargetRejectReason::OwnWindow), "{cls}");
        }
    }

    #[test]
    fn rejects_shell_taskbar_overflow_desktop_tooltips_and_popup_menus() {
        for cls in [
            "Shell_TrayWnd",
            "Shell_SecondaryTrayWnd",
            "TopLevelWindowForOverflowXamlIsland",
            "NotifyIconOverflowWindow",
            "Progman",
            "WorkerW",
            "Windows.UI.Core.CoreWindow",
            "XamlExplorerHostIslandWindow",
            "Xaml_WindowedPopupClass",
            "#32768",
            "tooltips_class32",
            "Tooltips_class32",
            "Tooltip",
            "SysShadow",
            "TaskListThumbnailWnd",
            "Shell_InputSwitchTopLevelWindow",
            "ForegroundStaging",
            "ApplicationManager_DesktopShellWindow",
            "MultitaskingViewFrame",
            "",
        ] {
            let c = normal_window(cls, Some("explorer.exe"));
            assert_eq!(evaluate_target(&c), Err(TargetRejectReason::ShellOrSystem), "{cls:?}");
            assert!(!is_trackable_target(&c));
        }

        let mut shell_hwnd = normal_window("CustomDesktop", Some("explorer.exe"));
        shell_hwnd.is_shell_window = true;
        assert_eq!(evaluate_target(&shell_hwnd), Err(TargetRejectReason::ShellOrSystem));
    }

    #[test]
    fn rejects_invalid_hidden_minimized_cloaked_child_tool_overlay_and_empty_windows() {
        let mut c = normal_window("Notepad", Some("notepad.exe"));
        c.is_valid = false;
        assert_eq!(evaluate_target(&c), Err(TargetRejectReason::Invalid));

        let mut c = normal_window("Notepad", Some("notepad.exe"));
        c.visible = false;
        assert_eq!(evaluate_target(&c), Err(TargetRejectReason::Hidden));

        let mut c = normal_window("Notepad", Some("notepad.exe"));
        c.minimized = true;
        assert_eq!(evaluate_target(&c), Err(TargetRejectReason::Minimized));

        let mut c = normal_window("ApplicationFrameWindow", Some("ApplicationFrameHost.exe"));
        c.cloaked = true;
        assert_eq!(evaluate_target(&c), Err(TargetRejectReason::Cloaked));

        let mut c = normal_window("Edit", Some("notepad.exe"));
        c.is_child = true;
        assert_eq!(evaluate_target(&c), Err(TargetRejectReason::ChildWindow));

        let mut c = normal_window("PaletteWindow", Some("app.exe"));
        c.is_tool_window = true;
        assert_eq!(evaluate_target(&c), Err(TargetRejectReason::ToolWindow));

        let mut c = normal_window("HudOverlay", Some("hud.exe"));
        c.is_no_activate = true;
        c.is_transparent = true;
        assert_eq!(evaluate_target(&c), Err(TargetRejectReason::Overlay));

        let mut c = normal_window("Notepad", Some("notepad.exe"));
        c.has_positive_bounds = false;
        assert_eq!(evaluate_target(&c), Err(TargetRejectReason::EmptyBounds));
    }
}
