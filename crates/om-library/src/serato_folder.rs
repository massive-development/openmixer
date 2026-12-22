//! Finds and reads the files of a `_Serato_` library folder. Read-only, and every read is capped.

use crate::error::ImportError;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

const FOLDER_NAME: &str = "_Serato_";
const DATABASE_NAME: &str = "database V2";
/// About 1 KB per track, so room for a quarter of a million tracks.
const MAX_FILE_BYTES: u64 = 256 * 1024 * 1024;
const MAX_LISTED_FILES: usize = 20_000;

/// The library folder of a chosen `_Serato_` folder or of the `database V2` file inside it.
pub fn library_folder(chosen: &Path) -> Option<PathBuf> {
    let named = |name| chosen.file_name().is_some_and(|n| n == name);
    if chosen.is_dir() {
        // The name alone is enough, so a folder without a database gets a clear read error.
        let is_library = named(FOLDER_NAME) || chosen.join(DATABASE_NAME).is_file();
        return is_library.then(|| chosen.to_path_buf());
    }
    let is_database = named(DATABASE_NAME) && chosen.is_file();
    is_database.then(|| {
        std::path::absolute(chosen)
            .ok()?
            .parent()
            .map(PathBuf::from)
    })?
}

pub fn read_database_file(folder: &Path) -> Result<Vec<u8>, ImportError> {
    let path = folder.join(DATABASE_NAME);
    read_capped(&path).map_err(|source| ImportError::Io { path, source })
}

/// Fails for anything but a regular file up to the size cap.
pub fn read_capped(path: &Path) -> std::io::Result<Vec<u8>> {
    read_up_to(path, MAX_FILE_BYTES)
}

fn read_up_to(path: &Path, limit: u64) -> std::io::Result<Vec<u8>> {
    if !std::fs::metadata(path)?.is_file() {
        return Err(std::io::Error::other("not a regular file"));
    }
    let mut data = Vec::new();
    // One byte more than allowed, to tell a full file from a longer one.
    let read = File::open(path)?.take(limit + 1).read_to_end(&mut data)?;
    if read as u64 > limit {
        return Err(std::io::Error::other("file is too large"));
    }
    Ok(data)
}

/// Files with `extension` in the subfolder `name`, sorted by name; empty when there is none. The
/// folder's capitals differ between descriptions, so case is ignored.
pub fn files_in(folder: &Path, name: &str, extension: &str) -> Vec<PathBuf> {
    let Some(subfolder) = entries(folder).find(|p| name_is(p, name)) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries(&subfolder)
        .filter(|p| {
            p.extension()
                .is_some_and(|e| e.eq_ignore_ascii_case(extension))
        })
        .take(MAX_LISTED_FILES)
        .collect();
    files.sort();
    files
}

fn name_is(path: &Path, name: &str) -> bool {
    path.file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case(name))
}

fn entries(folder: &Path) -> impl Iterator<Item = PathBuf> {
    let listing = std::fs::read_dir(folder).ok().into_iter().flatten();
    listing.filter_map(|entry| Some(entry.ok()?.path()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_over_the_limit_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("crate");
        std::fs::write(&file, b"12345").unwrap();
        assert_eq!(read_up_to(&file, 5).unwrap(), b"12345");
        assert!(read_up_to(&file, 4).is_err());
        assert!(read_up_to(dir.path(), 5).is_err());
    }
}
