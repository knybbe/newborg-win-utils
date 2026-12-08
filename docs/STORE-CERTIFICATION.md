# Microsoft Store Certification Guide — Newborg Win Utils

## 1. WACK (Windows App Certification Kit) Results

- **Status:** **PASS (overall)** — WACK run 2026-11-22 17:33–17:34 (Helsinki) on build-pc (Windows 11 x64 10.0.26100,
  toolset x64), elevated once with Kim's UAC approval, against `NewborgWinUtils_0.1.0.0_x64_arm64.msixbundle` built from
  `8df9413` (x64 native on build-pc, ARM64 cross-built with cargo-xwin) and signed with test cert `CN=Newborg Dev`, thumbprint
  `234255E1444B5608118C4A0BFB1F98C50388C5F3` (bundle SHA-256 `E5A1D1AF…C9E7AD6F`). App type detected: Centennial (desktop
  bridge); WACK ran its static/package tests "without application deployment".

  | Test | Result | Optional |
  |---|---|---|
  | App manifest, Enterprise features, Resource packages, Banned file analyzer, Private code signing, Branding, Special use capabilities, ExclusiveTo attribute, Type location, Type name case-sensitivity, Type name correctness, Properties, DPIAwarenessValidation | PASS | no |
  | Install signed driver and executable files, User account control run level, Application count, File association verbs, Registry checks, App resources, Debug configuration, General metadata correctness, Archive files usage, Platform appropriate files | PASS | yes |
  | **Blocked executables** | **FAIL** (does not fail the overall result) | yes |

  **Blocked executables — reasons and fix:**
  1. `newborg-win-utils.exe` contains the string `cmd.exe` / `\cmd.exe`. Source: Rust `std::process::Command`, whose
     Windows implementation links its batch-file path (`cmd.exe /e:ON /v:OFF /d /c`). We never run cmd.exe.
     **Fixed in `c455c68`:** the settings window is now started with a direct `CreateProcessW` of the packaged
     `newborg-settings.exe`; `strings` on the new x64 and ARM64 binaries finds no `cmd.exe`. Needs a WACK re-run to confirm.
  2. "Launch Process" API references: `kernel32!CreateProcessW` (tray → our own `newborg-settings.exe`) and
     `shell32!ShellExecuteW` (tray + settings → open the screenshots/logs folder in Explorer). These are intended,
     user-initiated and only target our own executable or a folder; they stay. Explained in the certification notes below.
     **0.1.3.0 adds `shell32!ShellExecuteExW`** with verb `runas`: Settings → General → Caps2Ctrl starts our own
     `newborg-win-utils.exe --caps2ctrl on|off` elevated, once per toggle, only when the user flips that opt-in switch
     (default off). Expect it in the same "Launch Process" list on the next WACK run. `allowElevation` is deliberately
     **not** declared (restricted capability, Store review risk). **Helper verified (2026-11-23, build-pc):** unpackaged x64
     0.1.3.0 helper against the HKCU test key (`NEWBORG_CAPS2CTRL_TEST_KEY`), all 5 cases correct — missing → `on` adds
     `1D003A`, `off` deletes; Kim's ctrl2win-only (`5BE01D00`) → `on` appends Caps→Ctrl, `off` restores byte-for-byte;
     already Caps→Ctrl → `on` is a no-op, `off` deletes; Caps→Esc (`0x003A0001`) → `on` replaces, `off --previous`
     restores; malformed count (5) → exit 2 both ways, untouched. HKLM untouched. **Finding:** run from the installed
     MSIX, the same helper reports "verified" but its HKCU writes land in the package's virtualized per-user registry
     (MSIX HKCU copy-on-write), so the HKCU test hook only works with the unpackaged exe; does not affect the real
     target (`HKLM\SYSTEM`). **Real elevated toggle from the installed package (17:27 EET):** Settings called
     `ShellExecuteExW` `runas`, the UAC prompt was not approved within ~2 minutes, `ShellExecuteExW` returned
     `ERROR_CANCELLED`, Settings showed "Nothing changed — administrator permission wasn't given.", the helper never
     ran, HKLM Scancode Map unchanged (`000000000000000002000000 1D003A00 00000000`, backup kept outside the repo). Not
     retried. So: `runas` from the MSIX reaches the UAC prompt (no `ERROR_ELEVATION` / access denied); **still
     unverified:** that the elevated in-package helper writes the real HKLM — next step is one approved flip and back
     with Kim at the keyboard (see ARCHITECTURE.md → Caps2Ctrl).
  Report: `artifacts\wack-report.xml` / `artifacts\wack-summary.md` on build-pc.
- **0.1.1.0 re-run (2026-11-22, pending):** `NewborgWinUtils_0.1.1.0_x64_arm64.msixbundle` built from `a26fb94` (x64 on
  build-pc, ARM64 cross-built with cargo-xwin on the build box), signed with the same test cert (bundle SHA-256
  `9D42A7B5…5C431F8CB6`, signature Valid). A byte search of all four binaries (x64 and ARM64 `newborg-win-utils.exe` and
  `newborg-settings.exe`) finds no `cmd.exe` (ASCII or UTF-16), so the Blocked executables string finding from
  `c455c68` is expected to clear. **The elevated WACK re-run did not happen:** the UAC prompt at ~22:22 was cancelled or
  timed out after ~2 minutes (the build-pc desktop had been idle for ~4.5 h) and was deliberately not retried. To finish:
  run `C:\src\wu-test\elevated-wack-0.1.1.ps1` elevated on build-pc (writes `artifacts\wack-report-0.1.1.0.xml`
  and `artifacts\wack-summary-0.1.1.0.md`; `run-wack.ps1` now prints each test's result text and Optional flag instead
  of `System.Xml.XmlElement`).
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
  -Version "0.1.15.0" `
  -IdentityName "<PartnerCenter.PackageIdentityName>" `
  -Publisher "<CN=XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX>" `
  -PublisherDisplayName "<Your Partner Center Publisher Display Name>"
```

(Note: Partner Center re-signs Store submissions automatically, so `-CertThumbprint` is only needed
for local sideloading and WACK testing.)

## 3. Architecture & Test Plan (x64 + ARM64)

| Target | Build Verification | Runtime Verification |
|---|---|---|
| `x86_64-pc-windows-msvc` (x64) | Full release build (`cargo build --release --target x86_64-pc-windows-msvc`) + MSIX pack & bundle | 2026-11-22 on build-pc (Windows 11 x64, 2560×1600 @150 %, light + dark, unpackaged release build): `--selftest` real Shift-drag snap PASS (exact 1280×1528 zone), `--selftest-shot` PASS (622×471 exact visible frame), hotkeys for region capture / window menu / layout editor / window capture PASS, settings window all 6 pages light + dark + narrow reviewed; tray and window menus follow light/dark; Mica backdrop active; native overlays/editor at simulated 100 %/125 % (`NEWBORG_RENDER_SCALE`). **MSIX-installed run (2026-11-22 17:40):** bundle installed for the user, launched via Start (`shell:AppsFolder\\KimNyberg.NewborgWinUtils_f9r4a7379bfve!App`) from `C:\\Program Files\\WindowsApps\\…`, tray controller ready 390 ms after activation, tray menu and settings (opened from the tray; shows "Packaged (MSIX)") work; Start at login toggle enabled → StartupTask registry state 2 (enabled), toggled off → 0; installed tray idle 17.2 MB working set / 2.5 MB private / 16 ms CPU in 30 s; `--selftest-shot` PASS from the installed binary. **0.1.1.0 installed (2026-11-22 22:2x)** as an in-place upgrade over 0.1.0.0 (`KimNyberg.NewborgWinUtils_0.1.1.0_x64__f9r4a7379bfve`, no admin). Snap `--selftest` from the installed binary on an idle desktop (no input for 4.5 h, medium-integrity foreground, Task Manager not elevated): first run FAILED (window ended at 16,16 1896×1496 instead of 0,0 1280×1528), the next 7 runs PASSED (with and without the 2 s hold and the overlay screenshot); `--selftest-shot` PASS. **Root cause of the intermittent failures (also the 17:4x ones): PowerToys FancyZones is running on build-pc with "Hold Shift to activate zones while dragging" on and a 3-zone priority grid with 16 px spacing.** Both apps react to the same Shift-drag; FancyZones drew its own overlay (zones 1–3, visible in the overlay screenshot) and on release snapped the test window to its zones 1+2 (16,16 1896×1496 exactly; FancyZones' app-zone-history.json records zone set [0,1] for both the unpackaged and the 0.1.1.0 binary). Whichever app positions the window last wins; Newborg's 50 ms verify-and-reapply usually wins, so it looks random. Not a Newborg snap regression, but a real conflict for users who also run FancyZones: decision needed on detection/guidance (e.g. warn in Settings → Snap when FancyZones Shift-drag is on, suggest another modifier) and a selftest preflight that reports the conflict instead of a bare frame mismatch. **0.1.2.0 installed (2026-11-23 ~01:0x EET)** as an in-place upgrade (`KimNyberg.NewborgWinUtils_0.1.2.0_x64__f9r4a7379bfve`, no admin, test-signed bundle SHA-256 DB3658517552C7F686C0B84AA3AB5A53BEA54201C414DA01A3D0A31E5ACAAA29). FancyZones conflict resolved on build-pc by disabling only the FancyZones module in PowerToys (backup and undo script kept outside the repo); its layouts were ported to Newborg ("Priority grid" for the laptop panel, "Kim Home" for the 4K Samsung, copied 1:1 including gaps). Installed binary: `--selftest` PASS 3/3, new `--selftest-zones` PASS 5/5 (every zone of the assigned layout exact: 16,16 616×1496; 648,16 1264×1496; 1928,16 616×1496). Layout editor RefCell re-entrancy panic (editor.rs:417/:317) fixed at the root (no `Ref` held across toolbar actions or modal loops) with 6 regression tests; installed editor opens/closes repeatedly via Ctrl+Alt+Shift+E. Settings → Snap now warns when PowerToys FancyZones is running with a conflicting Shift setting (hidden on build-pc). Perf A/B vs 0.1.1.0 (same settings, Snap on, 5 alternating runs, unpackaged release): idle working set 13.6 vs 13.6 MB, private 2.1 vs 2.1 MB, idle CPU 0 ms/20 s (one 16 ms blip in 1 of 5 runs for 0.1.2.0), 5 threads/189 handles both, startup median 45 vs 111 ms (noisy). Installed 0.1.2.0: 13.6 MB WS / 2.1 MB private / 0 ms CPU in 30 s, Start-to-tray 297–368 ms. WACK for 0.1.2.0 not re-run yet (needs an elevated run; held). **0.1.3.0 installed (2026-11-23 17:21 EET)** as an in-place upgrade (`KimNyberg.NewborgWinUtils_0.1.3.0_x64__f9r4a7379bfve`), bundle from `8c882dc` (x64 on build-pc, ARM64 cross-built on the box, hashes match BUILD.txt), signed with the same test cert, SHA-256 `76409E9368629501C2930D5724B80F4036EA0C7716D9CDA2DE438686BCDCBF9D`, signature Valid. Tray ready, `--selftest` and `--selftest-zones` exit 0, editor opens/closes, no panics. Settings → General Caps2Ctrl reviewed at 150/125/100 % light/dark, wide and narrow (reads On for Kim's existing `1D003A` mapping; no clipping). Idle fresh 13.7 MB WS / 2.1 MB private / 0 ms CPU in 30 s / 187 handles vs 0.1.2.0 13.6 / 2.0 / 0 / 187; after one editor open/close 19.0 MB / 2.7 MB. Observation (pre-existing, tray code unchanged since 0.1.2.0): a tray instance that had been through three display-scale changes plus an editor open showed 67 MB WS / 34 MB private — not yet investigated. Published on Newborg Labs (Microsoft page) with the public .cer. Not yet: login after reboot with StartupTask on, second display, Duo presets on real Duo hardware. |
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
> **No account, no telemetry, manual-only update check**  
> The app requires no sign-in, collects zero telemetry or user data, and makes no network
> connections except when the user manually clicks **Check for Updates** in Settings → About &
> Updates (which fetches the static HTTPS `version.json` feed and never downloads anything
> automatically). All settings, layouts, and diagnostic logs are stored locally.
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
> - `CreateProcessW` is used only to open the app's own settings window (`newborg-settings.exe` in the package),
>   `ShellExecuteW` only to open the screenshots or logs folder in File Explorer when the user asks, and
>   `ShellExecuteExW` with the `runas` verb only for the opt-in **Caps2Ctrl** keyboard option (Settings -> General ->
>   Keyboard, off by default): each time the user flips that switch, the app starts its own packaged
>   `newborg-win-utils.exe --caps2ctrl on|off` once, Windows shows the standard UAC prompt, and that short-lived
>   process (no window) updates the Windows `Scancode Map` keyboard setting
>   (`HKLM\SYSTEM\CurrentControlSet\Control\Keyboard Layout`) and exits. Declining the prompt changes nothing and
>   is never retried; the main app never runs elevated and the package does not declare `allowElevation`. The app
>   never runs shells, scripts or other executables.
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
> 8. **Caps2Ctrl (optional):** In Settings -> **General** -> **Keyboard**, turn **Caps2Ctrl** on, approve the UAC
>    prompt, and confirm the "Sign out or restart Windows to finish turning Caps2Ctrl on." message (the change
>    applies after sign-out). Turn it off again the same way. Declining the prompt shows "Nothing changed".
> 9. **Quit:** Click the tray icon -> **Quit** and verify the tray icon disappears and the process exits.
