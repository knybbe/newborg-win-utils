//! Private window messages (WM_APP range) shared between the platform and the app.

use windows::Win32::UI::WindowsAndMessaging::WM_APP;

/// wParam = 1 start / 0 end, lParam = HWND of the window being moved/sized.
pub const WM_NB_MOVESIZE: u32 = WM_APP + 1;
/// A pointer sample is ready (read it with `input::take_pointer_sample`). Coalesced.
pub const WM_NB_POINTER: u32 = WM_APP + 2;
/// Reply to an input-thread ping; wParam = ping sequence.
pub const WM_NB_PONG: u32 = WM_APP + 3;
/// wParam = 1 if the low-level mouse hook is installed, 0 if installing failed.
pub const WM_NB_LL_STATUS: u32 = WM_APP + 4;
/// Tray icon callback (lParam low word = mouse message, high word = icon id; NOTIFYICON_VERSION_4).
pub const WM_NB_TRAY: u32 = WM_APP + 5;
/// Sent by a second instance: open Settings.
pub const WM_NB_OPEN_SETTINGS: u32 = WM_APP + 6;
/// The settings page posted an IPC message (queued by the app).
pub const WM_NB_IPC: u32 = WM_APP + 7;
/// Generic "run queued work" wake-up for the app's own deferred actions; wParam = job id.
pub const WM_NB_DEFERRED: u32 = WM_APP + 8;
/// [`WM_NB_DEFERRED`] job: startup work that must not delay the tray icon.
pub const DEFERRED_STARTUP: usize = 1;
/// Background work (startup task, …) finished; wParam = job id.
pub const WM_NB_JOB_DONE: u32 = WM_APP + 9;
/// Self-test progress; wParam = step code.
pub const WM_NB_SELFTEST: u32 = WM_APP + 10;
/// Another top-level window became foreground (EVENT_SYSTEM_FOREGROUND); lParam = HWND.
pub const WM_NB_FOREGROUND: u32 = WM_APP + 11;
/// Sent by the tray flyout process right as it closes (prevents tray-icon toggle bounce).
pub const WM_NB_FLYOUT_CLOSED: u32 = WM_APP + 12;
/// Posted by the actionable auto-restore toast when the user clicks "Undo".
pub const WM_NB_UNDO_DUO: u32 = WM_APP + 13;
