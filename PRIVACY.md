# Privacy Policy — Newborg Win Utils

**Effective date:** 2026-11-22  
**Publisher:** Kim Nyberg

Newborg Win Utils is a local desktop utility for Windows. It respects your privacy completely:

- **No data collection or telemetry.** Newborg Win Utils does not collect, transmit, store remotely, or share any personal data, usage analytics, crash reports, or diagnostics.
- **No background network access.** The application makes no network connections except when you manually press **Check for Updates** on Settings → About & Updates, which performs a single HTTPS GET to check the static `version.json` release feed. Nothing is checked or downloaded automatically, and the tray process never uses the network.
- **No account required.** No sign-in or registration is needed.
- **Local storage only.** Settings, snap layouts, display profiles, and local diagnostic logs are stored solely on your device under `%LOCALAPPDATA%\NewborgWinUtils` (or the app's MSIX local state directory when installed from the Microsoft Store).
- **Screenshots stay on your device.** Captures are copied to the Windows clipboard and, only if you enable the option, saved to your local `Pictures\Newborg Screenshots` folder. Images are never uploaded anywhere.
- **Permissions and hooks.** The app observes window move/size events and pointer position during active window drags solely to draw snap zone overlays and place windows when you hold the snap modifier key. Input is never recorded, logged, or blocked.

If you have questions about this privacy policy, please open an issue in the project repository.
