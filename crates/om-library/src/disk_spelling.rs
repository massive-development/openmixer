//! The name the disk has for a path. On a case-insensitive filesystem (macOS, Windows) another
//! program's library can spell a file differently from a folder scan, and the same file would be
//! listed twice.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Component, Path, PathBuf};

/// Whether two paths open the same file.
type SameFile = fn(&Path, &Path) -> bool;

/// Spells paths as their folders list them; each folder is listed once.
pub(crate) struct DiskSpelling {
    listed: HashMap<PathBuf, Vec<OsString>>,
    same: SameFile,
}

impl Default for DiskSpelling {
    fn default() -> Self {
        Self::with(|a, b| same_file::is_same_file(a, b).unwrap_or(false))
    }
}

impl DiskSpelling {
    fn with(same: SameFile) -> Self {
        Self {
            listed: HashMap::new(),
            same,
        }
    }

    /// `path` as the disk spells it; unchanged when it names no file.
    pub(crate) fn of(&mut self, path: &Path) -> PathBuf {
        if !path.is_absolute() || !path.exists() {
            return path.to_path_buf();
        }
        let mut spelled = PathBuf::new();
        for component in path.components() {
            match component {
                Component::Normal(name) => {
                    let found = self.entry(&spelled, name);
                    spelled.push(found);
                }
                other => spelled.push(other.as_os_str()),
            }
        }
        spelled
    }

    /// The entry of `folder` that `name` opens; `name` itself when the folder cannot say.
    fn entry(&mut self, folder: &Path, name: &OsStr) -> OsString {
        let entries = self.listed.entry(folder.to_path_buf()).or_insert_with(|| {
            fs::read_dir(folder)
                .map(|list| list.flatten().map(|e| e.file_name()).collect())
                .unwrap_or_default()
        });
        if entries.iter().any(|e| e == name) {
            return name.to_owned();
        }
        // why: the filesystem, not a case-folding rule of ours, decides what is the same name
        let wanted = folder.join(name);
        entries
            .iter()
            .find(|e| (self.same)(&folder.join(e), &wanted))
            .map_or_else(|| name.to_owned(), Clone::clone)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Stands in for a case-insensitive filesystem.
    fn any_case(a: &Path, b: &Path) -> bool {
        a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
    }

    #[test]
    fn a_path_is_spelled_as_its_folders_list_it() {
        let dir = tempfile::tempdir().expect("dir");
        let folder = dir.path().join("Music");
        fs::create_dir(&folder).expect("folder");
        let song = folder.join("Song.mp3");
        fs::write(&song, b"x").expect("file");
        let mut spelling = DiskSpelling::default();
        assert_eq!(spelling.of(&song), song);
        let gone = folder.join("gone.mp3");
        assert_eq!(spelling.of(&gone), gone);
        // On this filesystem another case names no file, so only the matcher is left to test.
        let mut insensitive = DiskSpelling::with(any_case);
        assert_eq!(
            insensitive.entry(&folder, OsStr::new("song.MP3")),
            OsString::from("Song.mp3")
        );
        assert_eq!(
            insensitive.entry(&folder, OsStr::new("other.mp3")),
            OsString::from("other.mp3")
        );
    }
}
