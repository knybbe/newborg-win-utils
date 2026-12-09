# Update Feed Format — Newborg Win Utils

Newborg Win Utils performs **no automatic update checks**. The tray process (`newborg-win-utils.exe`) never makes network connections.

Only when the user opens **Settings → About & Updates** and presses **Check for Updates** does `newborg-settings.exe` issue a single HTTPS `GET` request (via WinHTTP, 15 s timeout, `Cache-Control: no-cache`, `User-Agent: NewborgWinUtils/<version>`, 256 KB maximum body size) to:

```text
https://knybbe.github.io/newborg-labs/microsoft/newborg-win-utils/version.json
```

The whole check has one 15 s deadline (connect, send, every read and every redirect together). Only `https://knybbe.github.io/…` (port 443) is ever requested: WinHTTP's automatic redirects are off, and a 301/302/303/307/308 is followed at most 3 times and only to another `https://knybbe.github.io/…` URL. Any other redirect is refused and shown as "The update information is not valid."

Nothing is downloaded automatically. When a newer version is available, Settings shows the version, release notes preview (up to 4 lines), the expected SHA-256 checksum labelled "not verified by the app; compare with Get-FileHash after downloading" (the browser downloads the file, so the app never sees it), and a **Download** button that opens the `msixbundleURL` in the user's browser.

## Schema

Example: [`docs/update-feed-example.json`](update-feed-example.json)

```json
{
  "schemaVersion": 1,
  "version": "0.1.16",
  "minimumWindows": "10.0.19041",
  "releaseNotes": "Snap: copied and pasted grids fill the target screen edge to edge (no gaps, no overlap).\nSnap: windows whose app keeps a minimum size stay above the taskbar.\nSnap: the layout editor and drag preview are translucent, like on the Mac.\nRemoved the Window Menu.",
  "msixbundleURL": "https://knybbe.github.io/newborg-labs/microsoft/newborg-win-utils/NewborgWinUtils_0.1.16.0_x64_arm64.msixbundle",
  "sha256": "0000000000000000000000000000000000000000000000000000000000000000"
}
```

### Validation rules (`crates/core/src/update.rs`)

- `schemaVersion`: must be `1`.
- `version`: strict SemVer 2.0 (`major.minor.patch[-prerelease][+build]`).
- `minimumWindows`: 1 to 3 dot-separated unsigned integers (`major.minor.build`, e.g. `10.0.19041`). Compared against the running Windows version from `RtlGetVersion`.
- `releaseNotes`: plain text; up to 4 lines are shown in Settings.
- `msixbundleURL`: must be a valid `https://` URL on `knybbe.github.io` (default port) without whitespace, control characters, or embedded credentials.
- `sha256`: 64 lowercase hexadecimal characters.
