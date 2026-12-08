//! Rotating file logger (`newborg.log`, 3 × 1 MB) and global panic hook.

use log::{LevelFilter, Log, Metadata, Record};
use newborg_core::diagnostics::redact_user_paths_with_profile;
use newborg_core::logfile::RotatingLog;
use newborg_platform::paths;
use std::sync::Mutex;

struct RotatingLogger {
    writer: Mutex<Option<RotatingLog>>,
    user_profile: Option<String>,
}

impl Log for RotatingLogger {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        metadata.level() <= log::Level::Info
    }

    fn log(&self, record: &Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let (y, mo, d, h, mi, s) = paths::local_time_ymd_hms();
        let raw = format!(
            "{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02} [{:<5}] {}: {}",
            record.level(),
            record.target(),
            record.args()
        );
        let line = redact_user_paths_with_profile(&raw, self.user_profile.as_deref());
        if let Ok(mut guard) = self.writer.lock() {
            if let Some(log) = guard.as_mut() {
                let _ = log.write_line(&line);
                let _ = log.flush();
            }
        }
    }

    fn flush(&self) {
        if let Ok(mut guard) = self.writer.lock() {
            if let Some(log) = guard.as_mut() {
                let _ = log.flush();
            }
        }
    }
}

/// Initializes the local rotating log file (`%LOCALAPPDATA%\NewborgWinUtils\logs\newborg.log`),
/// installs the preallocated SEH crash handler (`crash-*.json`), and installs a global panic hook
/// that records panics to both `newborg.log` and `logs/reports/panic-*.json`.
pub fn init() {
    let dir = paths::logs_dir();
    let writer =
        RotatingLog::open(&dir, "newborg", RotatingLog::DEFAULT_MAX_BYTES, RotatingLog::DEFAULT_KEEP).ok();
    let user_profile = std::env::var("USERPROFILE").ok().filter(|s| !s.trim().is_empty());
    let logger = Box::leak(Box::new(RotatingLogger { writer: Mutex::new(writer), user_profile }));
    if log::set_logger(logger).is_ok() {
        log::set_max_level(LevelFilter::Info);
    }

    newborg_platform::diagnostics::install_crash_handler(&paths::reports_dir(), "newborg-win-utils");
    newborg_platform::diagnostics::install_panic_hook("newborg-win-utils", true);
}
