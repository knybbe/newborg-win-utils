//! Manual "Check for Updates" (port of Mac `Updater.swift`): strict SemVer, the `version.json`
//! feed schema with the Windows platform keys, and the evaluation of a fetched feed into the
//! result shown on About & Updates. Pure: the HTTP GET lives in `newborg-platform::http` and is
//! only ever run by `newborg-settings.exe` when the user presses the button. Nothing here (or
//! anywhere else) checks automatically or downloads anything.
//!
//! Feed (`docs/update-feed-example.json`, documented in `docs/update-feed.md`):
//! `{schemaVersion: 1, version, minimumWindows: "10.0.19041", releaseNotes, msixbundleURL, sha256}`
//! — the Mac feed with `minimumMacOS`/`dmgURL` swapped for `minimumWindows`/`msixbundleURL`.

use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::fmt;

/// Where the Windows feed is published (GitHub Pages mirror of Newborg Labs).
pub const FEED_URL: &str = "https://knybbe.github.io/newborg-labs/microsoft/newborg-win-utils/version.json";
/// Human-facing Newborg Labs page for Windows downloads (opened on update failure or schema v2+ paste).
pub const LABS_PAGE_URL: &str = "https://knybbe.github.io/newborg-labs/microsoft/";
/// Label for the browser link button shown when updates can't be fetched or a newer version is needed.
pub const LABS_LINK_LABEL: &str = "Open Newborg Labs";
/// The only host the update check talks to or links to (feed, redirects and `msixbundleURL`).
pub const UPDATE_HOST: &str = "knybbe.github.io";
/// Whole request budget, like the Mac `timeoutInterval: 15`. It is a deadline for the whole
/// check (every redirect hop, connect, send and read together), see [`remaining_budget_ms`].
pub const TIMEOUT_SECS: u64 = 15;
/// Redirects followed at most, each one only to an allowed URL (see [`resolve_redirect`]).
pub const MAX_REDIRECTS: usize = 3;
/// Feeds of this size or more are refused (Mac: `data.count < 256 * 1024`).
pub const MAX_FEED_BYTES: usize = 256 * 1024;
/// Release notes are shown with at most this many lines (Mac `.lineLimit(4)`).
pub const NOTES_MAX_LINES: usize = 4;
/// Total character cap for [`UpdateManifest::notes_preview`] so one giant line cannot flood the UI.
pub const NOTES_MAX_CHARS: usize = 400;

pub const MSG_NOT_PUBLISHED: &str =
    "No public release is published yet — check Newborg Labs for the latest builds.";
pub const MSG_UNREACHABLE: &str = "Couldn’t reach the update server. Check your connection and try again.";
pub const MSG_NO_RESPONSE: &str = "No response from the update server.";
pub const MSG_TOO_LARGE: &str = "The update information is too large.";
pub const MSG_UNREADABLE: &str = "The update information could not be read.";
pub const MSG_INVALID: &str = "The update information is not valid.";
pub const MSG_UNKNOWN_VERSION: &str = "Unknown version number.";
/// Generic heading used by the UI above any failure detail.
pub const MSG_CHECK_FAILED: &str = "Couldn’t check for updates.";

/// Caption for the feed's checksum. The app only opens the download in the browser, so it never
/// sees the file and cannot verify it; the label says so and tells the user how to check.
pub fn sha256_caption(sha256: &str) -> String {
    format!("SHA-256 (not verified by the app; compare with Get-FileHash after downloading): {sha256}")
}

/// `User-Agent` header value, e.g. `NewborgWinUtils/0.1.15`.
pub fn user_agent(current: &str) -> String {
    format!("NewborgWinUtils/{current}")
}

/// Strict Semantic Versioning 2.0. Build metadata is accepted and ignored for ordering and
/// equality.
#[derive(Clone, Debug)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub prerelease: Vec<String>,
}

fn is_ident(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

fn has_leading_zero_number(s: &str) -> bool {
    s.len() > 1 && s.starts_with('0') && s.chars().all(|c| c.is_ascii_digit())
}

impl SemVer {
    pub fn parse(s: &str) -> Option<SemVer> {
        let mut core = s;
        if let Some((head, build)) = core.split_once('+') {
            if build.is_empty() || !build.split('.').all(is_ident) {
                return None;
            }
            core = head;
        }
        let mut prerelease = Vec::new();
        if let Some((head, pre)) = core.split_once('-') {
            if pre.is_empty() || !pre.split('.').all(|p| is_ident(p) && !has_leading_zero_number(p)) {
                return None;
            }
            prerelease = pre.split('.').map(str::to_string).collect();
            core = head;
        }
        let nums: Vec<&str> = core.split('.').collect();
        if nums.len() != 3
            || !nums.iter().all(|n| {
                !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()) && !has_leading_zero_number(n)
            })
        {
            return None;
        }
        Some(SemVer {
            major: nums[0].parse().ok()?,
            minor: nums[1].parse().ok()?,
            patch: nums[2].parse().ok()?,
            prerelease,
        })
    }
}

impl PartialEq for SemVer {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for SemVer {}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        let core = (self.major, self.minor, self.patch).cmp(&(other.major, other.minor, other.patch));
        if core != Ordering::Equal {
            return core;
        }
        match (self.prerelease.is_empty(), other.prerelease.is_empty()) {
            (true, true) => return Ordering::Equal,
            (true, false) => return Ordering::Greater,
            (false, true) => return Ordering::Less,
            (false, false) => {}
        }
        for (a, b) in self.prerelease.iter().zip(&other.prerelease) {
            if a == b {
                continue;
            }
            let ord = match (a.parse::<u64>(), b.parse::<u64>()) {
                (Ok(x), Ok(y)) => x.cmp(&y),
                (Ok(_), Err(_)) => Ordering::Less,
                (Err(_), Ok(_)) => Ordering::Greater,
                (Err(_), Err(_)) => a.cmp(b),
            };
            return ord;
        }
        self.prerelease.len().cmp(&other.prerelease.len())
    }
}

impl fmt::Display for SemVer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        if !self.prerelease.is_empty() {
            write!(f, "-{}", self.prerelease.join("."))?;
        }
        Ok(())
    }
}

/// A Windows version `major.minor.build`, e.g. `10.0.19041` (1 to 3 parts; missing = 0).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct WindowsVersion {
    pub major: u32,
    pub minor: u32,
    pub build: u32,
}

impl WindowsVersion {
    pub fn new(major: u32, minor: u32, build: u32) -> Self {
        WindowsVersion { major, minor, build }
    }

    pub fn parse(s: &str) -> Option<WindowsVersion> {
        let parts: Vec<&str> = s.split('.').collect();
        if !(1..=3).contains(&parts.len()) {
            return None;
        }
        let mut v = [0u32; 3];
        for (slot, p) in v.iter_mut().zip(&parts) {
            if p.is_empty() || !p.chars().all(|c| c.is_ascii_digit()) {
                return None;
            }
            *slot = p.parse().ok()?;
        }
        Some(WindowsVersion::new(v[0], v[1], v[2]))
    }
}

impl fmt::Display for WindowsVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.build)
    }
}

/// `version.json` as published for Windows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateManifest {
    pub schema_version: i64,
    pub version: String,
    pub minimum_windows: String,
    pub release_notes: String,
    #[serde(rename = "msixbundleURL")]
    pub msixbundle_url: String,
    pub sha256: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ManifestInvalid {
    Schema,
    Version,
    Windows,
    Url,
    Checksum,
}

/// True for `https://<host>[:port][/path…]` with a plausible host and no whitespace, control
/// characters, or shell/URI-breaking characters (`"`, `'`, `<`, `>`, `\`, `` ` ``).
pub fn is_https_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else { return false };
    if url
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '"' | '\'' | '<' | '>' | '\\' | '`'))
    {
        return false;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.contains('@') {
        return false;
    }
    let host = match authority.rsplit_once(':') {
        Some((h, port)) => {
            if port.is_empty() || !port.chars().all(|c| c.is_ascii_digit()) || port.parse::<u16>().is_err() {
                return false;
            }
            h
        }
        None => authority,
    };
    !host.is_empty() && host.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
}

/// True only for `https://knybbe.github.io/…` on the default port ([`UPDATE_HOST`]).
pub fn is_allowed_update_url(url: &str) -> bool {
    https_parts(url).is_some_and(|(host, port, _)| host.eq_ignore_ascii_case(UPDATE_HOST) && port == 443)
}

/// The absolute URL a redirect `Location` points to, from the URL that answered with it.
/// Accepts an absolute `https://` URL or an absolute path (`/…`, same scheme, host and port).
/// Anything else (plain `http://`, protocol-relative `//host`, relative paths) is `None`. The
/// caller must still check the result against its allowlist.
pub fn resolve_redirect(current: &str, location: &str) -> Option<String> {
    let location = location.trim();
    let next = if location.starts_with("https://") {
        location.to_string()
    } else if location.starts_with('/') && !location.starts_with("//") {
        let (host, port, _) = https_parts(current)?;
        if port == 443 {
            format!("https://{host}{location}")
        } else {
            format!("https://{host}:{port}{location}")
        }
    } else {
        return None;
    };
    is_https_url(&next).then_some(next)
}

/// Milliseconds left of a `budget_secs` deadline after `elapsed_ms`, as a WinHTTP timeout for
/// the next step; `None` once the time is up.
pub fn remaining_budget_ms(elapsed_ms: u64, budget_secs: u64) -> Option<i32> {
    let left = budget_secs.saturating_mul(1000).checked_sub(elapsed_ms).filter(|&l| l > 0)?;
    Some(i32::try_from(left).unwrap_or(i32::MAX))
}

/// Splits an https URL into `(host, port, path-and-query)` for WinHTTP. `None` unless
/// [`is_https_url`].
pub fn https_parts(url: &str) -> Option<(String, u16, String)> {
    if !is_https_url(url) {
        return None;
    }
    let rest = url.strip_prefix("https://")?;
    let (authority, path) = match rest.find(['/', '?', '#']) {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let path = path.split('#').next().unwrap_or("/");
    let path = if path.starts_with('/') { path.to_string() } else { format!("/{path}") };
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => (h, p.parse().ok()?),
        None => (authority, 443),
    };
    Some((host.to_string(), port, path))
}

impl UpdateManifest {
    pub fn validate(&self) -> Result<(), ManifestInvalid> {
        if self.schema_version != 1 {
            return Err(ManifestInvalid::Schema);
        }
        if SemVer::parse(&self.version).is_none() {
            return Err(ManifestInvalid::Version);
        }
        if WindowsVersion::parse(&self.minimum_windows).is_none() {
            return Err(ManifestInvalid::Windows);
        }
        if !is_allowed_update_url(&self.msixbundle_url) {
            return Err(ManifestInvalid::Url);
        }
        if self.sha256.len() != 64
            || !self.sha256.chars().all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
        {
            return Err(ManifestInvalid::Checksum);
        }
        Ok(())
    }

    /// The release notes cut to [`NOTES_MAX_LINES`] lines and [`NOTES_MAX_CHARS`] characters
    /// ("…" appended when shortened, included within the character cap).
    pub fn notes_preview(&self) -> String {
        let lines: Vec<&str> = self.release_notes.trim().lines().collect();
        let line_cut = lines.len() > NOTES_MAX_LINES;
        let joined = if line_cut { lines[..NOTES_MAX_LINES].join("\n") } else { lines.join("\n") };
        let char_count = joined.chars().count();
        let char_cut = char_count > NOTES_MAX_CHARS || (line_cut && char_count >= NOTES_MAX_CHARS);
        let mut out = if char_cut {
            joined.chars().take(NOTES_MAX_CHARS.saturating_sub(1)).collect::<String>().trim_end().to_string()
        } else {
            joined
        };
        if line_cut || char_cut {
            out.push('…');
        }
        out
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateCheckResult {
    UpToDate { current: String },
    Available(UpdateManifest),
    NeedsNewerWindows(UpdateManifest),
    Failed(String),
}

impl UpdateCheckResult {
    /// The one-line text the UI shows for this result (Mac wording, "Windows" for "macOS").
    pub fn headline(&self) -> String {
        match self {
            Self::UpToDate { current } => format!("Up to date ({current})."),
            Self::Available(m) => format!("{} available", m.version),
            Self::NeedsNewerWindows(m) => format!("Needs Windows {}+.", m.minimum_windows),
            Self::Failed(_) => MSG_CHECK_FAILED.to_string(),
        }
    }
}

/// Compares a valid feed with the running version and Windows version.
pub fn evaluate(m: &UpdateManifest, current: &str, os: WindowsVersion) -> UpdateCheckResult {
    if m.validate().is_err() {
        return UpdateCheckResult::Failed(MSG_INVALID.into());
    }
    let (Some(remote), Some(local)) = (SemVer::parse(&m.version), SemVer::parse(current)) else {
        return UpdateCheckResult::Failed(MSG_UNKNOWN_VERSION.into());
    };
    if remote <= local {
        return UpdateCheckResult::UpToDate { current: current.to_string() };
    }
    if let Some(min) = WindowsVersion::parse(&m.minimum_windows) {
        if os < min {
            return UpdateCheckResult::NeedsNewerWindows(m.clone());
        }
    }
    UpdateCheckResult::Available(m.clone())
}

/// What the HTTP layer saw (`newborg-platform::http`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FetchOutcome {
    /// A response arrived. `truncated` = the body reached [`MAX_FEED_BYTES`] and reading stopped.
    Response { status: u32, body: Vec<u8>, truncated: bool },
    /// No connection, DNS, TLS or timeout failure.
    Unreachable,
    /// Refused before or instead of reading a body: the URL or a redirect target is not
    /// allowed, or there were more than [`MAX_REDIRECTS`] redirects.
    Refused,
}

/// Turns a fetch into the result shown in the UI (Mac `Updater.check`).
pub fn interpret(fetch: &FetchOutcome, current: &str, os: WindowsVersion) -> UpdateCheckResult {
    match fetch {
        FetchOutcome::Unreachable => UpdateCheckResult::Failed(MSG_UNREACHABLE.into()),
        FetchOutcome::Refused => UpdateCheckResult::Failed(MSG_INVALID.into()),
        FetchOutcome::Response { status: 404, .. } => UpdateCheckResult::Failed(MSG_NOT_PUBLISHED.into()),
        FetchOutcome::Response { status, .. } if *status != 200 => {
            UpdateCheckResult::Failed(format!("The update server answered {status}. Try again later."))
        }
        FetchOutcome::Response { truncated: true, .. } => UpdateCheckResult::Failed(MSG_TOO_LARGE.into()),
        FetchOutcome::Response { body, .. } if body.len() >= MAX_FEED_BYTES => {
            UpdateCheckResult::Failed(MSG_TOO_LARGE.into())
        }
        FetchOutcome::Response { body, .. } => {
            let body = body.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(body);
            match serde_json::from_slice::<UpdateManifest>(body) {
                Ok(m) => evaluate(&m, current, os),
                Err(_) => UpdateCheckResult::Failed(MSG_UNREADABLE.into()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> SemVer {
        SemVer::parse(s).unwrap()
    }

    #[test]
    fn ordering() {
        assert!(v("1.2.3") < v("1.10.0"));
        assert!(v("1.0.0-beta") < v("1.0.0"));
        assert!(v("1.0.0-alpha.2") < v("1.0.0-alpha.10"));
        assert!(v("1.0.0-alpha") < v("1.0.0-alpha.1"));
        assert!(v("1.0.0-1") < v("1.0.0-alpha"));
        assert_eq!(v("1.0.0+build.5"), v("1.0.0"));
        assert!(v("0.1.4") < v("0.1.15"));
        assert_eq!(v("1.0.0-rc.1").to_string(), "1.0.0-rc.1");
    }

    #[test]
    fn strict_parsing() {
        for bad in
            ["v1.2.3", "1.2", "1.2.3-", "01.2.3", "1.2.3-01", "1.2.3.4", "", "1.2.x", "1.2.3+", "1.2.3+a..b"]
        {
            assert!(SemVer::parse(bad).is_none(), "{bad}");
        }
        assert!(SemVer::parse("0.1.15").is_some());
    }

    fn manifest() -> UpdateManifest {
        UpdateManifest {
            schema_version: 1,
            version: "0.2.0".into(),
            minimum_windows: "10.0.19041".into(),
            release_notes: "Notes".into(),
            msixbundle_url:
                "https://knybbe.github.io/newborg-labs/microsoft/newborg-win-utils/NewborgWinUtils_0.2.0.0_x64_arm64.msixbundle"
                    .into(),
            sha256: "a".repeat(64),
        }
    }

    #[test]
    fn manifest_validation() {
        assert_eq!(manifest().validate(), Ok(()));
        let with = |f: fn(&mut UpdateManifest)| {
            let mut m = manifest();
            f(&mut m);
            m.validate()
        };
        assert_eq!(
            with(|m| m.msixbundle_url = "http://example.com/a.msixbundle".into()),
            Err(ManifestInvalid::Url)
        );
        assert_eq!(with(|m| m.msixbundle_url = "https:///a".into()), Err(ManifestInvalid::Url));
        assert_eq!(
            with(|m| m.msixbundle_url = "https://user@evil.example/a".into()),
            Err(ManifestInvalid::Url)
        );
        // Only the update host is allowed for the download link.
        assert_eq!(
            with(|m| m.msixbundle_url = "https://evil.example/NewborgWinUtils.msixbundle".into()),
            Err(ManifestInvalid::Url)
        );
        assert_eq!(
            with(|m| m.msixbundle_url = "https://knybbe.github.io.evil.example/a.msixbundle".into()),
            Err(ManifestInvalid::Url)
        );
        assert_eq!(
            with(|m| m.msixbundle_url = "https://knybbe.github.io:8443/a.msixbundle".into()),
            Err(ManifestInvalid::Url)
        );
        assert_eq!(with(|m| m.msixbundle_url = "https://KNYBBE.github.io/a.msixbundle".into()), Ok(()));
        assert_eq!(with(|m| m.sha256 = "a".repeat(63)), Err(ManifestInvalid::Checksum));
        assert_eq!(with(|m| m.sha256 = "A".repeat(64)), Err(ManifestInvalid::Checksum));
        assert_eq!(with(|m| m.sha256 = "g".repeat(64)), Err(ManifestInvalid::Checksum));
        assert_eq!(with(|m| m.version = "latest".into()), Err(ManifestInvalid::Version));
        assert_eq!(with(|m| m.minimum_windows = "ten".into()), Err(ManifestInvalid::Windows));
        assert_eq!(with(|m| m.schema_version = 2), Err(ManifestInvalid::Schema));
    }

    #[test]
    fn evaluate_results() {
        let os = WindowsVersion::new(10, 0, 22631);
        assert_eq!(evaluate(&manifest(), "0.1.0", os), UpdateCheckResult::Available(manifest()));
        assert_eq!(
            evaluate(&manifest(), "0.2.0", os),
            UpdateCheckResult::UpToDate { current: "0.2.0".into() }
        );
        assert_eq!(
            evaluate(&manifest(), "0.3.0", os),
            UpdateCheckResult::UpToDate { current: "0.3.0".into() }
        );
        let mut newer_os = manifest();
        newer_os.minimum_windows = "10.0.26100".into();
        assert_eq!(evaluate(&newer_os, "0.1.0", os), UpdateCheckResult::NeedsNewerWindows(newer_os.clone()));
        assert_eq!(UpdateCheckResult::NeedsNewerWindows(newer_os).headline(), "Needs Windows 10.0.26100+.");
        assert_eq!(
            evaluate(&manifest(), "garbage", os),
            UpdateCheckResult::Failed(MSG_UNKNOWN_VERSION.into())
        );
    }

    #[test]
    fn headlines_use_mac_wording() {
        assert_eq!(
            UpdateCheckResult::UpToDate { current: "0.1.15".into() }.headline(),
            "Up to date (0.1.15)."
        );
        assert_eq!(UpdateCheckResult::Available(manifest()).headline(), "0.2.0 available");
        assert_eq!(UpdateCheckResult::Failed("x".into()).headline(), "Couldn’t check for updates.");
        assert_eq!(user_agent("0.1.15"), "NewborgWinUtils/0.1.15");
    }

    #[test]
    fn interpret_http() {
        let os = WindowsVersion::new(10, 0, 19045);
        let ok = |body: &[u8]| FetchOutcome::Response { status: 200, body: body.to_vec(), truncated: false };
        assert_eq!(
            interpret(&FetchOutcome::Unreachable, "0.1.15", os),
            UpdateCheckResult::Failed(MSG_UNREACHABLE.into())
        );
        assert_eq!(
            interpret(&FetchOutcome::Response { status: 404, body: vec![], truncated: false }, "0.1.15", os),
            UpdateCheckResult::Failed(MSG_NOT_PUBLISHED.into())
        );
        assert_eq!(
            interpret(&FetchOutcome::Response { status: 503, body: vec![], truncated: false }, "0.1.15", os),
            UpdateCheckResult::Failed("The update server answered 503. Try again later.".into())
        );
        assert_eq!(
            interpret(
                &FetchOutcome::Response { status: 200, body: vec![b' '; 10], truncated: true },
                "0.1.15",
                os
            ),
            UpdateCheckResult::Failed(MSG_TOO_LARGE.into())
        );
        assert_eq!(interpret(&ok(b"{nope"), "0.1.15", os), UpdateCheckResult::Failed(MSG_UNREADABLE.into()));
        let feed = include_bytes!("../../../docs/update-feed-example.json");
        let r = interpret(&ok(feed), "0.1.15", os);
        assert!(matches!(r, UpdateCheckResult::UpToDate { .. } | UpdateCheckResult::Available(_)), "{r:?}");
        // A UTF-8 BOM (Notepad) is tolerated.
        let mut bom = b"\xEF\xBB\xBF".to_vec();
        bom.extend_from_slice(feed);
        assert_eq!(interpret(&ok(&bom), "0.1.15", os), r);
        // The example feed is valid and older than nothing: it parses and validates.
        let m: UpdateManifest = serde_json::from_slice(feed).unwrap();
        assert_eq!(m.validate(), Ok(()));
        assert_eq!(interpret(&ok(feed), "0.0.1", os), UpdateCheckResult::Available(m));
    }

    #[test]
    fn feed_uses_windows_keys() {
        let json = serde_json::to_value(manifest()).unwrap();
        for k in ["schemaVersion", "version", "minimumWindows", "releaseNotes", "msixbundleURL", "sha256"] {
            assert!(json.get(k).is_some(), "{k}");
        }
        assert!(json.get("dmgURL").is_none());
    }

    #[test]
    fn update_host_allowlist_and_redirects() {
        assert!(is_allowed_update_url(FEED_URL));
        assert!(is_allowed_update_url(LABS_PAGE_URL));
        assert!(!is_allowed_update_url("http://knybbe.github.io/x"));
        assert!(!is_allowed_update_url("https://github.io/x"));
        assert!(!is_allowed_update_url("https://other.github.io/x"));
        assert!(!is_allowed_update_url("https://user@knybbe.github.io/x"));

        let cur = FEED_URL;
        assert_eq!(
            resolve_redirect(cur, "/newborg-labs/v2/version.json").as_deref(),
            Some("https://knybbe.github.io/newborg-labs/v2/version.json")
        );
        assert_eq!(
            resolve_redirect(cur, " https://knybbe.github.io/a.json ").as_deref(),
            Some("https://knybbe.github.io/a.json")
        );
        // Off-host targets resolve but fail the allowlist; downgrades and odd forms never resolve.
        let off = resolve_redirect(cur, "https://evil.example/version.json").unwrap();
        assert!(!is_allowed_update_url(&off));
        assert_eq!(resolve_redirect(cur, "http://knybbe.github.io/version.json"), None);
        assert_eq!(resolve_redirect(cur, "//evil.example/version.json"), None);
        assert_eq!(resolve_redirect(cur, "version.json"), None);
        assert_eq!(resolve_redirect(cur, ""), None);
        assert_eq!(
            resolve_redirect("https://example.com:8443/a", "/b").as_deref(),
            Some("https://example.com:8443/b")
        );

        assert_eq!(
            interpret(&FetchOutcome::Refused, "0.1.15", WindowsVersion::new(10, 0, 19045)),
            UpdateCheckResult::Failed(MSG_INVALID.into())
        );
    }

    #[test]
    fn request_deadline_budget() {
        assert_eq!(remaining_budget_ms(0, TIMEOUT_SECS), Some(15_000));
        assert_eq!(remaining_budget_ms(14_999, TIMEOUT_SECS), Some(1));
        assert_eq!(remaining_budget_ms(15_000, TIMEOUT_SECS), None);
        assert_eq!(remaining_budget_ms(60_000, TIMEOUT_SECS), None);
        assert_eq!(remaining_budget_ms(0, u64::MAX), Some(i32::MAX));
    }

    #[test]
    fn checksum_caption_says_unverified() {
        let c = sha256_caption(&"a".repeat(64));
        assert!(c.starts_with("SHA-256 (not verified by the app"));
        assert!(c.contains("Get-FileHash"));
        assert!(c.ends_with(&"a".repeat(64)));
    }

    #[test]
    fn url_parts() {
        assert_eq!(
            https_parts(FEED_URL),
            Some((
                "knybbe.github.io".into(),
                443,
                "/newborg-labs/microsoft/newborg-win-utils/version.json".into()
            ))
        );
        assert_eq!(https_parts("https://example.com:8443"), Some(("example.com".into(), 8443, "/".into())));
        assert_eq!(
            https_parts("https://example.com?a=1#x"),
            Some(("example.com".into(), 443, "/?a=1".into()))
        );
        assert_eq!(https_parts("http://example.com/"), None);
        assert_eq!(https_parts("https://example.com:99999/"), None);
        // Reject spaces, quotes, angle brackets, backslashes, backticks and control characters.
        for bad in [
            "https://knybbe.github.io/a b",
            "https://knybbe.github.io/\"a\"",
            "https://knybbe.github.io/'a'",
            "https://knybbe.github.io/<tag>",
            "https://knybbe.github.io/a>b",
            r"https://knybbe.github.io/\evil",
            "https://knybbe.github.io/`cmd`",
            "https://knybbe.github.io/a\nb",
        ] {
            assert!(!is_https_url(bad), "should reject {bad:?}");
            assert!(!is_allowed_update_url(bad), "should reject {bad:?}");
        }
    }

    #[test]
    fn windows_versions_and_notes() {
        assert_eq!(WindowsVersion::parse("10.0.19041"), Some(WindowsVersion::new(10, 0, 19041)));
        assert_eq!(WindowsVersion::parse("10"), Some(WindowsVersion::new(10, 0, 0)));
        assert_eq!(WindowsVersion::parse("10.0.19041.1"), None);
        assert_eq!(WindowsVersion::parse("10..1"), None);
        assert!(WindowsVersion::new(10, 0, 19045) > WindowsVersion::new(10, 0, 19041));
        let mut m = manifest();
        m.release_notes = "a\nb\nc\nd\ne".into();
        assert_eq!(m.notes_preview(), "a\nb\nc\nd…");
        m.release_notes = " one line \n".into();
        assert_eq!(m.notes_preview(), "one line");
        // Single huge line is capped to NOTES_MAX_CHARS (including the trailing ellipsis).
        m.release_notes = "x".repeat(NOTES_MAX_CHARS);
        assert_eq!(m.notes_preview(), "x".repeat(NOTES_MAX_CHARS));
        m.release_notes = "ö".repeat(NOTES_MAX_CHARS + 200);
        let preview = m.notes_preview();
        assert!(preview.ends_with('…'));
        assert_eq!(preview.chars().count(), NOTES_MAX_CHARS);
        // 5 lines whose first 4 lines already fill NOTES_MAX_CHARS stay within the cap.
        m.release_notes = format!("{}\nextra", "a".repeat(NOTES_MAX_CHARS));
        let preview = m.notes_preview();
        assert!(preview.ends_with('…'));
        assert_eq!(preview.chars().count(), NOTES_MAX_CHARS);
    }
}
