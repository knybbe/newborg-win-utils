# Architecture — Newborg Win Utils

Newborg Win Utils is a native Windows desktop utility written in Rust with crash resistance,
predictable low idle overhead, and strict isolation of `unsafe` FFI code as its primary design
constraints.

## 1. Crate Split

| Crate | Binary / Lib | Edition | `unsafe` policy | Responsibility |
|---|---|---|---|---|
| `crates/core` (`newborg-core`) | Library | 2021 | `#![forbid(unsafe_code)]`, `unwrap`/`expect`/`panic` denied | Pure, platform-independent logic: physical-pixel geometry, zone layouts (`layouts.json` v1 schema), combined-zone hover selection with hysteresis, layout editing & edge snapping, drag session state machine, DWM border compensation & placement retry policy, screenshot aspect/crop/resize math, Zenbook Duo arrangement planner, Caps2Ctrl `Scancode Map` parser/planner (`keymap`), snap grid exchange + display name catalog (`gridtransfer`), atomic `.bak` JSON store, rotating log writer, IPC protocol, CPU rounded-rect rasteriser. Tested with unit tests, golden JSON vectors (`spec/vectors/*.json`), and `proptest` fuzzing. |
| `crates/platform` (`newborg-platform`) | Library | 2021 | **All `unsafe` lives here**; `undocumented_unsafe_blocks`, `unwrap_used`, `expect_used` denied | Thin, safe wrappers over `windows 0.62`: WinEvent + `WH_MOUSE_LL` input thread, `SetWindowPos` + `DWMWA_EXTENDED_FRAME_BOUNDS`, monitor enumeration (`EnumDisplayMonitors` + `GetDpiForMonitor` + `QueryDisplayConfig` EDID), `SetDisplayConfig` transactions, `RegisterHotKey`, `Shell_NotifyIconW`, `TrackPopupMenuEx`, `UpdateLayeredWindow`, Windows.Graphics.Capture (`Direct3D11CaptureFramePool` + `IGraphicsCaptureItemInterop`) with GDI `BitBlt`/`PrintWindow` fallback, WIC PNG encoder, clipboard (`CF_DIBV5` + `"PNG"`; `CF_UNICODETEXT` in/out), `StartupTask`, `WM_COPYDATA` IPC, native Win32 dialogs, `SendInput` for `--selftest`, `Scancode Map` registry read/write + `ShellExecuteExW` "runas" launch + `ExitWindowsEx` sign-out (`keyboard`). |
| `crates/app` (`newborg-win-utils`) | `newborg-win-utils.exe` (`windows` subsystem) | 2021 | `#![forbid(unsafe_code)]` | Long-lived tray service: single-instance mutex, system tray icon & menu, 5-second watchdog, snap drag pipeline, per-monitor layered snap overlays, native full-screen layout editor, screenshot capture + region overlay + confirmation flyout, native Window menu, Duo presets + 15 s Keep/Revert dialog, hotkeys, rotating log & panic hook, `--selftest` / `--selftest-zones` / `--selftest-shot` / `--selftest-gridtransfer`, and the short-lived elevated `--caps2ctrl on\|off [--previous 0xXXXXXXXX]` helper (handled before the single-instance check; no window, tray or COM). |
| `crates/settings` (`newborg-settings`) | `newborg-settings.exe` (`windows` subsystem) | 2024 | `#![forbid(unsafe_code)]` | On-demand WinUI 3 settings window built with `windows-reactor = "0.100"`. Reads/writes the shared `newborg-core` JSON stores and notifies the tray via `WM_COPYDATA`. Exits completely when closed so the tray process never carries WinUI memory or crash risk. |

## 2. Threads & Message Flow

```text
  +-------------------------------------------------------------------+
  |                  newborg-win-utils.exe (tray process)             |
  |                                                                   |
  |  [Dedicated Input Thread]          [Main UI / Controller Thread]  |
  |   - Out-of-context WinEvent hook    - Hidden broadcast window     |
  |     (MOVESIZESTART / MOVESIZEEND)     ("NewborgWinUtils.Controller")
  |   - Listen-only WH_MOUSE_LL hook      receives WM_DISPLAYCHANGE,  |
  |     ONLY during active drags          WM_POWERBROADCAST,          |
  |   - Minimal callbacks: write          WM_WTSSESSION_CHANGE,       |
  |     atomics + PostMessageW  ------>   WM_SETTINGCHANGE, WM_HOTKEY,|
  |     (WM_NB_MOVESIZE,                  TaskbarCreated, WM_TIMER    |
  |      WM_NB_POINTER, WM_NB_PONG)     - Message-only IPC window     |
  |                                       ("NewborgWinUtils.Tray")    |
  |                                       receives WM_COPYDATA        |
  |                                     - Per-monitor layered overlays|
  |                                     - Native layout editor /      |
  |                                       region capture / popups     |
  +-------------------------------------------------------------------+
                                               ▲
                                               | WM_COPYDATA (JSON TrayCommand)
                                               | + shared LocalState JSON files
                                               |
  +-------------------------------------------------------------------+
  |               newborg-settings.exe (on-demand process)            |
  |   - Launched from tray "Settings..." (single-instance)            |
  |   - WinUI 3 via windows-reactor 0.100 (WindowsAppRuntime 2.4+)    |
  |   - Exits cleanly on window close                                 |
  +-------------------------------------------------------------------+
```

### Why a Dedicated Input Thread?

Windows delivers out-of-context WinEvent callbacks and `WH_MOUSE_LL` callbacks on the message loop
of the thread that installed them. Isolating those hooks on a dedicated thread that does nothing
except `GetMessageW` / `DispatchMessageW` guarantees that modal popup menus, screenshot capture,
or overlay painting on the UI thread can never stall mouse input or trigger the Windows LL-hook
timeout (`LowLevelHooksTimeout`).

## 3. Crash-Resistance Design

1. **Zero panics across FFI boundaries:** Every `extern "system"` callback (`wndproc`,
   `win_event_proc`, `ll_mouse_proc`, `EnumDisplayMonitors`, `EnumWindows`) wraps its body in
   `newborg_platform::guard::ffi_guard` (`std::panic::catch_unwind`) and returns a safe default.
   Both `[profile.dev]` and `[profile.release]` set `panic = "unwind"` so `catch_unwind` remains
   active in release builds, paired with a global panic hook that writes diagnostics to the local
   rotating log file (`3 × 1 MB`).
2. **Listen-only input design:** `ll_mouse_proc` calls `CallNextHookEx` immediately and never
   swallows or delays input. `WH_MOUSE_LL` is installed only between `EVENT_SYSTEM_MOVESIZESTART`
   and `EVENT_SYSTEM_MOVESIZEEND` (or reset), with an automatic 60 Hz `GetCursorPos` fallback
   during the active drag if the hook cannot be installed.
3. **Pure, fuzzed drag state machine:** `newborg_core::drag::DragMachine` enforces invariants
   verified across thousands of random proptest sequences: a session can never get stuck
   (400 ms button-up grace, 30 s max session timeout, 3 s placement timeout, unconditional `Reset`).
4. **Watchdog & system-event self-healing:** A 5-second timer pings the input thread and restarts
   it if a pong is missed (> 2 s), checks LL hook liveness during active drags, and ticks the drag
   machine. Power resume (`WM_POWERBROADCAST`), session unlock (`WM_WTSSESSION_CHANGE`), display
   changes (`WM_DISPLAYCHANGE`, debounced by `TopologySettler`), DPI changes, and Explorer restarts
   (`TaskbarCreated`) all trigger recovery and log every recovery action.
5. **Atomic `.bak` persistence:** `JsonFileStore` validates before saving, backs up the previous
   valid live file to `.bak`, writes a temp file with `sync_all`, and atomically renames it over
   the live file. Corrupt live files are never silently overwritten; `Persisted` runs on the last
   known good backup until the user repairs.
6. **Process isolation for Settings:** Running WinUI 3 in `newborg-settings.exe` ensures a missing
   Windows App Runtime framework or any UI framework fault cannot take down snapping, hotkeys, or
   the tray service.

## 4. Settings UI Architecture Evaluation

| Criterion | `windows-reactor` 0.100 (separate process, **chosen**) | Custom Win32 + Direct2D | Lazy WebView2 (`wry`) |
|---|---|---|---|
| **Idle tray working set** | **Unaffected** — tray never loads WinUI. Measured: **15.1 MB working set, 2.0 MB private, 0 ms CPU over 30 s idle, 2 threads** (also after the settings process closed) | Would add the settings UI code to the tray process (not built) | Unaffected while closed; +80–150 MB across browser processes while open (estimate, not built) |
| **Settings process memory (open)** | Measured: **132–141 MB working set, 86–87 MB private, 0 ms CPU over 30 s idle, 16 threads** — the whole process exits on close (verified) | ~10–20 MB (estimate, not built) | ~80–150 MB (estimate, not built) |
| **Startup** | Tray IPC window ready: **348 ms cold (first run after build), 45–46 ms warm**. Settings window visible: **380 ms cold, 110 ms warm** | Instant (estimate) | ~300–700 ms cold WebView2 spin-up (estimate) |
| **Windows 11 visual polish** | Native WinUI 3 controls, Mica backdrop (`WindowBackdrop::Mica`; wallpaper-tinted while the window is active, neutral fallback when inactive — verified 2026-11-22), system light/dark theme brushes & Fluent cards | High maintenance; custom-drawn controls drift from OS styling | HTML/CSS approximation; non-native scrollbars, focus rings, and fonts |
| **Accessibility (UIA / Narrator / High Contrast)** | Built-in WinUI 3 UI Automation, keyboard navigation, and theme brushes | Must hand-implement UIA providers and high-contrast themes | Good ARIA support via Chromium, but inconsistent with native Win32 dialogs |
| **Dependency weight & licensing** | Pure Rust (`windows-reactor` + `windows-*` 0.100, MIT/Apache-2.0) + MSIX `Microsoft.WindowsAppRuntime.2` framework dependency (Store-installed automatically) | Zero extra runtime dependencies | Requires Edge WebView2 Runtime + `wry` / `tao` / COM loader crates |
| **Failure isolation** | Missing runtime shows a plain MessageBox and exits 0; tray keeps running | In-process unless split | In-process host + external WebView2 child processes |

Measurement setup (2026-11-22, Helsinki): build-pc, Windows 11 x64, one 2560×1600 display at 150 %, unpackaged release build
`e5d70ed`, PowerShell `Get-Process` working set / private bytes, CPU = TotalProcessorTime delta over 30 s idle,
startup = `Start-Process` until the tray's message-only IPC window exists / the settings main window has a title.
Decision: keep windows-reactor in a separate process. The tray stays well under the 30 MB idle target; the 130–140 MB
settings cost is paid only while the window is open and is fully returned on close.

### Caps2Ctrl (Settings → General → Keyboard)

Caps2Ctrl edits `HKLM\SYSTEM\CurrentControlSet\Control\Keyboard Layout\Scancode Map`, which only an
administrator can write. The design keeps elevation as small as possible:

```text
newborg-settings.exe (UI thread)                 thread-pool worker            newborg-win-utils.exe --caps2ctrl (elevated)
 read value -> core::keymap plan (refuse if malformed)
 write backups\scancode-map-YYYYMMDD-HHMMSS.json
 spawn_background ───────────────────────────────> ShellExecuteExW "runas" ───> re-read value, plan with core::keymap,
                                                    (UAC; window keeps            write/delete, re-read + verify, exit code
                                                     painting)  wait for exit <─┘
 Msg::Caps2CtrlDone <────────────────────────────── exit code / Cancelled
 re-read registry -> toggle, InfoBar ("Sign out now" -> ExitWindowsEx EWX_LOGOFF)
```

- **Source of truth is the registry.** Settings reads the value when it opens and whenever the General page
  is shown; nothing is read by the tray and nothing polls.
- **Non-destructive plan (`newborg_core::keymap`).** Strict parser (header, count, terminator, no zero entries);
  enable removes every Caps Lock entry and appends `0x003A001D`, disable removes ours and restores the replaced
  Caps Lock mapping (remembered in `settings.json` → `keyboard.caps2ctrlPreviousCaps`, passed back with
  `--previous`). All other entries keep their bytes and order; an empty map deletes the value; a malformed value
  is never rewritten.
- **The helper trusts nothing from the caller** except on/off and the remembered entry: it re-reads, plans,
  writes, verifies and exits `0` ok/no-op, `1` other, `2` malformed (refused), `3` access denied, `4` verify failed.
  `ERROR_CANCELLED` from UAC (declined or timed out) is reported as "Nothing changed" and never retried.
- **Not blocking the window.** windows-reactor's `ComponentContext::spawn_background_with_rejection` runs the
  launch-and-wait on the Windows thread pool and delivers the result as a component message.
- **Test hook.** `NEWBORG_CAPS2CTRL_TEST_KEY=HKCU\<subkey>` redirects both Settings and the helper to that HKCU key
  and launches the helper with "open" instead of "runas" (no UAC). Other values are ignored and logged.
- **Packaged (MSIX) caveat, not yet verified on a device:** the manifest deliberately has no `allowElevation`
  capability. The elevated helper is started by the system's elevation service from the package directory; whether
  it then runs with or without package identity, `HKLM\SYSTEM` is outside MSIX registry virtualisation, but its
  log lines may land in the real `%LOCALAPPDATA%` rather than the package's LocalCache. Verify on the installed
  0.1.3.0 package before release.

### Snap grid exchange (Settings → Snap, 0.1.4)

The binding cross-platform contract (shared with Newborg Mac Utils) is
[`docs/snap-grid-format.md`](snap-grid-format.md); golden files are in `docs/fixtures/`.

- **Pure logic in `newborg_core::gridtransfer`:** `GridTransfer` (the `newborg-snap-grid` schema 1 JSON,
  pretty-printed with sorted keys), `decode` with friendly `GridTransferError`s, `plan_import` (pixel-size
  compatibility; exact copy when the zones fit the target usable area, else proportional *edge* scaling with
  64-bit round-half-up so shared edges stay shared), `UndoGrid` (all-or-nothing apply + one-shot undo on a
  `LayoutLibrary`), `DisplayCatalog` (`display-catalog.json`, ≤ 200 names, corrupt = empty, atomic store) and
  `inactive_displays`.
- **Compatibility is pixel size only.** `DisplayLayoutKey::is_copy_compatible` compares the oriented pixel size;
  scale, logical size and rotation label may differ (`spec/vectors/display_key.json` updated accordingly).
  `LayoutLibrary::copy` (used by the tray's `CopyLayout` IPC command) uses the same fitting logic.
- **Settings only.** Copy / Paste / Apply / Undo run on the Settings UI thread: clipboard text via
  `platform::clipboard::{set_text, get_text}` (`CF_UNICODETEXT`, ≤ 1 MiB accepted), `layouts.json` through the
  existing `Persisted` store, then `TrayCommand::Reload`. The paste confirmation and the Undo notice are inline
  InfoBars in the target row (never modal). Undo lives in memory only and is replaced by the next apply.
- **Catalog writes.** Settings records connected monitor names whenever it refreshes hardware; the tray does so
  only after a settled `WM_DISPLAYCHANGE` (the existing topology-settle timer). Both write only when a name is new
  or changed. Nothing on the drag/snap path, no timers, no threads.

### State directory override (tests)

`NEWBORG_STATE_DIR=<dir>` (non-empty) replaces `%LOCALAPPDATA%\NewborgWinUtils` in
`platform::paths::local_state_dir()`, the single function through which the tray, Settings, logs, backups and
the Caps2Ctrl helper find their files. Use it to run end-to-end tests without touching real data:
`newborg-win-utils.exe --selftest-gridtransfer` refuses to run unless it is set to a directory without Newborg
data, then exercises catalog, inactive listing, copy, a real-clipboard JSON round trip (restoring the previous
clipboard text), a scaled paste and undo, printing PASS/FAIL per step (also written to
`gridtransfer-selftest.txt` there; exit code 0/1). Note: a process started elevated through UAC ("runas") gets a
fresh environment, so the elevated Caps2Ctrl helper does not see the variable (it only writes log lines).

### Popup menus and dark mode

The tray menu, window menu and editor template menu are classic Win32 popup menus. At startup and on
every `WM_SETTINGCHANGE` the tray calls `platform::theme::apply_menu_theme`, which sets uxtheme's
preferred app mode (ordinal 135 `SetPreferredAppMode`, ForceDark/ForceLight from `AppsUseLightTheme`)
and flushes menu themes (ordinal 136). These entry points are undocumented but used by Explorer-style
desktop apps; they are looked up with `GetProcAddress` and every step is optional, so on failure the
menus simply stay light. Verified light + dark on build-pc 2026-11-22.

### Testing other display scales without changing Windows settings

`NEWBORG_RENDER_SCALE=100|125|…` (test-only environment variable, 100–300) makes the tray's native
UI (snap overlay, zone editor, region capture) render as if the monitor used that scale; display
identity keys keep the real scale. Verified 100 % and 125 % on build-pc's 150 % panel: editor toolbar,
zone labels, size pill and capture hint scale correctly with no clipping.
The settings window (WinUI 3) has no supported per-window DPI override: XAML lays out in effective
pixels and only the rasterization scale changes with the monitor, so layout at 100/125 % equals the
150 % layout at the same effective-pixel window size (covered by the normal and narrow reviews).
A real 100 %/125 % run needs another monitor or a scale change.
