//! An advisory lock that keeps a second copy of the app off a file the first one is using.

use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};

/// Held until dropped; the system releases it when the process ends, so a crash leaves nothing
/// to clean up. The lock file itself stays.
#[derive(Debug)]
pub struct FileLock {
    _file: File,
}

impl FileLock {
    /// Locks `<target>.lock`. `Ok(None)` when someone else holds it.
    pub fn beside(target: &Path) -> io::Result<Option<Self>> {
        let mut name = target.as_os_str().to_owned();
        name.push(".lock");
        let path = PathBuf::from(name);
        if let Some(folder) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(folder)?;
        }
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path)?;
        match file.try_lock() {
            Ok(()) => Ok(Some(Self { _file: file })),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(error)) => Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_holder_is_refused_until_the_first_lets_go() {
        let dir = tempfile::tempdir().expect("dir");
        let target = dir.path().join("new/library.db");
        let first = FileLock::beside(&target).expect("lock").expect("free");
        assert!(FileLock::beside(&target).expect("lock").is_none());
        drop(first);
        assert!(FileLock::beside(&target).expect("lock").is_some());
    }
}
