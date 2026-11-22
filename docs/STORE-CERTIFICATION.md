# Microsoft Store Certification Guide — Newborg Win Utils

## 1. WACK (Windows App Certification Kit) Results

- **Status:** **PENDING — not run yet.** 2026-11-22: the signed bundle `NewborgWinUtils_0.1.0.0_x64_arm64.msixbundle`
  (test cert `CN=Newborg Dev`, thumbprint `234255E1444B5608118C4A0BFB1F98C50388C5F3`) is built on build-pc, but trusting the
  test cert machine-wide, installing it and running `appcert.exe` all need administrator rights. The Windows UAC prompt
  for the cert import was cancelled (nobody confirmed it on build-pc's console), so install + WACK are waiting for one
  elevated run of `C:\src\wu-test\elevated-install-wack.ps1` on build-pc.
- **What WACK covers per architecture:** WACK runs on x64 hardware. It validates the bundle and the x64 package
  fully (install, launch, binary and manifest checks) and the ARM64 package only statically (manifest/package checks);
  ARM64 binaries are not executed by WACK on an x64 machine.
- **How to run:**
  1. Create a local dev signing certificate (or use your code-signing certificate):
     `.\scripts\new-test-cert.ps1`
  2. Build and sign the `.msixbundle`:
     `.\scripts\build-msix.ps1 -CertThumbprint <THUMBPRINT>`
  3. From an elevated PowerShell prompt with Windows App Certification Kit installed, run:
     `.\scripts\run-wack.ps1`
  4. Copy the pass/fail table from `artifacts\wack-summary.md` into this section before Store submission.

## 2. Swapping Partner Center Identity

All Store identity values are parameterized in one place:
[`packaging/Package.appxmanifest`](../packaging/Package.appxmanifest) uses the placeholders
`{IDENTITY_NAME}`, `{PUBLISHER}`, `{PUBLISHER_DISPLAY_NAME}`, `{VERSION}`, and `{ARCH}`.

When building the submission bundle, pass your Microsoft Partner Center values to
`scripts/build-msix.ps1`:

```powershell
.\scripts\build-msix.ps1 `
  -Version "0.1.0.0" `
  -IdentityName "<PartnerCenter.PackageIdentityName>" `
  -Publisher "<CN=XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX>" `
  -PublisherDisplayName "<Your Partner Center Publisher Display Name>"
```

(Note: Partner Center re-signs Store submissions automatically, so `-CertThumbprint` is only needed
for local sideloading and WACK testing.)

## 3. Architecture & Test Plan (x64 + ARM64)

| Target | Build Verification | Runtime Verification |
|---|---|---|
| `x86_64-pc-windows-msvc` (x64) | Full release build (`cargo build --release --target x86_64-pc-windows-msvc`) + MSIX pack & bundle | 2026-11-22 on build-pc (Windows 11 x64, 2560×1600 @150 %, light + dark, unpackaged release build): `--selftest` real Shift-drag snap PASS (exact 1280×1528 zone), `--selftest-shot` PASS (622×471 exact visible frame), hotkeys for region capture / window menu / layout editor / window capture PASS, settings window all 6 pages light + dark + narrow reviewed; tray and window menus follow light/dark; Mica backdrop active; native overlays/editor at simulated 100 %/125 % (`NEWBORG_RENDER_SCALE`). Not yet: MSIX-installed run, StartupTask, settings window on a real 100 %/125 % display, second display, Duo presets on real Duo hardware. |
| `aarch64-pc-windows-msvc` (ARM64) | Release binaries cross-built on Linux with `cargo xwin build --release --target aarch64-pc-windows-msvc` (clang/lld + xwin MSVC CRT/SDK), resources embedded, PE machine ARM64 (0xAA64); packed into `NewborgWinUtils_0.1.0.0_arm64.msix` and the x64+ARM64 `.msixbundle` with `scripts\build-msix.ps1 -Arm64BinDir` (2026-11-22) | **Built and packaged only, never run.** No ARM64 Windows device was available. WACK results for ARM64 are static only (run from an x64 machine). Recommended runtime check: a Windows 11 ARM64 VM on Kim's Apple M1 Max MacBook Pro (UTM and VMware Fusion are installed) — enough for hooks, snapping, editor, screenshots and the settings window; not for Duo hardware presets or representative performance numbers. |

## 4. Draft "Notes for Certification" (Partner Center Submission Text)

> **What Newborg Win Utils does**  
> Newborg Win Utils is a lightweight desktop productivity utility for Windows 10/11 that runs in
> the system tray and provides four local features:
> 1. **Snap:** Hold Shift (configurable to Ctrl or Alt) while dragging any normal window to preview
>    custom physical-pixel snap zones on the active monitor and snap the window on release. Hovering
>    near a shared border combines adjacent zones. Includes a full-screen layout editor per display.
> 2. **Screenshot:** Capture the active window (tight visible frame without shadow) or an interactive
>    screen region (with optional aspect-ratio lock) directly to the clipboard and optionally to
>    `Pictures\Newborg Screenshots`.
> 3. **Window menu:** Compact native popup menu anchored near the active window's title bar for
>    Always on top, Move to display, Snap to zone, Resize presets, Center, and Window capture.
> 4. **Displays:** Multi-monitor arrangement presets (Left, Right, Tent, Top Strip) for dual-extra-screen
>    setups (e.g. ASUS Zenbook Duo), applied with a 15-second Keep/Revert confirmation that reverts
>    automatically if not confirmed.
>
> **No account, no network, no telemetry**  
> The app requires no sign-in, makes zero network connections, and collects zero telemetry or user
> data. All settings, layouts, and diagnostic logs are stored locally.
>
> **Why WinEvent hooks, listen-only mouse tracking, global hotkeys, and `runFullTrust` are required**  
> - `runFullTrust` is required because desktop window management (`SetWindowPos`,
>   `DwmGetWindowAttribute`, `SetDisplayConfig`), system tray integration (`Shell_NotifyIconW`),
>   and global hotkeys (`RegisterHotKey`) are standard Win32 desktop APIs unavailable in an
>   AppContainer sandbox.
> - An out-of-context `SetWinEventHook` (`EVENT_SYSTEM_MOVESIZESTART` / `EVENT_SYSTEM_MOVESIZEEND`)
>   detects when the user begins dragging a window.
> - A listen-only `WH_MOUSE_LL` hook is installed **only** while a window drag is in progress and
>   removed immediately when the drag ends; it always forwards events unmodified (`CallNextHookEx`)
>   and never blocks or records input.
> - `RegisterHotKey` registers four opt-in shortcuts (`Ctrl+Alt+Shift+W/R/M/E`). If any shortcut is
>   already owned by another app, the app logs it gracefully without error.
> - The `StartupTask` extension is **disabled by default**; start-at-login is strictly opt-in from
>   Settings -> General.
>
> **Step-by-step certification test instructions**  
> 1. **Launch & Tray:** Launch *Newborg Win Utils* from Start. Confirm the four-zone icon appears
>    in the system tray notification area (no unwanted full-screen window opens on first run).
> 2. **Open Settings:** Click the tray icon and choose **Settings…** (or double-click the tray icon).
>    Verify the native WinUI 3 Settings window opens with General, Snap, Screenshot, Window menu,
>    Displays, and About sections, and closes cleanly while leaving the tray icon active.
> 3. **Window Snapping:** Open Notepad or Explorer. Start dragging its title bar, hold **Shift**,
>    move the cursor over a zone (and try near the border between two zones to see them combine),
>    and release the mouse button while holding Shift. Confirm the window snaps cleanly to the zone.
>    Confirm normal dragging without Shift is unaffected.
> 4. **Layout Editor:** Click the tray icon -> **Edit layout** -> select a display. Drag a shared
>    border, split/merge a zone, press **Save** (or press **Esc** after an edit and confirm the
>    clickable Discard dialog works).
> 5. **Screenshot:** Press `Ctrl+Alt+Shift+W` (window capture) or `Ctrl+Alt+Shift+R` (region
>    capture; drag a rectangle, press `A` to cycle aspect lock, or `Esc` to cancel). Paste into Paint
>    to confirm the image was copied to the clipboard.
> 6. **Window Menu:** Focus any normal app window and press `Ctrl+Alt+Shift+M` (or click tray ->
>    **Window menu**). Toggle **Always on top**, try **Center on display**, or pick a **Resize** preset.
> 7. **Displays:** In Settings -> **Displays**, verify connected monitors are listed. If fewer than
>    2 extra displays are connected, verify Duo presets are cleanly disabled with an explanation.
> 8. **Quit:** Click the tray icon -> **Quit** and verify the tray icon disappears and the process exits.
