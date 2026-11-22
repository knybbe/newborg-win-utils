//! A small rotating log file writer: `newborg.log` plus up to `keep - 1` older files
//! (`newborg.1.log`, `newborg.2.log`), each at most `max_bytes`. No telemetry: logs stay local.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub struct RotatingLog {
    dir: PathBuf,
    stem: String,
    max_bytes: u64,
    keep: usize,
    file: Option<File>,
    size: u64,
}

impl RotatingLog {
    pub const DEFAULT_MAX_BYTES: u64 = 1024 * 1024;
    pub const DEFAULT_KEEP: usize = 3;

    pub fn open(dir: impl Into<PathBuf>, stem: &str, max_bytes: u64, keep: usize) -> io::Result<RotatingLog> {
        let dir = dir.into();
        std::fs::create_dir_all(&dir)?;
        let mut log = RotatingLog {
            dir,
            stem: stem.to_string(),
            max_bytes: max_bytes.max(1024),
            keep: keep.max(1),
            file: None,
            size: 0,
        };
        log.reopen()?;
        Ok(log)
    }

    pub fn path_of(&self, index: usize) -> PathBuf {
        if index == 0 {
            self.dir.join(format!("{}.log", self.stem))
        } else {
            self.dir.join(format!("{}.{index}.log", self.stem))
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn reopen(&mut self) -> io::Result<()> {
        let p = self.path_of(0);
        let f = OpenOptions::new().create(true).append(true).open(&p)?;
        self.size = f.metadata().map(|m| m.len()).unwrap_or(0);
        self.file = Some(f);
        Ok(())
    }

    fn rotate(&mut self) -> io::Result<()> {
        self.file = None;
        let _ = std::fs::remove_file(self.path_of(self.keep - 1));
        for i in (0..self.keep - 1).rev() {
            let from = self.path_of(i);
            if from.exists() {
                std::fs::rename(&from, self.path_of(i + 1))?;
            }
        }
        self.reopen()
    }

    /// Appends one line (a newline is added). Rotates first when the line would overflow.
    pub fn write_line(&mut self, line: &str) -> io::Result<()> {
        let len = line.len() as u64 + 2;
        if self.size > 0 && self.size + len > self.max_bytes {
            self.rotate()?;
        }
        if self.file.is_none() {
            self.reopen()?;
        }
        if let Some(f) = self.file.as_mut() {
            f.write_all(line.as_bytes())?;
            f.write_all(b"\r\n")?;
            self.size += len;
        }
        Ok(())
    }

    pub fn flush(&mut self) -> io::Result<()> {
        match self.file.as_mut() {
            Some(f) => f.flush(),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotates_and_keeps_three() {
        let dir = std::env::temp_dir().join(format!("newborg-log-{}", uuid::Uuid::new_v4().simple()));
        let mut log = RotatingLog::open(&dir, "newborg", 1024, 3).unwrap();
        let line = "x".repeat(300);
        for _ in 0..20 {
            log.write_line(&line).unwrap();
        }
        log.flush().unwrap();
        assert!(log.path_of(0).exists());
        assert!(log.path_of(1).exists());
        assert!(log.path_of(2).exists());
        assert!(!log.path_of(3).exists());
        for i in 0..3 {
            assert!(std::fs::metadata(log.path_of(i)).unwrap().len() <= 1024);
        }
        drop(log);
        // Reopening appends to the existing file and respects its size.
        let mut log = RotatingLog::open(&dir, "newborg", 1024, 3).unwrap();
        log.write_line("hello").unwrap();
        log.flush().unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }
}
