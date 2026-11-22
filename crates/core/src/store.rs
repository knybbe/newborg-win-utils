//! Atomic JSON file store with `.bak` last-known-good semantics (port of Mac `JSONFileStore`).
//!
//! * Every save validates, writes a temp file in the same directory and renames it over the live
//!   file, after copying the previous live file to `<name>.bak` — but only if that live file
//!   still parses and validates (a corrupt file never replaces a good backup).
//! * A corrupt live file is never overwritten silently: `load()` returns an error and the caller
//!   decides (see [`Persisted`], which then runs on the backup or defaults and refuses to save
//!   until the user explicitly repairs).
//!
//! File access goes through the [`FileSystem`] trait so the semantics are tested in memory,
//! including failure injection.

use serde::de::DeserializeOwned;
use serde::Serialize;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

pub trait FileSystem {
    fn exists(&self, p: &Path) -> bool;
    fn read(&self, p: &Path) -> io::Result<Vec<u8>>;
    /// Creates/truncates `p`, writes `data` and flushes it to disk.
    fn write_synced(&self, p: &Path, data: &[u8]) -> io::Result<()>;
    /// Renames `from` to `to`, replacing `to` atomically if it exists.
    fn rename_replace(&self, from: &Path, to: &Path) -> io::Result<()>;
    fn copy(&self, from: &Path, to: &Path) -> io::Result<()>;
    fn remove(&self, p: &Path) -> io::Result<()>;
    fn create_dir_all(&self, p: &Path) -> io::Result<()>;
}

/// The real file system. On Windows `std::fs::rename` uses `MoveFileExW` with
/// `MOVEFILE_REPLACE_EXISTING`, which replaces the destination atomically on NTFS.
#[derive(Clone, Copy, Debug, Default)]
pub struct StdFs;

impl FileSystem for StdFs {
    fn exists(&self, p: &Path) -> bool {
        p.exists()
    }
    fn read(&self, p: &Path) -> io::Result<Vec<u8>> {
        std::fs::read(p)
    }
    fn write_synced(&self, p: &Path, data: &[u8]) -> io::Result<()> {
        use std::io::Write;
        let mut f = std::fs::File::create(p)?;
        f.write_all(data)?;
        f.sync_all()
    }
    fn rename_replace(&self, from: &Path, to: &Path) -> io::Result<()> {
        std::fs::rename(from, to)
    }
    fn copy(&self, from: &Path, to: &Path) -> io::Result<()> {
        std::fs::copy(from, to).map(|_| ())
    }
    fn remove(&self, p: &Path) -> io::Result<()> {
        std::fs::remove_file(p)
    }
    fn create_dir_all(&self, p: &Path) -> io::Result<()> {
        std::fs::create_dir_all(p)
    }
}

/// In-memory file system for tests, with failure injection.
#[derive(Debug, Default)]
pub struct MemFs {
    pub files: RefCell<BTreeMap<PathBuf, Vec<u8>>>,
    /// When set, the next `rename_replace` fails (simulates a crash between write and rename).
    pub fail_next_rename: RefCell<bool>,
    /// When set, `write_synced` fails (disk full).
    pub fail_writes: RefCell<bool>,
}

impl MemFs {
    pub fn put(&self, p: impl Into<PathBuf>, data: &[u8]) {
        self.files.borrow_mut().insert(p.into(), data.to_vec());
    }
    pub fn get(&self, p: &Path) -> Option<Vec<u8>> {
        self.files.borrow().get(p).cloned()
    }
}

fn not_found() -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, "not found")
}

impl FileSystem for MemFs {
    fn exists(&self, p: &Path) -> bool {
        self.files.borrow().contains_key(p)
    }
    fn read(&self, p: &Path) -> io::Result<Vec<u8>> {
        self.get(p).ok_or_else(not_found)
    }
    fn write_synced(&self, p: &Path, data: &[u8]) -> io::Result<()> {
        if *self.fail_writes.borrow() {
            return Err(io::Error::other("disk full"));
        }
        self.put(p, data);
        Ok(())
    }
    fn rename_replace(&self, from: &Path, to: &Path) -> io::Result<()> {
        if self.fail_next_rename.replace(false) {
            return Err(io::Error::other("rename failed"));
        }
        let data = self.files.borrow_mut().remove(from).ok_or_else(not_found)?;
        self.put(to, &data);
        Ok(())
    }
    fn copy(&self, from: &Path, to: &Path) -> io::Result<()> {
        let data = self.read(from)?;
        self.put(to, &data);
        Ok(())
    }
    fn remove(&self, p: &Path) -> io::Result<()> {
        self.files.borrow_mut().remove(p).map(|_| ()).ok_or_else(not_found)
    }
    fn create_dir_all(&self, _p: &Path) -> io::Result<()> {
        Ok(())
    }
}

#[derive(Debug)]
pub enum StoreError {
    /// The file exists but cannot be read, parsed or validated.
    Corrupt(String),
    /// The value to save failed validation (nothing was written).
    Invalid(String),
    Io(io::Error),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Corrupt(m) => write!(f, "corrupt file: {m}"),
            Self::Invalid(m) => write!(f, "invalid data: {m}"),
            Self::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for StoreError {}

impl From<io::Error> for StoreError {
    fn from(e: io::Error) -> Self {
        StoreError::Io(e)
    }
}

type DecodeFn<T> = Box<dyn Fn(&[u8]) -> Result<T, String>>;
type ValidateFn<T> = Box<dyn Fn(&T) -> Result<(), String>>;
type EncodeFn<T> = Box<dyn Fn(&T) -> Result<Vec<u8>, String>>;

pub struct JsonFileStore<T, F: FileSystem = StdFs> {
    path: PathBuf,
    fs: F,
    decode: DecodeFn<T>,
    validate: ValidateFn<T>,
    encode: EncodeFn<T>,
}

impl<T: Serialize + DeserializeOwned + 'static, F: FileSystem> JsonFileStore<T, F> {
    /// A store using serde for decode/encode (sorted, pretty JSON) and no extra validation.
    pub fn new(path: impl Into<PathBuf>, fs: F) -> Self {
        JsonFileStore {
            path: path.into(),
            fs,
            decode: Box::new(|d| serde_json::from_slice(d).map_err(|e| e.to_string())),
            validate: Box::new(|_| Ok(())),
            encode: Box::new(|v| crate::layout::encode_sorted_pretty(v).map_err(|e| e.to_string())),
        }
    }

    pub fn with_decoder(mut self, decode: impl Fn(&[u8]) -> Result<T, String> + 'static) -> Self {
        self.decode = Box::new(decode);
        self
    }

    pub fn with_validator(mut self, validate: impl Fn(&T) -> Result<(), String> + 'static) -> Self {
        self.validate = Box::new(validate);
        self
    }
}

impl<T, F: FileSystem> JsonFileStore<T, F> {
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn backup_path(&self) -> PathBuf {
        let mut s = self.path.clone().into_os_string();
        s.push(".bak");
        PathBuf::from(s)
    }

    pub fn fs(&self) -> &F {
        &self.fs
    }

    /// `Ok(None)` when no file exists yet.
    pub fn load(&self) -> Result<Option<T>, StoreError> {
        if !self.fs.exists(&self.path) {
            return Ok(None);
        }
        self.read(&self.path).map(Some)
    }

    pub fn load_last_known_good(&self) -> Result<Option<T>, StoreError> {
        let b = self.backup_path();
        if !self.fs.exists(&b) {
            return Ok(None);
        }
        self.read(&b).map(Some)
    }

    fn read(&self, p: &Path) -> Result<T, StoreError> {
        let data = self.fs.read(p).map_err(|e| StoreError::Corrupt(e.to_string()))?;
        let v = (self.decode)(&data).map_err(StoreError::Corrupt)?;
        (self.validate)(&v).map_err(StoreError::Corrupt)?;
        Ok(v)
    }

    pub fn save(&self, value: &T) -> Result<(), StoreError> {
        (self.validate)(value).map_err(StoreError::Invalid)?;
        let data = (self.encode)(value).map_err(StoreError::Invalid)?;
        let dir = self.path.parent().map(Path::to_path_buf).unwrap_or_default();
        if !dir.as_os_str().is_empty() {
            self.fs.create_dir_all(&dir)?;
        }
        // Only a live file that still parses becomes the last known good backup.
        if self.fs.exists(&self.path) && self.read(&self.path).is_ok() {
            let b = self.backup_path();
            let _ = self.fs.remove(&b);
            self.fs.copy(&self.path, &b)?;
        }
        let file_name = self.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let tmp = dir.join(format!(".{file_name}.{}.tmp", uuid::Uuid::new_v4().simple()));
        if let Err(e) = self.fs.write_synced(&tmp, &data) {
            let _ = self.fs.remove(&tmp);
            return Err(e.into());
        }
        if let Err(e) = self.fs.rename_replace(&tmp, &self.path) {
            let _ = self.fs.remove(&tmp);
            return Err(e.into());
        }
        Ok(())
    }
}

/// A loaded value plus its store. After a load error it runs on the last-known-good copy (or
/// defaults) and refuses to save until [`Persisted::repair`] — the broken file stays untouched.
pub struct Persisted<T, F: FileSystem = StdFs> {
    store: JsonFileStore<T, F>,
    pub value: T,
    load_error: Option<String>,
    /// When false (self-test, read-only mode) `save` is a no-op.
    pub persist: bool,
}

impl<T: Clone + PartialEq, F: FileSystem> Persisted<T, F> {
    pub fn load(store: JsonFileStore<T, F>, default: impl Fn() -> T) -> Self {
        let (value, load_error) = match store.load() {
            Ok(Some(v)) => (v, None),
            Ok(None) => (default(), None),
            Err(e) => {
                let v = store.load_last_known_good().ok().flatten().unwrap_or_else(&default);
                (v, Some(e.to_string()))
            }
        };
        Persisted { store, value, load_error, persist: true }
    }

    pub fn load_error(&self) -> Option<&str> {
        self.load_error.as_deref()
    }

    pub fn path(&self) -> &Path {
        self.store.path()
    }

    /// Saves the current value unless a load error is pending. Returns Ok(false) when skipped.
    pub fn save(&self) -> Result<bool, StoreError> {
        if self.load_error.is_some() || !self.persist {
            return Ok(false);
        }
        self.store.save(&self.value)?;
        Ok(true)
    }

    /// Applies a change; saves only when the value changed. On save failure the in-memory
    /// value keeps the change (the app keeps working) and the error is returned for logging.
    pub fn update(&mut self, change: impl FnOnce(&mut T)) -> Result<bool, StoreError> {
        let before = self.value.clone();
        change(&mut self.value);
        if self.value == before {
            return Ok(false);
        }
        self.save()
    }

    /// Explicit user action after a load error: overwrite the broken file with the current value.
    pub fn repair(&mut self) -> Result<bool, StoreError> {
        self.load_error = None;
        self.save()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
    struct Doc {
        n: i32,
    }

    fn store() -> JsonFileStore<Doc, MemFs> {
        JsonFileStore::new("/d/a.json", MemFs::default())
    }

    #[test]
    fn missing_file_loads_none() {
        assert!(store().load().unwrap().is_none());
    }

    #[test]
    fn round_trip_and_backup() {
        let s = store();
        s.save(&Doc { n: 1 }).unwrap();
        s.save(&Doc { n: 2 }).unwrap();
        assert_eq!(s.load().unwrap(), Some(Doc { n: 2 }));
        assert_eq!(s.load_last_known_good().unwrap(), Some(Doc { n: 1 }));
        assert_eq!(s.backup_path(), PathBuf::from("/d/a.json.bak"));
        // No temp files left behind.
        assert_eq!(s.fs().files.borrow().len(), 2);
    }

    #[test]
    fn corrupt_live_file_keeps_backup() {
        let s = store();
        s.save(&Doc { n: 1 }).unwrap();
        s.save(&Doc { n: 2 }).unwrap();
        s.fs().put("/d/a.json", b"{oops");
        assert!(matches!(s.load(), Err(StoreError::Corrupt(_))));
        assert_eq!(s.load_last_known_good().unwrap(), Some(Doc { n: 1 }));
        s.save(&Doc { n: 3 }).unwrap();
        assert_eq!(s.load_last_known_good().unwrap(), Some(Doc { n: 1 }));
        assert_eq!(s.load().unwrap(), Some(Doc { n: 3 }));
    }

    #[test]
    fn validation_blocks_save() {
        let s = store().with_validator(|d: &Doc| if d.n < 0 { Err("negative".into()) } else { Ok(()) });
        assert!(matches!(s.save(&Doc { n: -1 }), Err(StoreError::Invalid(_))));
        assert!(!s.fs().exists(Path::new("/d/a.json")));
    }

    #[test]
    fn failed_rename_leaves_live_file_and_no_temp() {
        let s = store();
        s.save(&Doc { n: 1 }).unwrap();
        *s.fs().fail_next_rename.borrow_mut() = true;
        assert!(s.save(&Doc { n: 2 }).is_err());
        assert_eq!(s.load().unwrap(), Some(Doc { n: 1 }));
        assert!(s.fs().files.borrow().keys().all(|k| !k.to_string_lossy().ends_with(".tmp")));
    }

    #[test]
    fn failed_write_changes_nothing() {
        let s = store();
        s.save(&Doc { n: 1 }).unwrap();
        *s.fs().fail_writes.borrow_mut() = true;
        assert!(s.save(&Doc { n: 2 }).is_err());
        assert_eq!(s.load().unwrap(), Some(Doc { n: 1 }));
    }

    #[test]
    fn persisted_refuses_to_overwrite_corrupt_file_until_repair() {
        let s = store();
        s.save(&Doc { n: 1 }).unwrap();
        s.save(&Doc { n: 2 }).unwrap();
        s.fs().put("/d/a.json", b"garbage");
        let mut p = Persisted::load(s, || Doc { n: 0 });
        assert_eq!(p.value, Doc { n: 1 }); // last known good
        assert!(p.load_error().is_some());
        assert!(!p.update(|d| d.n = 5).unwrap());
        assert_eq!(p.store.fs().get(Path::new("/d/a.json")).unwrap(), b"garbage");
        assert!(p.repair().unwrap());
        assert_eq!(p.store.load().unwrap(), Some(Doc { n: 5 }));
    }

    #[test]
    fn persisted_defaults_and_skips_unchanged() {
        let mut p = Persisted::load(store(), || Doc { n: 7 });
        assert_eq!(p.value.n, 7);
        assert!(!p.update(|_| {}).unwrap());
        assert!(p.update(|d| d.n = 8).unwrap());
        p.persist = false;
        assert!(!p.update(|d| d.n = 9).unwrap());
    }

    #[test]
    fn std_fs_round_trip() {
        let dir = std::env::temp_dir().join(format!("newborg-store-{}", uuid::Uuid::new_v4().simple()));
        let s: JsonFileStore<Doc> = JsonFileStore::new(dir.join("x.json"), StdFs);
        s.save(&Doc { n: 1 }).unwrap();
        s.save(&Doc { n: 2 }).unwrap();
        assert_eq!(s.load().unwrap(), Some(Doc { n: 2 }));
        assert_eq!(s.load_last_known_good().unwrap(), Some(Doc { n: 1 }));
        let _ = std::fs::remove_dir_all(dir);
    }
}
