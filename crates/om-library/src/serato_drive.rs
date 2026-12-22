//! Turns Serato's drive-relative paths into local ones. Serato keeps a `_Serato_` folder in the
//! user's Music folder for the system drive and at the root of every other drive, so the place of
//! the folder gives the drive. When some listed files exist, they decide instead: that covers moved
//! Music folders and disks mounted at unusual places.

use crate::file_url::local_path;
use std::path::Path;

/// Enough files to outvote a few deleted ones, few enough to check on a slow disk.
const SAMPLE_FILES: usize = 64;

/// A drive root without its final separator (`""` for `/`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriveRoot {
    root: String,
    /// False when none of the sampled files exists, so the root is only a guess.
    pub confirmed: bool,
}

impl DriveRoot {
    /// `folder` is the absolute path of the `_Serato_` folder.
    pub fn find(folder: &Path, relative_paths: &[&str]) -> Self {
        let folder = forward_slashes(&folder.to_string_lossy());
        let sample = sample_of(relative_paths);
        let mut best = (usual_root(&folder), 0);
        best.1 = count_existing(&best.0, &sample);
        for candidate in ancestors(&folder) {
            // A full match cannot be beaten, so the usual layout costs one pass.
            if best.1 == sample.len() {
                break;
            }
            let found = count_existing(candidate, &sample);
            if found > best.1 {
                best = (candidate.to_owned(), found);
            }
        }
        Self {
            root: best.0,
            confirmed: best.1 > 0 || sample.is_empty(),
        }
    }

    pub fn local_path(&self, relative: &str) -> Option<String> {
        join(&self.root, relative)
    }

    /// For messages.
    pub fn display(&self) -> &str {
        if self.root.is_empty() {
            "/"
        } else {
            &self.root
        }
    }
}

/// The stored path without leading slashes; `None` when it is empty, absolute or climbs upwards.
pub fn relative_path(stored: &str) -> Option<String> {
    let path = stored.trim_start_matches('/');
    let is_drive_path = path.as_bytes().get(1) == Some(&b':');
    let climbs = path.split(['/', '\\']).any(|part| part == "..");
    let usable = !path.is_empty() && !is_drive_path && !climbs && !path.contains('\0');
    usable.then(|| path.to_owned())
}

fn join(root: &str, relative: &str) -> Option<String> {
    local_path(&format!("{root}/{relative}"))
}

fn forward_slashes(folder: &str) -> String {
    let is_windows = folder.starts_with("\\\\") || folder.as_bytes().get(1) == Some(&b':');
    if is_windows {
        folder.replace('\\', "/")
    } else {
        folder.to_owned()
    }
}

/// The root the folder's place implies, before looking at any file.
fn usual_root(folder: &str) -> String {
    let parts: Vec<&str> = folder.trim_end_matches('/').split('/').collect();
    let parent = &parts[..parts.len().saturating_sub(1)];
    let depth = match parent {
        [drive, ..] if drive.ends_with(':') => 1,
        ["", "", _host, _share, ..] => 4,
        ["", "Volumes", _name, ..] => 3,
        [root @ .., "Users", _user, "Music"] => root.len(),
        _ => parent.len(),
    };
    parent[..depth].join("/")
}

/// Every folder above `folder`, nearest first, ending with `""` for `/`.
fn ancestors(folder: &str) -> impl Iterator<Item = &str> {
    std::iter::successors(parent_of(folder), |p| parent_of(p))
}

fn parent_of(path: &str) -> Option<&str> {
    path.rfind('/').map(|at| &path[..at])
}

/// Spread over the whole list, because one album may be gone while the rest is there.
fn sample_of<'a>(paths: &[&'a str]) -> Vec<&'a str> {
    let step = paths.len().div_ceil(SAMPLE_FILES).max(1);
    paths.iter().step_by(step).copied().collect()
}

fn count_existing(root: &str, sample: &[&str]) -> usize {
    let exists = |path: &&&str| join(root, path).is_some_and(|p| Path::new(&p).is_file());
    sample.iter().filter(exists).count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_folder_place_gives_the_drive() {
        for (folder, root) in [
            ("C:/Users/dj/Music/_Serato_", "C:"),
            ("D:/Media/Music/_Serato_", "D:"),
            ("E:/_Serato_", "E:"),
            ("//nas/share/_Serato_", "//nas/share"),
            ("/Users/dj/Music/_Serato_", ""),
            ("/Volumes/USB/_Serato_", "/Volumes/USB"),
            (
                "/Volumes/Old Mac/Users/dj/Music/_Serato_",
                "/Volumes/Old Mac",
            ),
            ("/media/dj/USB/_Serato_", "/media/dj/USB"),
            ("/run/media/dj/USB/_Serato_", "/run/media/dj/USB"),
            ("/mnt/c/Users/dj/Music/_Serato_", "/mnt/c"),
            ("/_Serato_", ""),
        ] {
            assert_eq!(usual_root(folder), root, "{folder}");
        }
        assert_eq!(forward_slashes("E:\\_Serato_"), "E:/_Serato_");
        assert_eq!(forward_slashes("/odd\\name"), "/odd\\name");
    }

    #[test]
    fn existing_files_outvote_the_usual_place() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.mp3"), "").unwrap();
        let folder = dir.path().join("Home/Music/_Serato_");
        let drive = DriveRoot::find(&folder, &["a.mp3", "gone.mp3"]);
        assert!(drive.confirmed);
        let expected = dir.path().join("a.mp3");
        assert_eq!(
            drive.local_path("a.mp3").unwrap(),
            expected.to_string_lossy()
        );
    }

    #[test]
    fn a_root_without_files_is_marked_as_a_guess() {
        let folder = Path::new("/Volumes/No Such Disk/_Serato_");
        let drive = DriveRoot::find(folder, &["a.mp3"]);
        assert!(!drive.confirmed);
        assert_eq!(drive.display(), "/Volumes/No Such Disk");
        assert!(DriveRoot::find(folder, &[]).confirmed);
    }

    #[test]
    fn stored_paths_stay_below_the_drive() {
        assert_eq!(relative_path("/Music/a.mp3").unwrap(), "Music/a.mp3");
        assert_eq!(relative_path("Music/..a.mp3").unwrap(), "Music/..a.mp3");
        for bad in ["", "/", "../a", "a/../b", "a\\..\\b", "C:/a", "a\0b"] {
            assert_eq!(relative_path(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn the_sample_is_bounded() {
        let paths = vec!["a"; 100_000];
        assert!(sample_of(&paths).len() <= SAMPLE_FILES);
        assert_eq!(sample_of(&["a", "b"]), ["a", "b"]);
    }
}
