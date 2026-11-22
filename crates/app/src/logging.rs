//! Rotating file logger (`newborg.log`, 3 × 1 MB) and global panic hook.

use log::{LevelFilter, Log, Metadata, Record};
use newborg_core::logfile::RotatingLog;
use newborg_platform::paths;
use std::sync::Mutex;

struct RotatingLogger {
    writer: Mutex<Option<RotatingLog>>,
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
        let line = format!(
            "{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02} [{:<5}] {}: {}",
            record.level(),
            record.target(),
            record.args()
        );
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

/// Initializes the local rotating log file (`%LOCALAPPDATA%\NewborgWinUtils\logs\newborg.log`)
/// and installs a global panic hook that records panics to the log before unwinding.
pub fn init() {
    let dir = paths::logs_dir();
    let writer =
        RotatingLog::open(&dir, "newborg", RotatingLog::DEFAULT_MAX_BYTES, RotatingLog::DEFAULT_KEEP).ok();
    let logger = Box::leak(Box::new(RotatingLogger { writer: Mutex::new(writer) }));
    if log::set_logger(logger).is_ok() {
        log::set_max_level(LevelFilter::Info);
    }

    std::panic::set_hook(Box::new(|info| {
        let payload = info
            .payload()
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| info.payload().downcast_ref::<String>().map(String::as_str))
            .unwrap_or("<non-string panic>");
        match info.location() {
            Some(loc) => log::error!("PANIC at {}:{}: {payload}", loc.file(), loc.line()),
            None => log::error!("PANIC: {payload}"),
        }
    }));
}
