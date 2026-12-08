//! Local crash, panic, hang, and WER diagnostic reports, plus pure policy/formatting helpers
//! (`HangDetectorPolicy`, rotation, WER parsing, perf probe math, and window dump formatting).
//!
//! All reports stay strictly local under `logs/reports/` as `<kind>-<UTC basic>.json`
//! (e.g. `hang-20261208T171530.123Z.json`). Rotation keeps the newest 30 files and at most 5 MB.

use crate::geometry::PixelRect;
use crate::keymap::{
    caps2ctrl_state, entry_physical_key, entry_produced, format_entry, parse_scancode_map, Caps2CtrlState,
    HELPER_FLAG,
};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Maximum number of JSON diagnostic reports kept after rotation (mirrors Mac `DiagnosticsLog`).
pub const MAX_REPORT_FILES: usize = 30;

/// Maximum combined byte size of JSON diagnostic reports kept after rotation (5 MB).
pub const MAX_REPORT_BYTES: u64 = 5 * 1024 * 1024;

/// Maximum bytes read from a single Windows Error Reporting `Report.wer` file (256 KB).
pub const WER_MAX_REPORT_BYTES: usize = 256 * 1024;

/// One-shot delay (ms) after tray start before harvesting WER reports (60 s, no polling).
pub const WER_HARVEST_DELAY_MS: u32 = 60_000;

/// State file tracking previously harvested WER archive folder names.
pub const WER_STATE_FILE: &str = "wer-harvest-state.json";

/// Executable names belonging to Newborg Win Utils for WER filtering.
pub const OUR_EXE_NAMES: [&str; 2] = ["newborg-win-utils.exe", "newborg-settings.exe"];

/// Default perf-probe measurement window (seconds), matching Mac `PerfProbe.swift`.
pub const DEFAULT_PERF_PROBE_SECS: f64 = 30.0;

/// Default simulated hang duration (seconds), matching Mac `PerfProbe.swift`.
pub const DEFAULT_SIMULATE_HANG_SECS: f64 = 3.0;

/// Bounds for simulated UI hangs (ms).
pub const MIN_SIMULATE_HANG_MS: u32 = 100;
pub const MAX_SIMULATE_HANG_MS: u32 = 30_000;

/// UTC calendar timestamp with millisecond precision.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct UtcTimestamp {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
    pub millis: u16,
}

impl UtcTimestamp {
    pub const EPOCH: UtcTimestamp =
        UtcTimestamp { year: 1970, month: 1, day: 1, hour: 0, minute: 0, second: 0, millis: 0 };

    pub fn now() -> Self {
        Self::from_system_time(SystemTime::now())
    }

    pub fn from_system_time(t: SystemTime) -> Self {
        match t.duration_since(UNIX_EPOCH) {
            Ok(d) => Self::from_unix_millis(i64::try_from(d.as_millis()).unwrap_or(0)),
            Err(_) => Self::EPOCH,
        }
    }

    /// Converts Unix epoch milliseconds to a UTC calendar timestamp (Howard Hinnant's algorithm).
    pub fn from_unix_millis(ms: i64) -> Self {
        if !(0..=253_402_300_799_999).contains(&ms) {
            return Self::EPOCH;
        }
        let total_secs = ms / 1_000;
        let millis = (ms % 1_000) as u16;
        let days = total_secs.div_euclid(86_400);
        let sod = total_secs.rem_euclid(86_400);
        let hour = (sod / 3_600) as u8;
        let minute = ((sod % 3_600) / 60) as u8;
        let second = (sod % 60) as u8;

        // Civil from days since 1970-01-01.
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z.rem_euclid(146_097) as u64; // [0, 146096]
        let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
        let y = yoe as i64 + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
        let mp = (5 * doy + 2) / 153; // [0, 11]
        let day = (doy - (153 * mp + 2) / 5 + 1) as u8; // [1, 31]
        let month = (if mp < 10 { mp + 3 } else { mp - 9 }) as u8; // [1, 12]
        let year = (y + if month <= 2 { 1 } else { 0 }) as u16;

        UtcTimestamp { year, month, day, hour, minute, second, millis }
    }

    /// ISO 8601 basic UTC format safe for Windows filenames: `20261208T171530.123Z`.
    pub fn basic_utc(self) -> String {
        format!(
            "{:04}{:02}{:02}T{:02}{:02}{:02}.{:03}Z",
            self.year, self.month, self.day, self.hour, self.minute, self.second, self.millis
        )
    }

    /// ISO 8601 extended UTC format for JSON bodies: `2026-12-08T17:15:30.123Z`.
    pub fn iso_utc(self) -> String {
        format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
            self.year, self.month, self.day, self.hour, self.minute, self.second, self.millis
        )
    }
}

/// Reduces `kind` to ASCII `[A-Za-z0-9_-]` (mirrors Mac `DiagnosticsLog.fileName`).
pub fn sanitize_kind(kind: &str) -> String {
    let safe: String = kind
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect();
    if safe.is_empty() {
        "report".to_string()
    } else {
        safe
    }
}

/// Base filename stem `<kind>-<UTC basic>` (without `.json`).
pub fn report_file_stem(kind: &str, ts: UtcTimestamp) -> String {
    format!("{}-{}", sanitize_kind(kind), ts.basic_utc())
}

/// Full report filename `<kind>-<UTC basic>.json`.
pub fn report_file_name(kind: &str, ts: UtcTimestamp) -> String {
    format!("{}.json", report_file_stem(kind, ts))
}

/// Human-readable count line for Settings › About & Updates › Diagnostics (#47).
pub fn report_count_label(count: usize) -> String {
    match count {
        0 => "No crash or hang reports.".to_string(),
        1 => "1 report saved.".to_string(),
        n => format!("{n} reports saved."),
    }
}

/// Metadata for one JSON report used by [`rotation_victims`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReportFile {
    pub name: String,
    pub size: u64,
    pub modified_ms: u64,
}

/// Pure rotation policy (mirrors Mac `DiagnosticsLog.rotationVictims`):
/// keeps the newest `max_files` files and at most `max_bytes` total; the newest file is always
/// kept even if it alone exceeds `max_bytes`. Returns files to delete.
pub fn rotation_victims(files: &[ReportFile], max_files: usize, max_bytes: u64) -> Vec<ReportFile> {
    let mut sorted = files.to_vec();
    sorted.sort_by(|a, b| b.modified_ms.cmp(&a.modified_ms).then_with(|| b.name.cmp(&a.name)));
    let mut kept = 0usize;
    let mut bytes = 0u64;
    let mut victims = Vec::new();
    for f in sorted {
        if kept == 0 || (kept < max_files && bytes.saturating_add(f.size) <= max_bytes) {
            kept += 1;
            bytes = bytes.saturating_add(f.size);
        } else {
            victims.push(f);
        }
    }
    victims
}

/// Common fields included in every JSON diagnostic report.
pub fn base_report(
    kind: &str,
    process_name: &str,
    pid: u32,
    ts: UtcTimestamp,
) -> serde_json::Map<String, serde_json::Value> {
    let mut m = serde_json::Map::new();
    m.insert("kind".into(), serde_json::Value::String(kind.to_string()));
    m.insert("time".into(), serde_json::Value::String(ts.iso_utc()));
    m.insert("appVersion".into(), serde_json::Value::String(crate::VERSION.to_string()));
    m.insert("process".into(), serde_json::Value::String(process_name.to_string()));
    m.insert("pid".into(), serde_json::Value::from(pid));
    m
}

/// Replacement for the user-name directory of profile paths in diagnostic reports.
pub const REDACTED_USER: &str = "<user>";

/// Replaces the user-name segment of Windows profile paths (`C:\Users\<name>\…`) with
/// [`REDACTED_USER`]. Matches any drive or prefix (`\\?\C:`, UNC, none), `\` or `/`
/// separators and runs of them (escaped `\\` in Debug output), case-insensitively. The name
/// ends at the next separator, quote, control character or other character that cannot occur in
/// a path, so names with spaces are covered too.
pub fn redact_user_paths(s: &str) -> String {
    let bytes = s.as_bytes();
    let is_sep = |b: u8| b == b'\\' || b == b'/';
    let name_end = |c: char| {
        c == '\\'
            || c == '/'
            || c.is_control()
            || matches!(c, '"' | '\'' | '<' | '>' | '|' | ':' | '*' | '?' | '`')
    };
    let mut out = String::with_capacity(s.len());
    let mut copied = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let is_users = is_sep(bytes[i])
            && bytes.len() > i + 6
            && bytes[i + 1..i + 6].eq_ignore_ascii_case(b"users")
            && is_sep(bytes[i + 6]);
        if !is_users {
            i += 1;
            continue;
        }
        // Skip the separator run after `Users`; all ASCII, so `j` is a char boundary.
        let mut j = i + 6;
        while j < bytes.len() && is_sep(bytes[j]) {
            j += 1;
        }
        let name_len = s[j..].find(name_end).unwrap_or(s.len() - j);
        if name_len > 0 {
            out.push_str(&s[copied..j]);
            out.push_str(REDACTED_USER);
            copied = j + name_len;
        }
        i = j + name_len;
    }
    out.push_str(&s[copied..]);
    out
}

fn match_segment_ci(s: &str, seg: &str) -> Option<usize> {
    let mut si = s.char_indices();
    for nc in seg.chars() {
        let (_, sc) = si.next()?;
        if !sc.to_lowercase().eq(nc.to_lowercase()) {
            return None;
        }
    }
    Some(si.next().map_or(s.len(), |(idx, _)| idx))
}

fn redact_profile_prefix(s: &str, profile: &str) -> String {
    let trimmed = profile.trim().trim_end_matches(['\\', '/']);
    let leading_sep = trimmed.starts_with(['\\', '/']);
    let segments: Vec<&str> = trimmed.split(['\\', '/']).filter(|seg| !seg.is_empty()).collect();
    if segments.len() < 2 || segments.last() == Some(&REDACTED_USER) {
        return s.to_string();
    }
    let is_boundary_after = |rest: &str| match rest.chars().next() {
        None => true,
        Some(c) => {
            c == '\\'
                || c == '/'
                || c.is_whitespace()
                || c.is_control()
                || matches!(
                    c,
                    '"' | '\'' | '<' | '>' | '|' | ':' | '*' | '?' | '`' | ';' | ',' | ')' | ']' | '}'
                )
        }
    };

    let mut out = String::with_capacity(s.len());
    let mut copied = 0usize;
    let mut i = 0usize;
    while i < s.len() {
        let ch = match s[i..].chars().next() {
            Some(c) => c,
            None => break,
        };
        let prev_is_alnum = s[..i].chars().next_back().is_some_and(char::is_alphanumeric);
        let mut matched = None;
        if leading_sep || !prev_is_alnum {
            let mut pos = i;
            let mut ok = true;
            if leading_sep {
                let start = pos;
                while s.as_bytes().get(pos).is_some_and(|&b| b == b'\\' || b == b'/') {
                    pos += 1;
                }
                if pos == start {
                    ok = false;
                }
            }
            let mut leaf_start = pos;
            if ok {
                for (k, seg) in segments.iter().enumerate() {
                    if k > 0 {
                        let sep_start = pos;
                        while s.as_bytes().get(pos).is_some_and(|&b| b == b'\\' || b == b'/') {
                            pos += 1;
                        }
                        if pos == sep_start {
                            ok = false;
                            break;
                        }
                    }
                    if k + 1 == segments.len() {
                        leaf_start = pos;
                    }
                    match match_segment_ci(&s[pos..], seg) {
                        Some(adv) => pos += adv,
                        None => {
                            ok = false;
                            break;
                        }
                    }
                }
            }
            if ok && is_boundary_after(&s[pos..]) {
                matched = Some((leaf_start, pos));
            }
        }
        if let Some((leaf_start, end)) = matched {
            out.push_str(&s[copied..leaf_start]);
            out.push_str(REDACTED_USER);
            copied = end;
            i = end;
        } else {
            i += ch.len_utf8();
        }
    }
    out.push_str(&s[copied..]);
    out
}

/// Redacts both any explicit `USERPROFILE`-style path (including custom profile locations outside
/// `\Users\`, e.g. `D:\Profiles\<name>` or `C:\Documents and Settings\<name>`) and any generic
/// `\Users\<name>` path.
pub fn redact_user_paths_with_profile(s: &str, user_profile: Option<&str>) -> String {
    match user_profile {
        Some(p) if !p.trim().is_empty() => redact_user_paths(&redact_profile_prefix(s, p)),
        _ => redact_user_paths(s),
    }
}

/// JSON diagnostic report writer with atomic write and automatic rotation (30 files / 5 MB).
#[derive(Clone, Debug)]
pub struct ReportWriter {
    dir: PathBuf,
    max_files: usize,
    max_bytes: u64,
}

impl ReportWriter {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into(), max_files: MAX_REPORT_FILES, max_bytes: MAX_REPORT_BYTES }
    }

    pub fn with_limits(dir: impl Into<PathBuf>, max_files: usize, max_bytes: u64) -> Self {
        Self { dir: dir.into(), max_files: max_files.max(1), max_bytes }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Writes `value` as pretty JSON to `<kind>-<UTC basic>.json` (appending `-1..99` on
    /// collision), then rotates old reports.
    pub fn write_json(&self, kind: &str, value: &serde_json::Value, ts: UtcTimestamp) -> io::Result<PathBuf> {
        fs::create_dir_all(&self.dir)?;
        let stem = report_file_stem(kind, ts);
        let mut path = self.dir.join(format!("{stem}.json"));
        let mut n = 1u32;
        while path.exists() && n < 100 {
            path = self.dir.join(format!("{stem}-{n}.json"));
            n += 1;
        }
        let bytes = serde_json::to_vec_pretty(value)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
        let tmp = self.dir.join(format!(".{stem}-{}.tmp", std::process::id()));
        if fs::write(&tmp, &bytes).is_ok() && fs::rename(&tmp, &path).is_ok() {
            // Atomic replacement succeeded.
        } else {
            let _ = fs::remove_file(&tmp);
            fs::write(&path, &bytes)?;
        }
        self.rotate();
        Ok(path)
    }

    /// Removes excess `.json` reports according to `max_files` and `max_bytes`.
    pub fn rotate(&self) -> usize {
        let Ok(rd) = fs::read_dir(&self.dir) else { return 0 };
        let mut files = Vec::new();
        for entry in rd.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("json")) {
                continue;
            }
            let Some(name) = path.file_name().and_then(|s| s.to_str()).map(String::from) else {
                continue;
            };
            let Ok(meta) = entry.metadata() else { continue };
            let modified_ms = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
                .unwrap_or(0);
            files.push(ReportFile { name, size: meta.len(), modified_ms });
        }
        let victims = rotation_victims(&files, self.max_files, self.max_bytes);
        let mut removed = 0;
        for v in victims {
            if fs::remove_file(self.dir.join(&v.name)).is_ok() {
                removed += 1;
            }
        }
        removed
    }

    /// Counts `.json` diagnostic report files currently present in `self.dir`.
    pub fn count_reports(&self) -> usize {
        let Ok(rd) = fs::read_dir(&self.dir) else { return 0 };
        rd.flatten()
            .filter(|e| {
                let p = e.path();
                p.is_file() && p.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
            })
            .count()
    }

    /// Writes a structured `panic-*.json` report and rotates old reports.
    #[allow(clippy::too_many_arguments)]
    pub fn write_panic_report(
        &self,
        process_name: &str,
        pid: u32,
        message: &str,
        location: Option<&str>,
        thread_name: &str,
        backtrace: Option<&str>,
        ts: UtcTimestamp,
    ) -> io::Result<PathBuf> {
        // Payloads, source locations (dependency paths under the build user's profile) and
        // backtraces can contain `C:\Users\<name>`; reports never keep the user name.
        let mut obj = base_report("panic", process_name, pid, ts);
        obj.insert("message".into(), serde_json::Value::String(redact_user_paths(message)));
        if let Some(loc) = location {
            obj.insert("location".into(), serde_json::Value::String(redact_user_paths(loc)));
        }
        obj.insert("thread".into(), serde_json::Value::String(redact_user_paths(thread_name)));
        if let Some(bt) = backtrace {
            obj.insert("backtrace".into(), serde_json::Value::String(redact_user_paths(bt)));
        }
        self.write_json("panic", &serde_json::Value::Object(obj), ts)
    }

    /// Writes a structured `hang-*.json` report and rotates old reports.
    #[allow(clippy::too_many_arguments)]
    pub fn write_hang_report(
        &self,
        process_name: &str,
        pid: u32,
        phase: &str,
        duration_secs: f64,
        last_msg: u32,
        last_wparam: usize,
        last_timer_id: Option<u64>,
        ts: UtcTimestamp,
    ) -> io::Result<PathBuf> {
        let mut obj = base_report("hang", process_name, pid, ts);
        obj.insert("phase".into(), serde_json::Value::String(phase.to_string()));
        let dur_key = if phase == "started" { "durationSoFar" } else { "duration" };
        obj.insert(dur_key.into(), serde_json::Value::from(round3(duration_secs)));
        obj.insert("lastMessageHex".into(), serde_json::Value::String(format!("0x{last_msg:04X}")));
        if let Some(name) = win32_message_name(last_msg) {
            obj.insert("lastMessage".into(), serde_json::Value::String(name.to_string()));
        }
        obj.insert("lastWparam".into(), serde_json::Value::String(format!("0x{last_wparam:X}")));
        if let Some(tid) = last_timer_id {
            obj.insert("lastTimerId".into(), serde_json::Value::from(tid));
        }
        self.write_json("hang", &serde_json::Value::Object(obj), ts)
    }
}

// ---------------------------------------------------------------------------
// HangDetectorPolicy (ported 1:1 from Mac HangDetectorPolicy.swift)
// ---------------------------------------------------------------------------

/// A completed UI-thread busy interval in monotonic seconds (excluding sleep).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BusyInterval {
    pub start_secs: f64,
    pub end_secs: f64,
}

impl BusyInterval {
    pub fn new(start_secs: f64, end_secs: f64) -> Self {
        Self { start_secs, end_secs }
    }

    pub fn duration(self) -> f64 {
        self.end_secs - self.start_secs
    }
}

/// Output actions emitted by [`HangDetectorPolicy::evaluate`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum HangAction {
    /// UI thread has been busy longer than the threshold (emitted once per busy period).
    /// `sample` indicates whether the rate-limited detailed capture budget is available.
    HangStarted { duration_secs: f64, sample: bool },
    /// A hang ended (or a hang shorter than one check interval completed between checks).
    HangEnded { duration_secs: f64 },
}

/// Pure hang-detection state machine ported from Mac `HangDetectorPolicy.swift`.
///
/// Times are monotonic seconds that pause while the PC sleeps (`QueryUnbiasedInterruptTime`),
/// so sleep is never reported as a hang.
#[derive(Clone, Debug, PartialEq)]
pub struct HangDetectorPolicy {
    /// Busy longer than this is a hang (default 2 s).
    pub threshold_secs: f64,
    /// Minimum seconds between detailed samples (default 30 min).
    pub sample_cooldown_secs: f64,
    reported_start: Option<f64>,
    handled_completed_start: Option<f64>,
    last_sample_at: Option<f64>,
}

impl Default for HangDetectorPolicy {
    fn default() -> Self {
        Self::new(2.0, 30.0 * 60.0)
    }
}

impl HangDetectorPolicy {
    pub fn new(threshold_secs: f64, sample_cooldown_secs: f64) -> Self {
        let threshold = if threshold_secs.is_finite() && threshold_secs > 0.0 { threshold_secs } else { 2.0 };
        let cooldown = if sample_cooldown_secs.is_finite() && sample_cooldown_secs >= 0.0 {
            sample_cooldown_secs
        } else {
            30.0 * 60.0
        };
        Self {
            threshold_secs: threshold,
            sample_cooldown_secs: cooldown,
            reported_start: None,
            handled_completed_start: None,
            last_sample_at: None,
        }
    }

    pub fn reported_start(&self) -> Option<f64> {
        self.reported_start
    }

    pub fn is_hang_open(&self) -> bool {
        self.reported_start.is_some()
    }

    /// Evaluates one check tick. Returns the actions to record, in order.
    pub fn evaluate(
        &mut self,
        busy_since: Option<f64>,
        last_completed: Option<BusyInterval>,
        now_secs: f64,
    ) -> Vec<HangAction> {
        if !now_secs.is_finite() {
            return Vec::new();
        }
        let busy = busy_since.filter(|v| v.is_finite());
        let mut actions = Vec::new();

        // 1. A reported hang is over once UI is idle or busy with a newer period.
        if let Some(r) = self.reported_start {
            if busy != Some(r) {
                let duration = match last_completed {
                    Some(c) if c.start_secs == r && c.end_secs.is_finite() => c.duration(),
                    _ => now_secs - r,
                };
                actions.push(HangAction::HangEnded { duration_secs: duration.max(0.0) });
                self.reported_start = None;
                self.handled_completed_start = Some(r);
            }
        }

        // 2. A hang that started and ended between two checks: report it after the fact.
        if let Some(c) = last_completed {
            if c.start_secs.is_finite()
                && c.end_secs.is_finite()
                && self.handled_completed_start != Some(c.start_secs)
                && self.reported_start != Some(c.start_secs)
            {
                self.handled_completed_start = Some(c.start_secs);
                if c.duration() > self.threshold_secs {
                    actions.push(HangAction::HangEnded { duration_secs: c.duration() });
                }
            }
        }

        // 3. UI busy past the threshold right now: report once per busy period.
        if let Some(b) = busy {
            if self.reported_start != Some(b) && now_secs - b > self.threshold_secs {
                let sample = match self.last_sample_at {
                    Some(last) => now_secs - last >= self.sample_cooldown_secs || now_secs < last,
                    None => true,
                };
                if sample {
                    self.last_sample_at = Some(now_secs);
                }
                actions.push(HangAction::HangStarted { duration_secs: now_secs - b, sample });
                self.reported_start = Some(b);
            }
        }

        actions
    }
}

/// What the hang checker thread does after an evaluation ([`hang_check_wait`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum HangCheckWait {
    /// Sleep this many seconds (or until stopped), then evaluate again.
    After(f64),
    /// Nothing to watch: sleep until the UI thread starts a message (it wakes the checker).
    UntilActivity,
}

/// Default hang threshold in milliseconds (mirrors `HangDetectorPolicy::default()` = 2.0 s).
pub const HANG_THRESHOLD_MS: u64 = 2_000;
/// Check interval while a hang is open (Mac: 1 s).
pub const HANG_CHECK_INTERVAL_SECS: f64 = 1.0;
/// Margin past the threshold, so the check after the wait sees `now - busy > threshold`.
pub const HANG_CHECK_MARGIN_SECS: f64 = 0.05;
/// Shortest wait, so a clock quirk can never make the checker spin.
pub const HANG_CHECK_MIN_WAIT_SECS: f64 = 0.01;

/// Delay (ms) before the kernel waitable timer wakes the checker thread when a UI message starts.
pub fn hang_timer_arm_ms(policy: &HangDetectorPolicy) -> u64 {
    ((policy.threshold_secs + HANG_CHECK_MARGIN_SECS) * 1_000.0).ceil().max(1.0) as u64
}

/// When the hang checker must look again, after `policy.evaluate(busy_since, …, now_secs)`.
///
/// - A hang is open: every [`HANG_CHECK_INTERVAL_SECS`], to see it end.
/// - The UI thread is busy: exactly when that message would cross the threshold.
/// - Idle (`busy_since` is `None` and no hang is open): [`HangCheckWait::UntilActivity`]: park
///   with no timeout so the checker thread never wakes while the UI thread is idle (the UI
///   thread's one-shot waitable timer only fires if a message actually stays busy past the
///   threshold).
pub fn hang_check_wait(policy: &HangDetectorPolicy, busy_since: Option<f64>, now_secs: f64) -> HangCheckWait {
    if policy.is_hang_open() {
        return HangCheckWait::After(HANG_CHECK_INTERVAL_SECS);
    }
    if let Some(b) = busy_since.filter(|b| b.is_finite()) {
        let longest = policy.threshold_secs + HANG_CHECK_MARGIN_SECS;
        let until_threshold = b + longest - now_secs;
        let wait = if until_threshold.is_finite() { until_threshold } else { HANG_CHECK_INTERVAL_SECS };
        return HangCheckWait::After(wait.clamp(HANG_CHECK_MIN_WAIT_SECS, longest));
    }
    HangCheckWait::UntilActivity
}

/// Human-readable Win32 message name for common tray messages recorded in `hang-*.json`.
pub fn win32_message_name(msg: u32) -> Option<&'static str> {
    match msg {
        0x0002 => Some("WM_DESTROY"),
        0x000F => Some("WM_PAINT"),
        0x0010 => Some("WM_CLOSE"),
        0x001A => Some("WM_SETTINGCHANGE"),
        0x004A => Some("WM_COPYDATA"),
        0x007E => Some("WM_DISPLAYCHANGE"),
        0x0113 => Some("WM_TIMER"),
        0x0218 => Some("WM_POWERBROADCAST"),
        0x02B1 => Some("WM_WTSSESSION_CHANGE"),
        0x02E0 => Some("WM_DPICHANGED"),
        0x0312 => Some("WM_HOTKEY"),
        0x8001 => Some("WM_NB_MOVESIZE"),
        0x8002 => Some("WM_NB_POINTER"),
        0x8003 => Some("WM_NB_PONG"),
        0x8004 => Some("WM_NB_LL_STATUS"),
        0x8005 => Some("WM_NB_TRAY"),
        0x8006 => Some("WM_NB_OPEN_SETTINGS"),
        0x800B => Some("WM_NB_FOREGROUND"),
        0x800C => Some("WM_NB_FLYOUT_CLOSED"),
        0x800D => Some("WM_NB_UNDO_DUO"),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// WER (Windows Error Reporting) ReportArchive parsing & deduplication
// ---------------------------------------------------------------------------

/// Persisted state so WER archives are imported at most once.
///
/// It remembers every matching archive folder that still exists. There is no fixed cap (a cap
/// forgot folders that were still on disk, and they were then harvested again); instead
/// [`Self::forget_missing`] drops names whose folder Windows has deleted, so the list is never
/// longer than the matching folders in `ReportArchive` (which WER itself limits).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WerHarvestState {
    #[serde(default)]
    pub harvested: Vec<String>,
}

impl WerHarvestState {
    pub fn already_harvested(&self, folder_name: &str) -> bool {
        self.harvested.iter().any(|n| n.eq_ignore_ascii_case(folder_name))
    }

    pub fn mark_harvested(&mut self, folder_name: String) {
        if !self.already_harvested(&folder_name) {
            self.harvested.push(folder_name);
        }
    }

    /// Forgets folders that are no longer in the archive. `present` must be the complete list of
    /// matching folder names from one directory listing. Returns true if anything was removed.
    pub fn forget_missing(&mut self, present: &[String]) -> bool {
        let before = self.harvested.len();
        self.harvested.retain(|n| present.iter().any(|p| p.eq_ignore_ascii_case(n)));
        self.harvested.len() != before
    }
}

/// Fast directory-name pre-filter for `%LOCALAPPDATA%\Microsoft\Windows\WER\ReportArchive`.
/// Windows WER truncates exe names in folder names (e.g. `AppCrash_newborg-win-util_...`),
/// so matching `"newborg"` case-insensitively avoids opening unrelated apps' `Report.wer` files.
pub fn wer_dir_might_match(dir_name: &str) -> bool {
    dir_name.to_ascii_lowercase().contains("newborg")
}

/// Decodes a `Report.wer` file (Windows writes UTF-16LE with BOM, though UTF-8 is also supported).
pub fn decode_wer_bytes(raw: &[u8]) -> String {
    if raw.len() >= 2 && raw[0] == 0xFF && raw[1] == 0xFE {
        let units: Vec<u16> = raw[2..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        return String::from_utf16_lossy(&units);
    }
    if raw.len() >= 2 && raw[0] == 0xFE && raw[1] == 0xFF {
        let units: Vec<u16> = raw[2..].chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
        return String::from_utf16_lossy(&units);
    }
    if raw.len() >= 3 && raw[0] == 0xEF && raw[1] == 0xBB && raw[2] == 0xBF {
        return String::from_utf8_lossy(&raw[3..]).into_owned();
    }
    // Heuristic for BOM-less UTF-16LE: even length and many zero odd bytes in ASCII range.
    if raw.len() >= 4 && raw.len() % 2 == 0 {
        let sample = &raw[..raw.len().min(64)];
        let zeros = sample.iter().skip(1).step_by(2).filter(|&&b| b == 0).count();
        if zeros >= sample.len() / 4 {
            let units: Vec<u16> = raw.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            return String::from_utf16_lossy(&units);
        }
    }
    String::from_utf8_lossy(raw).into_owned()
}

/// Parsed fields from a `Report.wer` file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WerSummary {
    pub app_name: Option<String>,
    pub app_path: Option<String>,
    pub event_type: Option<String>,
    pub report_id: Option<String>,
    pub matches_our_exe: bool,
}

/// Parses key=value lines from `Report.wer` and checks whether the report belongs to one of
/// [`OUR_EXE_NAMES`].
pub fn parse_wer_summary(text: &str) -> WerSummary {
    let mut out = WerSummary::default();
    let mut sig0_val: Option<String> = None;
    for raw_line in text.lines() {
        let line = raw_line.trim_matches(|c: char| c.is_whitespace() || c == '\0');
        let Some((k, v)) = line.split_once('=') else { continue };
        let k = k.trim();
        let v = v.trim();
        if k.eq_ignore_ascii_case("AppName") {
            out.app_name = Some(v.to_string());
        } else if k.eq_ignore_ascii_case("AppPath") {
            out.app_path = Some(v.to_string());
        } else if k.eq_ignore_ascii_case("EventType") {
            out.event_type = Some(v.to_string());
        } else if k.eq_ignore_ascii_case("ReportIdentifier") {
            out.report_id = Some(v.to_string());
        } else if k.eq_ignore_ascii_case("Sig[0].Value") {
            sig0_val = Some(v.to_string());
        }
    }
    let exe_match = |candidate: &str| {
        let base = candidate.rsplit(['\\', '/']).next().unwrap_or(candidate);
        OUR_EXE_NAMES.iter().any(|our| base.eq_ignore_ascii_case(our))
    };
    out.matches_our_exe = out.app_name.as_deref().is_some_and(exe_match)
        || out.app_path.as_deref().is_some_and(exe_match)
        || sig0_val.as_deref().is_some_and(exe_match);
    out
}

/// Top-level `Report.wer` keys copied into harvested reports (camelCase output key). Everything
/// else (UI strings, `AppPath`, `LoadedModule[n]`, `State[n]`, `OsInfo[n]`, consent and upload
/// details, …) can contain user paths or window text and is dropped.
const WER_ALLOWED_KEYS: [(&str, &str); 8] = [
    ("EventType", "eventType"),
    ("EventTime", "eventTime"),
    ("ReportType", "reportType"),
    ("ReportIdentifier", "reportIdentifier"),
    ("IsFatal", "isFatal"),
    ("FriendlyEventName", "friendlyEventName"),
    ("AppName", "appName"),
    ("TargetAppVer", "targetAppVersion"),
];

/// Longest value kept from a `Report.wer` field.
const WER_MAX_VALUE_CHARS: usize = 200;

/// Reduces one `Report.wer` value to something safe to keep: user paths redacted, a Windows path
/// (anything with `\`) reduced to its file name, and the length capped. Values without `\` are
/// kept whole (e.g. `TargetAppVer=2026//12//08:10:00:00!0!app.exe` uses `//` as a separator).
pub fn sanitize_wer_value(v: &str) -> String {
    let redacted = redact_user_paths(v.trim());
    let base = if redacted.contains('\\') {
        redacted.rsplit(['\\', '/']).next().unwrap_or(&redacted)
    } else {
        &redacted
    };
    base.chars().take(WER_MAX_VALUE_CHARS).collect()
}

/// Allowlisted facts from a `Report.wer` (the harvested report stores only these, never the raw
/// file): the keys in [`WER_ALLOWED_KEYS`], the problem signature `Sig[n]` name/value pairs
/// (application and fault module names and versions, exception code and offset; values reduced
/// to file names), and the OS version from `DynamicSig[n]`.
pub fn wer_report_facts(text: &str) -> serde_json::Value {
    use std::collections::BTreeMap;
    let mut out = serde_json::Map::new();
    // Sig index -> (name, value); BTreeMap keeps signature order.
    let mut sig: BTreeMap<u32, (Option<String>, Option<String>)> = BTreeMap::new();
    let mut dyn_sig: BTreeMap<u32, (Option<String>, Option<String>)> = BTreeMap::new();
    for raw_line in text.lines() {
        let line = raw_line.trim_matches(|c: char| c.is_whitespace() || c == '\0');
        let Some((k, v)) = line.split_once('=') else { continue };
        let k = k.trim();
        if let Some((_, out_key)) = WER_ALLOWED_KEYS.iter().find(|(wer, _)| k.eq_ignore_ascii_case(wer)) {
            out.insert((*out_key).into(), serde_json::Value::String(sanitize_wer_value(v)));
            continue;
        }
        let indexed = |prefix: &str| -> Option<(u32, bool)> {
            let rest = k
                .get(..prefix.len())
                .filter(|p| p.eq_ignore_ascii_case(prefix))
                .map(|_| &k[prefix.len()..])?;
            let (idx, field) = rest.split_once("].")?;
            let idx = idx.parse::<u32>().ok().filter(|&i| i < 32)?;
            if field.eq_ignore_ascii_case("Name") {
                Some((idx, true))
            } else if field.eq_ignore_ascii_case("Value") {
                Some((idx, false))
            } else {
                None
            }
        };
        let (map, hit) = if let Some(hit) = indexed("Sig[") {
            (&mut sig, hit)
        } else if let Some(hit) = indexed("DynamicSig[") {
            (&mut dyn_sig, hit)
        } else {
            continue;
        };
        let entry = map.entry(hit.0).or_default();
        let value = Some(sanitize_wer_value(v));
        if hit.1 {
            entry.0 = value;
        } else {
            entry.1 = value;
        }
    }
    let signature: Vec<serde_json::Value> = sig
        .into_values()
        .filter_map(|(name, value)| {
            let (name, value) = (name?, value?);
            Some(serde_json::json!({ "name": name, "value": value }))
        })
        .collect();
    if !signature.is_empty() {
        out.insert("signature".into(), serde_json::Value::Array(signature));
    }
    let os = dyn_sig
        .into_values()
        .find_map(|(name, value)| name.filter(|n| n.eq_ignore_ascii_case("OS Version")).and(value));
    if let Some(os) = os {
        out.insert("osVersion".into(), serde_json::Value::String(os));
    }
    serde_json::Value::Object(out)
}

/// Maps a WER `EventType` to our diagnostic report kind (`"system-hang"` or `"crash"`).
pub fn wer_report_kind(event_type: Option<&str>) -> &'static str {
    if event_type.is_some_and(|e| e.to_ascii_lowercase().contains("hang")) {
        "system-hang"
    } else {
        "crash"
    }
}

/// Harvests new WER `Report.wer` files belonging to Newborg from `wer_archive_dir` into
/// `reports_dir`, persisting deduplication state in `state_dir/wer-harvest-state.json`.
/// Returns the number of newly harvested reports.
pub fn harvest_wer_reports(wer_archive_dir: &Path, reports_dir: &Path, state_dir: &Path) -> usize {
    let Ok(rd) = fs::read_dir(wer_archive_dir) else { return 0 };
    let state_path = state_dir.join(WER_STATE_FILE);
    let mut state: WerHarvestState =
        fs::read(&state_path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();

    let mut candidates: Vec<(String, PathBuf, u64)> = Vec::new();
    let mut present: Vec<String> = Vec::new();
    let mut listing_complete = true;
    for entry in rd {
        let Ok(entry) = entry else {
            listing_complete = false;
            continue;
        };
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()).map(String::from) else {
            continue;
        };
        if !wer_dir_might_match(&name) || !path.is_dir() {
            continue;
        }
        present.push(name.clone());
        if state.already_harvested(&name) {
            continue;
        }
        let wer_path = path.join("Report.wer");
        let Ok(meta) = fs::metadata(&wer_path) else { continue };
        if !meta.is_file() {
            continue;
        }
        let mtime_ms = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| u64::try_from(d.as_millis()).unwrap_or(0))
            .unwrap_or(0);
        candidates.push((name, wer_path, mtime_ms));
    }
    candidates.sort_by_key(|(_, _, ms)| *ms);

    let writer = ReportWriter::new(reports_dir);
    let mut harvested = 0usize;
    // Only prune after a clean listing, so a transient read error never forgets a folder that
    // is still there (it would be harvested again).
    let mut state_dirty = listing_complete && state.forget_missing(&present);

    for (folder, wer_path, mtime_ms) in candidates {
        let Ok(mut file) = fs::File::open(&wer_path) else { continue };
        let mut buf = Vec::new();
        use std::io::Read;
        if file.by_ref().take(WER_MAX_REPORT_BYTES as u64).read_to_end(&mut buf).is_err() {
            continue;
        }
        let text = decode_wer_bytes(&buf);
        let summary = parse_wer_summary(&text);
        state.mark_harvested(folder.clone());
        state_dirty = true;
        if !summary.matches_our_exe {
            continue;
        }
        let kind = wer_report_kind(summary.event_type.as_deref());
        let ts = UtcTimestamp::from_unix_millis(i64::try_from(mtime_ms).unwrap_or(0));
        let process = summary.app_name.as_deref().map(sanitize_wer_value);
        let mut obj = base_report(kind, process.as_deref().unwrap_or("newborg-win-utils.exe"), 0, ts);
        obj.insert(
            "source".into(),
            serde_json::Value::String(format!(
                "WER/ReportArchive/{}/Report.wer",
                sanitize_wer_value(&folder)
            )),
        );
        if let Some(et) = summary.event_type {
            obj.insert("eventType".into(), serde_json::Value::String(sanitize_wer_value(&et)));
        }
        if let Some(rid) = summary.report_id {
            obj.insert("reportIdentifier".into(), serde_json::Value::String(sanitize_wer_value(&rid)));
        }
        // Only allowlisted facts; the raw Report.wer (UI text, module paths) is never copied.
        obj.insert("wer".into(), wer_report_facts(&text));
        if writer.write_json(kind, &serde_json::Value::Object(obj), ts).is_ok() {
            harvested += 1;
        }
    }

    if state_dirty {
        let _ = fs::create_dir_all(state_dir);
        if let Ok(bytes) = serde_json::to_vec_pretty(&state) {
            let _ = fs::write(&state_path, bytes);
        }
    }
    harvested
}

// ---------------------------------------------------------------------------
// Developer CLI pure helpers (--perf-probe, --simulate-hang, --dump-windows)
// ---------------------------------------------------------------------------

/// Raw process counters from `GetProcessTimes` + `GetProcessMemoryInfo` + `GetProcessHandleCount`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PerfSample {
    /// Kernel CPU time in 100-nanosecond ticks.
    pub kernel_100ns: u64,
    /// User CPU time in 100-nanosecond ticks.
    pub user_100ns: u64,
    pub working_set_bytes: u64,
    pub private_bytes: u64,
    pub pagefile_bytes: u64,
    pub handle_count: u32,
}

/// JSON output of `newborg-win-utils.exe --perf-probe [seconds]`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PerfProbeReport {
    pub build: String,
    pub pid: u32,
    pub window_seconds: f64,
    pub elapsed_seconds: f64,
    pub cpu_ms: f64,
    pub kernel_ms: f64,
    pub user_ms: f64,
    pub cpu_percent: f64,
    pub working_set_bytes: u64,
    pub working_set_mb: f64,
    pub private_bytes: u64,
    pub private_mb: f64,
    pub handle_count: u32,
}

fn round3(v: f64) -> f64 {
    (v * 1_000.0).round() / 1_000.0
}

/// Computes a [`PerfProbeReport`] from two [`PerfSample`] snapshots separated by `elapsed_secs`.
pub fn compute_perf_report(
    pid: u32,
    start: PerfSample,
    end: PerfSample,
    elapsed_secs: f64,
    window_secs: f64,
) -> PerfProbeReport {
    let dk_100ns = end.kernel_100ns.saturating_sub(start.kernel_100ns);
    let du_100ns = end.user_100ns.saturating_sub(start.user_100ns);
    let kernel_ms = dk_100ns as f64 / 10_000.0;
    let user_ms = du_100ns as f64 / 10_000.0;
    let cpu_ms = kernel_ms + user_ms;
    let cpu_percent = if elapsed_secs.is_finite() && elapsed_secs > 0.0 {
        (cpu_ms / 1_000.0) / elapsed_secs * 100.0
    } else {
        0.0
    };
    const MIB: f64 = 1_048_576.0;
    PerfProbeReport {
        build: crate::BUILD_COMMIT.to_string(),
        pid,
        window_seconds: round3(window_secs),
        elapsed_seconds: round3(elapsed_secs),
        cpu_ms: round3(cpu_ms),
        kernel_ms: round3(kernel_ms),
        user_ms: round3(user_ms),
        cpu_percent: round3(cpu_percent),
        working_set_bytes: end.working_set_bytes,
        working_set_mb: round3(end.working_set_bytes as f64 / MIB),
        private_bytes: end.private_bytes,
        private_mb: round3(end.private_bytes as f64 / MIB),
        handle_count: end.handle_count,
    }
}

/// Returns true when `--caps2ctrl status` was requested on the command line (#54).
pub fn is_caps2ctrl_status_arg(args: &[String]) -> bool {
    let Some(pos) = args.iter().position(|a| a == HELPER_FLAG) else {
        return false;
    };
    matches!(args.get(pos + 1).map(String::as_str), Some("status"))
}

/// Formats `CAPS2CTRL_ENTRY` / `CAPS2CTRL_STATUS` lines mirroring Mac `Caps2CtrlCLI.swift` (#54).
/// Returns `(lines, exit_code)` where exit_code is `0` on valid registry data, `2` on malformed.
pub fn format_caps2ctrl_status(raw: Option<&[u8]>, registry_path: &str) -> (Vec<String>, i32) {
    let entries = match raw {
        None => Vec::new(),
        Some(bytes) => match parse_scancode_map(bytes) {
            Ok(v) => v,
            Err(e) => {
                return (
                    vec![format!(
                        "CAPS2CTRL_STATUS on=false state=unrecognised entries=0 isOn=false path={registry_path:?} error={e:?}"
                    )],
                    2,
                );
            }
        },
    };
    let mut lines = Vec::with_capacity(entries.len() + 1);
    for &entry in &entries {
        lines.push(format!(
            "CAPS2CTRL_ENTRY {} physical=0x{:04X} produced=0x{:04X}",
            format_entry(entry),
            entry_physical_key(entry),
            entry_produced(entry),
        ));
    }
    let st = caps2ctrl_state(&entries);
    let status_line = match st {
        Caps2CtrlState::On => format!(
            "CAPS2CTRL_STATUS on=true state=on entries={} isOn=true path={registry_path:?}",
            entries.len()
        ),
        Caps2CtrlState::Off => format!(
            "CAPS2CTRL_STATUS on=false state=off entries={} isOn=false path={registry_path:?}",
            entries.len()
        ),
        Caps2CtrlState::CapsMappedElsewhere(e) => format!(
            "CAPS2CTRL_STATUS on=false state=elsewhere entries={} isOn=false capsEntry={} path={registry_path:?}",
            entries.len(),
            format_entry(e)
        ),
    };
    lines.push(status_line);
    (lines, 0)
}

/// Parses `--perf-probe [seconds]`, returning `Some(window_secs)` when the flag is present.
pub fn parse_perf_probe_arg(args: &[String]) -> Option<f64> {
    let pos = args.iter().position(|a| a == "--perf-probe")?;
    let secs = args
        .get(pos + 1)
        .filter(|s| !s.starts_with("--"))
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v >= 0.0)
        .unwrap_or(DEFAULT_PERF_PROBE_SECS);
    Some(secs.clamp(0.0, 600.0))
}

/// Parses `--simulate-hang <seconds>`, returning `Some(millis)` clamped to `[100, 30_000]`.
pub fn parse_simulate_hang_arg(args: &[String]) -> Option<u32> {
    let pos = args.iter().position(|a| a == "--simulate-hang")?;
    let secs = args
        .get(pos + 1)
        .filter(|s| !s.starts_with("--"))
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(DEFAULT_SIMULATE_HANG_SECS);
    let ms = (secs * 1_000.0).round();
    let ms = if ms.is_finite() && ms >= 0.0 { ms as u64 } else { 3_000 };
    Some(ms.clamp(u64::from(MIN_SIMULATE_HANG_MS), u64::from(MAX_SIMULATE_HANG_MS)) as u32)
}

/// Parses `--dump-windows [path]`, returning `Some(optional_path)` when present.
pub fn parse_dump_windows_arg(args: &[String]) -> Option<Option<PathBuf>> {
    let pos = args.iter().position(|a| a == "--dump-windows")?;
    let path = args.get(pos + 1).filter(|s| !s.is_empty() && !s.starts_with("--")).map(PathBuf::from);
    Some(path)
}

/// One top-level window row captured by `EnumWindows` for `--dump-windows`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowDumpEntry {
    pub hwnd: u64,
    pub pid: u32,
    pub exe: Option<String>,
    pub class: String,
    pub title: String,
    pub visible: bool,
    pub minimized: bool,
    pub maximized: bool,
    pub cloaked: bool,
    pub elevated: bool,
    pub window_rect: Option<PixelRect>,
    pub dwm_frame: Option<PixelRect>,
    pub unsnappable_reason: Option<String>,
}

fn fmt_opt_rect(r: Option<PixelRect>) -> String {
    match r {
        Some(r) => format!("{},{} {}x{}", r.x, r.y, r.width, r.height),
        None => "none".to_string(),
    }
}

/// Formats an `EnumWindows` snapshot into a human-readable diagnostic report (#56).
pub fn format_window_dump(entries: &[WindowDumpEntry], foreground_hwnd: u64, self_elevated: bool) -> String {
    let mut lines = Vec::with_capacity(entries.len() * 2 + 8);
    lines.push(format!("Newborg Win Utils window dump (v{}, build {})", crate::VERSION, crate::BUILD_COMMIT));
    lines.push(format!("self_elevated={self_elevated} foreground=0x{foreground_hwnd:X}"));
    lines.push("======= WINDOWS (z-order) =======".to_string());

    let mut visible_count = 0usize;
    let mut snappable_count = 0usize;
    let mut cloaked_count = 0usize;
    let mut elevated_count = 0usize;

    for e in entries {
        if e.visible {
            visible_count += 1;
        }
        if e.unsnappable_reason.is_none() {
            snappable_count += 1;
        }
        if e.cloaked {
            cloaked_count += 1;
        }
        if e.elevated {
            elevated_count += 1;
        }
        let exe = e.exe.as_deref().unwrap_or("?");
        let snap = match e.unsnappable_reason.as_deref() {
            None => "yes".to_string(),
            Some(reason) => format!("no ({reason})"),
        };
        let clean_title = e.title.replace(['\r', '\n'], " ");
        lines.push(format!(
            "hwnd=0x{:X} pid={} exe={} class={:?} visible={} min={} max={} cloaked={} elevated={} rect=[{}] dwm=[{}] snappable={} title={:?}",
            e.hwnd,
            e.pid,
            exe,
            e.class,
            e.visible,
            e.minimized,
            e.maximized,
            e.cloaked,
            e.elevated,
            fmt_opt_rect(e.window_rect),
            fmt_opt_rect(e.dwm_frame),
            snap,
            clean_title,
        ));
    }

    lines.push("======= SUMMARY =======".to_string());
    lines.push(format!(
        "total={} visible={} snappable={} cloaked={} elevated={}",
        entries.len(),
        visible_count,
        snappable_count,
        cloaked_count,
        elevated_count
    ));
    lines.join("\n") + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_timestamp_formatting() {
        assert_eq!(UtcTimestamp::EPOCH.basic_utc(), "19700101T000000.000Z");
        assert_eq!(UtcTimestamp::EPOCH.iso_utc(), "1970-01-01T00:00:00.000Z");
        // 2026-12-08T17:15:30.456Z
        // Days from 1970-01-01 to 2026-12-08: 20795 days.
        let ms = (20_795i64 * 86_400 + 17 * 3_600 + 15 * 60 + 30) * 1_000 + 456;
        let ts = UtcTimestamp::from_unix_millis(ms);
        assert_eq!(ts.basic_utc(), "20261208T171530.456Z");
        assert_eq!(ts.iso_utc(), "2026-12-08T17:15:30.456Z");
        assert_eq!(UtcTimestamp::from_unix_millis(-1), UtcTimestamp::EPOCH);
    }

    #[test]
    fn report_naming_sanitizes_kind() {
        let ts = UtcTimestamp { year: 2026, month: 12, day: 8, hour: 10, minute: 5, second: 3, millis: 7 };
        assert_eq!(report_file_name("hang", ts), "hang-20261208T100503.007Z.json");
        assert_eq!(report_file_name("system-hang", ts), "system-hang-20261208T100503.007Z.json");
        assert_eq!(report_file_name("../bad:kind", ts), "___bad_kind-20261208T100503.007Z.json");
        assert_eq!(report_file_name("", ts), "report-20261208T100503.007Z.json");
    }

    #[test]
    fn rotation_limits_count_and_bytes_and_keeps_newest() {
        let files: Vec<ReportFile> = (0..5)
            .map(|i| ReportFile {
                name: format!("hang-{i}.json"),
                size: 1_000,
                modified_ms: (i as u64) * 1_000,
            })
            .collect();
        // Keep newest 3 by count.
        let victims = rotation_victims(&files, 3, 100_000);
        let names: Vec<&str> = victims.iter().map(|v| v.name.as_str()).collect();
        assert_eq!(names, vec!["hang-1.json", "hang-0.json"]);

        // Keep newest 2 by bytes (2500 B budget).
        let victims = rotation_victims(&files, 30, 2_500);
        let names: Vec<&str> = victims.iter().map(|v| v.name.as_str()).collect();
        assert_eq!(names, vec!["hang-2.json", "hang-1.json", "hang-0.json"]);

        // Newest alone exceeds max_bytes: still kept, older deleted.
        let big = vec![
            ReportFile { name: "old.json".into(), size: 100, modified_ms: 1 },
            ReportFile { name: "newest.json".into(), size: 10_000, modified_ms: 2 },
        ];
        let victims = rotation_victims(&big, 30, 500);
        assert_eq!(victims.len(), 1);
        assert_eq!(victims[0].name, "old.json");
    }

    #[test]
    fn report_writer_writes_counts_and_rotates() {
        let dir = std::env::temp_dir().join(format!("newborg-diag-{}", uuid::Uuid::new_v4().simple()));
        let writer = ReportWriter::with_limits(&dir, 3, 5 * 1024 * 1024);
        assert_eq!(writer.count_reports(), 0);
        let ts = UtcTimestamp { year: 2026, month: 12, day: 8, hour: 12, minute: 0, second: 0, millis: 0 };
        for i in 0..5u16 {
            let t = UtcTimestamp { millis: i, ..ts };
            let obj = serde_json::Value::Object(base_report("panic", "newborg-win-utils", 42, t));
            let written = writer.write_json("panic", &obj, t).unwrap();
            assert!(written.exists());
            // Ensure distinct mtimes aren't required since names sort newest-first on tie.
        }
        assert_eq!(writer.count_reports(), 3);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn hang_detector_policy_lifecycle_and_cooldown() {
        let mut p = HangDetectorPolicy::new(2.0, 60.0);
        // Short work: never a hang.
        assert!(p.evaluate(Some(10.0), None, 11.5).is_empty());
        assert!(p.evaluate(None, Some(BusyInterval::new(10.0, 11.8)), 12.0).is_empty());

        // Busy > 2 s -> HangStarted with sample=true, emitted only once.
        assert_eq!(
            p.evaluate(Some(20.0), None, 22.5),
            vec![HangAction::HangStarted { duration_secs: 2.5, sample: true }]
        );
        assert!(p.is_hang_open());
        assert!(p.evaluate(Some(20.0), None, 24.0).is_empty());

        // Recovery -> HangEnded with exact completed duration.
        assert_eq!(
            p.evaluate(None, Some(BusyInterval::new(20.0, 24.25)), 25.0),
            vec![HangAction::HangEnded { duration_secs: 4.25 }]
        );
        assert!(!p.is_hang_open());

        // Second hang inside cooldown -> sample=false.
        assert_eq!(
            p.evaluate(Some(30.0), None, 33.0),
            vec![HangAction::HangStarted { duration_secs: 3.0, sample: false }]
        );
        assert_eq!(
            p.evaluate(None, Some(BusyInterval::new(30.0, 33.5)), 34.0),
            vec![HangAction::HangEnded { duration_secs: 3.5 }]
        );

        // Hang that started and ended between two checks -> reported after the fact.
        assert_eq!(
            p.evaluate(None, Some(BusyInterval::new(50.0, 52.5)), 53.0),
            vec![HangAction::HangEnded { duration_secs: 2.5 }]
        );
        // Not reported a second time.
        assert!(p.evaluate(None, Some(BusyInterval::new(50.0, 52.5)), 54.0).is_empty());

        // Third hang after cooldown (22.5 + 60 = 82.5) -> sample=true again.
        assert_eq!(
            p.evaluate(Some(90.0), None, 92.5),
            vec![HangAction::HangStarted { duration_secs: 2.5, sample: true }]
        );

        // Non-finite inputs never panic or corrupt state.
        assert!(p.evaluate(Some(f64::NAN), None, f64::INFINITY).is_empty());
    }

    /// Runs the hang checker (policy + [`hang_check_wait`]) against a scripted UI thread whose
    /// messages are `busy` intervals, modelling the waitable-timer wakeup in
    /// `newborg-platform::diagnostics`:
    /// - A message shorter than or equal to `threshold_secs` cancels its timer on leave and never
    ///   wakes the checker.
    /// - A message lasting past `threshold_secs + HANG_CHECK_MARGIN_SECS` wakes the checker at
    ///   `start + threshold_secs + HANG_CHECK_MARGIN_SECS`, and wakes it again on completion (`end`)
    ///   so `HangEnded` is recorded right away.
    /// - A message lasting between `threshold_secs` and `threshold_secs + HANG_CHECK_MARGIN_SECS`
    ///   triggers an immediate wakeup on completion (`end`).
    fn simulate_checker(busy: &[(f64, f64)], until: f64) -> (Vec<(f64, HangAction)>, usize) {
        let mut policy = HangDetectorPolicy::new(2.0, 60.0);
        let arm_delay = policy.threshold_secs + HANG_CHECK_MARGIN_SECS;
        // Compute all kernel-timer fire times emitted by the scripted UI messages.
        let mut timer_fires = Vec::new();
        for &(s, e) in busy {
            if e - s > policy.threshold_secs {
                if e >= s + arm_delay {
                    timer_fires.push(s + arm_delay);
                }
                timer_fires.push(e);
            }
        }
        timer_fires.sort_by(|a, b| a.total_cmp(b));

        let mut actions = Vec::new();
        let mut wakes = 0;
        let mut prev = 0.0;
        let mut wait = HangCheckWait::UntilActivity;
        loop {
            let next_timer = timer_fires.iter().copied().find(|&t| t > prev);
            let now = match wait {
                HangCheckWait::After(d) => match next_timer {
                    Some(t) if t < prev + d => t,
                    _ => prev + d,
                },
                HangCheckWait::UntilActivity => match next_timer {
                    Some(t) => t,
                    None => break,
                },
            };
            if now > until {
                break;
            }
            wakes += 1;
            let busy_since = busy.iter().find(|(s, e)| *s <= now && now < *e).map(|(s, _)| *s);
            let last_completed =
                busy.iter().rev().find(|(_, e)| *e <= now).map(|(s, e)| BusyInterval::new(*s, *e));
            for a in policy.evaluate(busy_since, last_completed, now) {
                actions.push((now, a));
            }
            wait = hang_check_wait(&policy, busy_since, now);
            prev = now;
        }
        (actions, wakes)
    }

    #[test]
    fn hang_checker_parks_when_idle_and_still_reports_simulated_hang() {
        // Completely idle for an hour: 0 wake-ups.
        assert_eq!(simulate_checker(&[], 3_600.0), (vec![], 0));

        // 90 s idle with TIMER_WATCHDOG + WM_NB_PONG every 5 s (each ~1 ms): 0 wake-ups.
        let mut idle_ticks = Vec::new();
        for i in 1..=18 {
            let t = f64::from(i) * 5.0;
            idle_ticks.push((t, t + 0.001)); // WM_TIMER (TIMER_WATCHDOG)
            idle_ticks.push((t + 0.002, t + 0.003)); // WM_NB_PONG
        }
        assert_eq!(simulate_checker(&idle_ticks, 90.0), (vec![], 0));

        // --simulate-hang 3: the IPC drain message blocks the UI thread from 10 s to 13 s.
        let (actions, wakes) = simulate_checker(&[(10.0, 13.0)], 3_600.0);
        assert_eq!(actions.len(), 2, "{actions:?}");
        let (t_start, started) = actions[0];
        assert!((t_start - 12.05).abs() < 1e-9, "reported right after crossing 2 s: {t_start}");
        assert!(matches!(started, HangAction::HangStarted { duration_secs, sample: true }
            if duration_secs > 2.0 && duration_secs < 2.1));
        let (t_end, ended) = actions[1];
        assert!((t_end - 13.0).abs() < 1e-9, "ended reported right on leave: {t_end}");
        assert_eq!(ended, HangAction::HangEnded { duration_secs: 3.0 });
        // Wakes once at threshold (HangStarted) and once on leave (HangEnded), then parks.
        assert_eq!(wakes, 2);

        // A hang just over threshold (2.02 s, shorter than the 2.05 s timer) is still reported.
        let (actions, wakes) = simulate_checker(&[(10.0, 12.02)], 3_600.0);
        assert_eq!(wakes, 1);
        assert_eq!(actions.len(), 1);
        assert!(matches!(actions[0].1, HangAction::HangEnded { duration_secs }
            if (duration_secs - 2.02).abs() < 1e-9));

        // A burst of 100 short messages (1 ms every 20 ms): 0 wake-ups, no hang.
        let burst: Vec<(f64, f64)> =
            (0..100).map(|i| (100.0 + f64::from(i) * 0.02, 100.001 + f64::from(i) * 0.02)).collect();
        assert_eq!(simulate_checker(&burst, 3_600.0), (vec![], 0));

        // Multiple hangs separated by idle ticks are all reported cleanly.
        let (actions, _) =
            simulate_checker(&[(0.0, 0.001), (0.5, 3.0), (10.0, 10.001), (50.0, 54.0)], 3_600.0);
        let started: Vec<f64> = actions
            .iter()
            .filter_map(|(_, a)| match a {
                HangAction::HangStarted { duration_secs, .. } => Some(*duration_secs),
                HangAction::HangEnded { .. } => None,
            })
            .collect();
        let ended: Vec<HangAction> =
            actions.iter().map(|(_, a)| *a).filter(|a| matches!(a, HangAction::HangEnded { .. })).collect();
        assert_eq!(started.len(), 2, "{actions:?}");
        assert_eq!(
            ended,
            vec![HangAction::HangEnded { duration_secs: 2.5 }, HangAction::HangEnded { duration_secs: 4.0 }]
        );
    }

    #[test]
    fn hang_check_wait_schedule() {
        let mut p = HangDetectorPolicy::new(2.0, 60.0);
        assert_eq!(hang_timer_arm_ms(&p), 2_050);
        // Idle (busy_since = None) always parks, never schedules a 1 s follow-up wake-up.
        assert_eq!(hang_check_wait(&p, None, 5.0), HangCheckWait::UntilActivity);
        // Busy: wait until just past the threshold, never longer, never a spin.
        assert_eq!(hang_check_wait(&p, Some(5.0), 5.0), HangCheckWait::After(2.05));
        match hang_check_wait(&p, Some(5.0), 6.5) {
            HangCheckWait::After(d) => assert!((d - 0.55).abs() < 1e-9),
            w => panic!("{w:?}"),
        }
        assert_eq!(hang_check_wait(&p, Some(5.0), 7.06), HangCheckWait::After(HANG_CHECK_MIN_WAIT_SECS));
        assert_eq!(hang_check_wait(&p, Some(f64::NAN), 7.0), HangCheckWait::UntilActivity);
        // Open hang: poll every interval until it ends.
        assert_eq!(p.evaluate(Some(5.0), None, 7.5).len(), 1);
        assert!(p.is_hang_open());
        assert_eq!(hang_check_wait(&p, Some(5.0), 7.5), HangCheckWait::After(HANG_CHECK_INTERVAL_SECS));
        assert_eq!(hang_check_wait(&p, None, f64::INFINITY), HangCheckWait::After(HANG_CHECK_INTERVAL_SECS));
    }

    #[test]
    fn wer_decode_parse_and_harvest_dedup() {
        let text = "Version=1\r\nEventType=APPCRASH\r\nAppName=newborg-win-utils.exe\r\nAppPath=C:\\Program Files\\Newborg\\newborg-win-utils.exe\r\nReportIdentifier=abc-123\r\n";
        // Encode as UTF-16LE with BOM like Windows WER writes.
        let mut utf16 = vec![0xFFu8, 0xFE];
        for u in text.encode_utf16() {
            utf16.extend_from_slice(&u.to_le_bytes());
        }
        let decoded = decode_wer_bytes(&utf16);
        let summary = parse_wer_summary(&decoded);
        assert!(summary.matches_our_exe);
        assert_eq!(summary.event_type.as_deref(), Some("APPCRASH"));
        assert_eq!(wer_report_kind(summary.event_type.as_deref()), "crash");
        assert_eq!(wer_report_kind(Some("AppHangB1")), "system-hang");
        assert!(wer_dir_might_match("AppCrash_newborg-win-util_abc123"));
        assert!(!wer_dir_might_match("AppCrash_notepad.exe_deadbeef"));

        // End-to-end harvest in a temp directory (never touches real %LOCALAPPDATA%).
        let root = std::env::temp_dir().join(format!("newborg-wer-{}", uuid::Uuid::new_v4().simple()));
        let archive = root.join("wer");
        let reports = root.join("reports");
        let state = root.join("state");
        let ours = archive.join("AppCrash_newborg-win-util_001");
        let other = archive.join("AppCrash_notepad.exe_002");
        fs::create_dir_all(&ours).unwrap();
        fs::create_dir_all(&other).unwrap();
        fs::write(ours.join("Report.wer"), &utf16).unwrap();
        fs::write(other.join("Report.wer"), b"AppName=notepad.exe\r\nEventType=APPCRASH\r\n").unwrap();

        assert_eq!(harvest_wer_reports(&archive, &reports, &state), 1);
        assert_eq!(ReportWriter::new(&reports).count_reports(), 1);
        let harvested = fs::read_dir(&reports).unwrap().flatten().next().unwrap().path();
        let json: serde_json::Value = serde_json::from_slice(&fs::read(harvested).unwrap()).unwrap();
        assert!(json.get("report").is_none(), "raw Report.wer must not be copied");
        assert_eq!(json["wer"]["appName"], "newborg-win-utils.exe");
        assert!(!json.to_string().contains("Program Files"), "AppPath is not allowlisted");
        // Second pass skips already-harvested archive.
        assert_eq!(harvest_wer_reports(&archive, &reports, &state), 0);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn wer_harvest_state_never_forgets_folders_still_on_disk() {
        // More matching folders than the old 200-entry cap: none may be harvested twice.
        let root = std::env::temp_dir().join(format!("newborg-wer-many-{}", uuid::Uuid::new_v4().simple()));
        let archive = root.join("wer");
        let reports = root.join("reports");
        let state_dir = root.join("state");
        let body = "AppName=newborg-win-utils.exe\r\nEventType=APPCRASH\r\n";
        for i in 0..230 {
            let dir = archive.join(format!("AppCrash_newborg-win-util_{i:04}"));
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("Report.wer"), body).unwrap();
        }
        assert_eq!(harvest_wer_reports(&archive, &reports, &state_dir), 230);
        assert_eq!(harvest_wer_reports(&archive, &reports, &state_dir), 0);
        assert_eq!(harvest_wer_reports(&archive, &reports, &state_dir), 0);

        // Folders Windows deleted are forgotten; the rest stay remembered.
        for i in 0..100 {
            fs::remove_dir_all(archive.join(format!("AppCrash_newborg-win-util_{i:04}"))).unwrap();
        }
        assert_eq!(harvest_wer_reports(&archive, &reports, &state_dir), 0);
        let saved: WerHarvestState =
            serde_json::from_slice(&fs::read(state_dir.join(WER_STATE_FILE)).unwrap()).unwrap();
        assert_eq!(saved.harvested.len(), 130);
        // A new crash is still picked up.
        let new_dir = archive.join("AppCrash_newborg-win-util_new");
        fs::create_dir_all(&new_dir).unwrap();
        fs::write(new_dir.join("Report.wer"), body).unwrap();
        assert_eq!(harvest_wer_reports(&archive, &reports, &state_dir), 1);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn wer_harvest_state_forget_missing() {
        let mut st = WerHarvestState::default();
        st.mark_harvested("AppCrash_newborg_a".into());
        st.mark_harvested("AppCrash_newborg_B".into());
        st.mark_harvested("appcrash_newborg_a".into()); // case-insensitive duplicate
        assert_eq!(st.harvested.len(), 2);
        assert!(!st.forget_missing(&["appcrash_newborg_b".into(), "AppCrash_newborg_a".into()]));
        assert!(st.forget_missing(&["AppCrash_newborg_b".into()]));
        assert_eq!(st.harvested, vec!["AppCrash_newborg_B".to_string()]);
        assert!(st.forget_missing(&[]));
        assert!(st.harvested.is_empty());
    }

    #[test]
    fn redacts_user_profile_paths() {
        assert_eq!(redact_user_paths(r"C:\Users\kim\.cargo\x.rs:1:2"), r"C:\Users\<user>\.cargo\x.rs:1:2");
        // Any case, drive, `/` separators, escaped `\\` (Debug output) and `\\?\` prefixes.
        assert_eq!(redact_user_paths("d:/users/Kim/src"), "d:/users/<user>/src");
        assert_eq!(redact_user_paths(r#""C:\\Users\\kim\\a""#), r#""C:\\Users\\<user>\\a""#);
        assert_eq!(redact_user_paths(r"\\?\C:\USERS\kim"), r"\\?\C:\USERS\<user>");
        // Names with spaces end at the next separator, quote or line end.
        assert_eq!(
            redact_user_paths("open C:\\Users\\Kim Nyberg\\x failed\nC:\\Users\\other"),
            "open C:\\Users\\<user>\\x failed\nC:\\Users\\<user>"
        );
        assert_eq!(redact_user_paths(r#"path "C:\Users\a b" missing"#), r#"path "C:\Users\<user>" missing"#);
        // Several occurrences, non-ASCII names and text without profile paths.
        assert_eq!(
            redact_user_paths(r"C:\Users\Åsa\a;C:\Users\björn\b"),
            r"C:\Users\<user>\a;C:\Users\<user>\b"
        );
        assert_eq!(redact_user_paths(r"C:\Program Files\Users"), r"C:\Program Files\Users");
        assert_eq!(redact_user_paths(r"C:\UsersX\kim"), r"C:\UsersX\kim");
        assert_eq!(redact_user_paths(r"C:\Users\"), r"C:\Users\");
        assert_eq!(redact_user_paths("no paths – ok"), "no paths – ok");

        // Explicit USERPROFILE (including non-\Users\ profile roots, escaped separators, spaces,
        // non-ASCII names, and parenthesized log errors).
        let custom = Some(r"D:\Profiles\Kim Nyberg");
        assert_eq!(
            redact_user_paths_with_profile(
                r"failed to save screenshot to D:\Profiles\Kim Nyberg\Pictures\a.png",
                custom
            ),
            r"failed to save screenshot to D:\Profiles\<user>\Pictures\a.png"
        );
        assert_eq!(
            redact_user_paths_with_profile(r"could not launch (d:/profiles/kim nyberg/app.exe)", custom),
            r"could not launch (d:/profiles/<user>/app.exe)"
        );
        assert_eq!(
            redact_user_paths_with_profile(r#""D:\\Profiles\\Kim Nyberg\\x""#, custom),
            r#""D:\\Profiles\\<user>\\x""#
        );
        // Right-boundary check: do not partially redact a longer sibling directory name.
        assert_eq!(
            redact_user_paths_with_profile(r"D:\Profiles\Kimberly\x", Some(r"D:\Profiles\Kim")),
            r"D:\Profiles\Kimberly\x"
        );
        // Standard C:\Users\<name> plus trailing ')' in log messages and unrelated \Users\ paths.
        assert_eq!(
            redact_user_paths_with_profile(
                r"missing (C:\Users\kim) and C:\Users\other\a",
                Some(r"C:\Users\kim")
            ),
            r"missing (C:\Users\<user>) and C:\Users\<user>\a"
        );
        // Unix-style profile paths.
        assert_eq!(
            redact_user_paths_with_profile("open /home/kim/a.png", Some("/home/kim")),
            "open /home/<user>/a.png"
        );
    }

    #[test]
    fn panic_report_redacts_user_paths() {
        let root = std::env::temp_dir().join(format!("newborg-panic-{}", uuid::Uuid::new_v4().simple()));
        let writer = ReportWriter::new(&root);
        let path = writer
            .write_panic_report(
                "newborg-win-utils",
                7,
                r"cannot open C:\Users\kim\AppData\Local\x.json",
                Some(r"C:\Users\kim\.cargo\registry\src\dep\lib.rs:10:5"),
                "main",
                Some("   0: std::panicking\n             at C:\\Users\\kim\\.rustup\\lib.rs:1"),
                UtcTimestamp::EPOCH,
            )
            .unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains("kim"), "{text}");
        let json: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(json["message"], r"cannot open C:\Users\<user>\AppData\Local\x.json");
        assert_eq!(json["location"], r"C:\Users\<user>\.cargo\registry\src\dep\lib.rs:10:5");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn wer_facts_keep_only_allowlisted_fields() {
        let text = "Version=1\r\nEventType=APPCRASH\r\nEventTime=134093203320000000\r\nReportType=2\r\n\
            Consent=1\r\nReportIdentifier=0d8e-11\r\nIsFatal=1\r\nFriendlyEventName=Stopped working\r\n\
            AppName=newborg-win-utils.exe\r\nAppPath=C:\\Users\\kim\\Apps\\newborg-win-utils.exe\r\n\
            TargetAppVer=2026//12//08:10:00:00!0!newborg-win-utils.exe\r\n\
            Sig[0].Name=Application Name\r\nSig[0].Value=newborg-win-utils.exe\r\n\
            Sig[1].Name=Application Version\r\nSig[1].Value=0.1.15.0\r\n\
            Sig[3].Name=Fault Module Name\r\nSig[3].Value=C:\\Users\\kim\\AppData\\Local\\evil.dll\r\n\
            Sig[6].Name=Exception Code\r\nSig[6].Value=c0000005\r\n\
            Sig[7].Name=Exception Offset\r\nSig[7].Value=000000000001a2b3\r\n\
            DynamicSig[1].Name=OS Version\r\nDynamicSig[1].Value=10.0.26100.2.0.0.256.48\r\n\
            DynamicSig[2].Name=Locale ID\r\nDynamicSig[2].Value=1053\r\n\
            UI[2]=C:\\Users\\kim\\Apps\\newborg-win-utils.exe\r\nUI[3]=Secret window title\r\n\
            LoadedModule[0]=C:\\Users\\kim\\Apps\\newborg-win-utils.exe\r\n\
            State[0].Key=Transport.DoneStage1\r\nOsInfo[0].Key=vermaj\r\nOsInfo[0].Value=10\r\n";
        let facts = wer_report_facts(text);
        let flat = facts.to_string();
        for banned in ["kim", "Secret", "LoadedModule", "Locale", "1053", "Consent", "vermaj", "Apps"] {
            assert!(!flat.contains(banned), "{banned} leaked: {flat}");
        }
        assert_eq!(facts["eventType"], "APPCRASH");
        assert_eq!(facts["eventTime"], "134093203320000000");
        assert_eq!(facts["reportIdentifier"], "0d8e-11");
        assert_eq!(facts["isFatal"], "1");
        assert_eq!(facts["friendlyEventName"], "Stopped working");
        assert_eq!(facts["appName"], "newborg-win-utils.exe");
        assert_eq!(facts["osVersion"], "10.0.26100.2.0.0.256.48");
        assert_eq!(facts["targetAppVersion"], "2026//12//08:10:00:00!0!newborg-win-utils.exe");
        assert_eq!(sanitize_wer_value("/users/kim/x"), "/users/<user>/x");
        let sig = facts["signature"].as_array().unwrap();
        let pairs: Vec<(String, String)> = sig
            .iter()
            .map(|e| (e["name"].as_str().unwrap().to_string(), e["value"].as_str().unwrap().to_string()))
            .collect();
        assert_eq!(
            pairs,
            vec![
                ("Application Name".into(), "newborg-win-utils.exe".into()),
                ("Application Version".into(), "0.1.15.0".into()),
                ("Fault Module Name".into(), "evil.dll".into()),
                ("Exception Code".into(), "c0000005".into()),
                ("Exception Offset".into(), "000000000001a2b3".into()),
            ]
        );
        assert_eq!(sanitize_wer_value(&"x".repeat(500)).len(), 200);
        assert_eq!(wer_report_facts(""), serde_json::json!({}));
    }

    #[test]
    fn perf_probe_and_cli_parsing() {
        let a = PerfSample {
            kernel_100ns: 100_000,
            user_100ns: 200_000,
            working_set_bytes: 10 * 1_048_576,
            private_bytes: 2 * 1_048_576,
            pagefile_bytes: 2 * 1_048_576,
            handle_count: 150,
        };
        let b = PerfSample {
            kernel_100ns: 250_000, // +15 ms
            user_100ns: 550_000,   // +35 ms -> total 50 ms in 10 s = 0.5%
            working_set_bytes: 12 * 1_048_576,
            private_bytes: 3 * 1_048_576,
            pagefile_bytes: 3 * 1_048_576,
            handle_count: 155,
        };
        let rep = compute_perf_report(1234, a, b, 10.0, 10.0);
        assert_eq!(rep.build, crate::BUILD_COMMIT);
        let json: serde_json::Value = serde_json::to_value(&rep).unwrap();
        assert_eq!(json["build"], crate::BUILD_COMMIT);
        assert_eq!(rep.pid, 1234);
        assert_eq!(rep.kernel_ms, 15.0);
        assert_eq!(rep.user_ms, 35.0);
        assert_eq!(rep.cpu_ms, 50.0);
        assert_eq!(rep.cpu_percent, 0.5);
        assert_eq!(rep.working_set_mb, 12.0);
        assert_eq!(rep.private_mb, 3.0);
        assert_eq!(rep.handle_count, 155);

        assert_eq!(parse_perf_probe_arg(&["--perf-probe".into()]), Some(DEFAULT_PERF_PROBE_SECS));
        assert_eq!(parse_perf_probe_arg(&["--perf-probe".into(), "5".into()]), Some(5.0));
        assert_eq!(parse_simulate_hang_arg(&["--simulate-hang".into(), "2.5".into()]), Some(2_500));
        assert_eq!(parse_simulate_hang_arg(&["--simulate-hang".into(), "99".into()]), Some(30_000));
        assert_eq!(parse_dump_windows_arg(&["--dump-windows".into()]), Some(None));
        assert_eq!(
            parse_dump_windows_arg(&["--dump-windows".into(), "out.txt".into()]),
            Some(Some(PathBuf::from("out.txt")))
        );
    }

    #[test]
    fn window_dump_formatting() {
        let entries = vec![
            WindowDumpEntry {
                hwnd: 0x1234,
                pid: 42,
                exe: Some("notepad.exe".into()),
                class: "Notepad".into(),
                title: "Untitled".into(),
                visible: true,
                minimized: false,
                maximized: false,
                cloaked: false,
                elevated: false,
                window_rect: Some(PixelRect::new(0, 0, 800, 600)),
                dwm_frame: Some(PixelRect::new(7, 0, 786, 593)),
                unsnappable_reason: None,
            },
            WindowDumpEntry {
                hwnd: 0x5678,
                pid: 99,
                exe: Some("Taskmgr.exe".into()),
                class: "TaskManagerWindow".into(),
                title: "Task Manager".into(),
                visible: true,
                minimized: false,
                maximized: false,
                cloaked: false,
                elevated: true,
                window_rect: Some(PixelRect::new(10, 10, 900, 700)),
                dwm_frame: Some(PixelRect::new(10, 10, 900, 700)),
                unsnappable_reason: Some("elevated (run as administrator)".into()),
            },
        ];
        let out = format_window_dump(&entries, 0x1234, false);
        assert!(out.starts_with(&format!(
            "Newborg Win Utils window dump (v{}, build {})\n",
            crate::VERSION,
            crate::BUILD_COMMIT
        )));
        assert!(out.contains("hwnd=0x1234"));
        assert!(out.contains("snappable=yes"));
        assert!(out.contains("snappable=no (elevated (run as administrator))"));
        assert!(out.contains("total=2 visible=2 snappable=1 cloaked=0 elevated=1"));
        assert_eq!(report_count_label(0), "No crash or hang reports.");
        assert_eq!(report_count_label(1), "1 report saved.");
        assert_eq!(report_count_label(4), "4 reports saved.");
    }

    #[test]
    fn caps2ctrl_status_flag_and_formatting() {
        assert!(is_caps2ctrl_status_arg(&["--caps2ctrl".into(), "status".into()]));
        assert!(!is_caps2ctrl_status_arg(&["--caps2ctrl".into(), "on".into()]));
        assert!(!is_caps2ctrl_status_arg(&["--caps2ctrl".into()]));

        let (lines, code) = format_caps2ctrl_status(None, r"HKLM\...\Scancode Map");
        assert_eq!(code, 0);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].starts_with("CAPS2CTRL_STATUS on=false state=off entries=0 isOn=false"));

        let on_bytes = crate::keymap::serialize_scancode_map(&[crate::keymap::CAPS2CTRL_ENTRY]).unwrap();
        let (lines, code) = format_caps2ctrl_status(Some(&on_bytes), r"HKLM\...\Scancode Map");
        assert_eq!(code, 0);
        assert_eq!(lines.len(), 2);
        assert!(lines[0].starts_with("CAPS2CTRL_ENTRY 0x003A001D"));
        assert!(lines[1].starts_with("CAPS2CTRL_STATUS on=true state=on entries=1 isOn=true"));

        let (lines, code) = format_caps2ctrl_status(Some(&[1, 2, 3]), r"HKLM\...\Scancode Map");
        assert_eq!(code, 2);
        assert!(lines[0].contains("state=unrecognised"));
    }
}
