//! A private copy of someone else's SQLite database. Even a read-only open can create `-shm` and
//! `-wal` files beside the original or need crash recovery, and an `immutable` open would miss
//! what is still in the `-wal` file. So the files are only ever read as plain files, and SQLite
//! sees the copy.

use std::fs::File;
use std::io::{Error, Read, Result};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use tempfile::TempDir;

/// The database, its write-ahead log and its rollback journal. The `-shm` file is only an index
/// of the log, which SQLite rebuilds.
const SUFFIXES: [&str; 3] = ["", "-wal", "-journal"];
/// Mostly cover art; also keeps a broken drive from filling the disk.
const MAX_BYTES: u64 = 2 << 30;
const ATTEMPTS: usize = 3;
const RETRY_PAUSE: Duration = Duration::from_millis(200);

/// Deleted on drop.
pub struct Snapshot {
    folder: TempDir,
}

/// Size and time of each file, `None` for one that does not exist.
type Fingerprint = [Option<(u64, SystemTime)>; SUFFIXES.len()];

impl Snapshot {
    pub fn take(database: &Path) -> Result<Self> {
        Self::take_with(database, MAX_BYTES, &mut || ())
    }

    pub fn path(&self) -> PathBuf {
        self.folder.path().join("copy.db")
    }

    /// `copied` runs after every attempt, so a test can change the source at that moment.
    fn take_with(database: &Path, limit: u64, copied: &mut dyn FnMut()) -> Result<Self> {
        for attempt in 0..ATTEMPTS {
            if attempt > 0 {
                std::thread::sleep(RETRY_PAUSE);
            }
            let before = fingerprint(database)?;
            check_size(&before, limit)?;
            // A fresh folder each time, so no file of an earlier attempt is left in the set.
            let snapshot = Self {
                folder: tempfile::Builder::new().prefix("om-import-").tempdir()?,
            };
            let complete = copy_files(database, &snapshot.path(), &before)?;
            copied();
            if complete && fingerprint(database)? == before {
                return Ok(snapshot);
            }
        }
        Err(Error::other(
            "another program is changing it; close Engine DJ and try again",
        ))
    }
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

fn fingerprint(database: &Path) -> Result<Fingerprint> {
    let mut out = Fingerprint::default();
    for (slot, suffix) in out.iter_mut().zip(SUFFIXES) {
        let meta = match std::fs::metadata(with_suffix(database, suffix)) {
            Ok(meta) => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && !suffix.is_empty() => continue,
            Err(e) => return Err(e),
        };
        // Opening a pipe would block.
        if !meta.is_file() {
            return Err(Error::other("not a regular file"));
        }
        *slot = Some((meta.len(), meta.modified()?));
    }
    Ok(out)
}

fn check_size(files: &Fingerprint, limit: u64) -> Result<()> {
    let sizes = files.iter().flatten().map(|(size, _)| *size);
    if sizes.fold(0, u64::saturating_add) > limit {
        return Err(Error::other("file is too large"));
    }
    Ok(())
}

/// False when a file became shorter or vanished meanwhile.
fn copy_files(from: &Path, to: &Path, files: &Fingerprint) -> Result<bool> {
    for (file, suffix) in files.iter().zip(SUFFIXES) {
        let Some((size, _)) = *file else { continue };
        let source = match File::open(with_suffix(from, suffix)) {
            Ok(source) => source,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e),
        };
        let mut target = File::create(with_suffix(to, suffix))?;
        if std::io::copy(&mut source.take(size), &mut target)? != size {
            return Ok(false);
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source() -> (TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("m.db");
        std::fs::write(&path, b"12345").unwrap();
        (dir, path)
    }

    #[test]
    fn the_log_is_copied_and_the_copy_removed() {
        let (_dir, path) = source();
        std::fs::write(with_suffix(&path, "-wal"), b"log").unwrap();
        let snapshot = Snapshot::take(&path).unwrap();
        let copy = snapshot.path();
        assert_eq!(std::fs::read(&copy).unwrap(), b"12345");
        assert_eq!(std::fs::read(with_suffix(&copy, "-wal")).unwrap(), b"log");
        assert!(!with_suffix(&copy, "-journal").exists());
        std::fs::write(with_suffix(&path, "-journal"), b"old").unwrap();
        let second = Snapshot::take(&path).unwrap();
        assert!(with_suffix(&second.path(), "-journal").exists());
        drop(snapshot);
        assert!(!copy.exists());
    }

    #[test]
    fn a_change_during_the_copy_starts_over() {
        let (_dir, path) = source();
        let mut calls = 0;
        let snapshot = Snapshot::take_with(&path, 100, &mut || {
            calls += 1;
            if calls == 1 {
                std::fs::write(&path, b"changed").unwrap();
            }
        });
        let copy = snapshot.unwrap();
        assert_eq!(std::fs::read(copy.path()).unwrap(), b"changed");
        assert_eq!(calls, 2);
    }

    #[test]
    fn a_library_in_constant_use_is_refused() {
        let (_dir, path) = source();
        let mut size = 5;
        let result = Snapshot::take_with(&path, 100, &mut || {
            size += 1;
            std::fs::write(with_suffix(&path, "-wal"), vec![0; size]).unwrap();
        });
        assert!(result
            .err()
            .unwrap()
            .to_string()
            .contains("close Engine DJ"));
    }

    #[test]
    fn large_and_irregular_files_are_refused() {
        let (dir, path) = source();
        assert!(Snapshot::take_with(&path, 5, &mut || ()).is_ok());
        std::fs::write(with_suffix(&path, "-wal"), b"1").unwrap();
        assert!(Snapshot::take_with(&path, 5, &mut || ()).is_err());
        assert!(Snapshot::take(dir.path()).is_err());
        assert!(Snapshot::take(&dir.path().join("none")).is_err());
    }
}
