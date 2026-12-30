//! Where CLAP plugins are looked for. Scanning runs plugin initialisers, so the standard system
//! folders are scanned only after the user accepted the first-run prompt (ADR 0007, decision 6).

use std::collections::HashSet;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// File extension of a CLAP plugin.
pub const CLAP_EXTENSION: &str = "clap";
/// How far below a scanned folder files are looked for (vendor and product folders).
pub const MAX_DEPTH: usize = 4;

/// The folders to scan. `user_folder` is the plugin folder setting and is always scanned; the
/// standard CLAP folders only when `scan_standard_paths` is true.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClapSearch {
    pub user_folder: Option<PathBuf>,
    pub scan_standard_paths: bool,
}

impl ClapSearch {
    /// The standard CLAP folders for this platform given the user's home (`~/.clap`,
    /// `/usr/lib/clap`), then those in `CLAP_PATH`.
    pub fn standard_paths(home: Option<&Path>) -> Vec<PathBuf> {
        Self::standard_paths_with(home, std::env::var_os("CLAP_PATH").as_deref())
    }

    fn standard_paths_with(home: Option<&Path>, clap_path: Option<&OsStr>) -> Vec<PathBuf> {
        let mut paths = Vec::new();
        if cfg!(target_os = "linux") {
            paths.extend(home.map(|h| h.join(".clap")));
            paths.push(PathBuf::from("/usr/lib/clap"));
        }
        let extra = clap_path.into_iter().flat_map(std::env::split_paths);
        paths.extend(extra.filter(|p| !p.as_os_str().is_empty()));
        paths
    }

    /// Folders to scan, in order: the user folder, then the standard ones when allowed.
    pub fn folders(&self, home: Option<&Path>) -> Vec<PathBuf> {
        let mut folders: Vec<PathBuf> = self.user_folder.iter().cloned().collect();
        if self.scan_standard_paths {
            folders.extend(Self::standard_paths(home));
        }
        folders
    }

    /// The `.clap` files under the folders, sorted per folder. A file reached twice (a link, a
    /// folder listed twice) is listed once, at the first place it was found.
    pub fn candidates(&self, home: Option<&Path>) -> Vec<PathBuf> {
        let mut seen = HashSet::new();
        self.folders(home)
            .iter()
            .flat_map(|dir| clap_files(dir))
            .filter(|file| {
                seen.insert(std::fs::canonicalize(file).unwrap_or_else(|_| file.clone()))
            })
            .collect()
    }
}

/// The `.clap` files in `dir` and up to [`MAX_DEPTH`] folders below it. Links to files are
/// followed; links to folders are not, so a loop cannot trap the scan. A folder that does not exist
/// has none.
pub fn clap_files(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    collect(dir, MAX_DEPTH, &mut found);
    found.sort();
    found
}

fn collect(dir: &Path, depth: usize, found: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if kind.is_dir() {
            if depth > 0 {
                collect(&path, depth - 1, found);
            }
        } else if path.extension().is_some_and(|e| e == CLAP_EXTENSION) && path.is_file() {
            // `is_file` follows a link and is false for one that points nowhere or at a folder.
            found.push(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standard_folders_are_scanned_only_after_consent() {
        let home = Path::new("/home/u");
        let mut search = ClapSearch {
            user_folder: Some(PathBuf::from("/plugins")),
            scan_standard_paths: false,
        };
        assert_eq!(search.folders(Some(home)), [PathBuf::from("/plugins")]);
        search.scan_standard_paths = true;
        let folders = search.folders(Some(home));
        if cfg!(target_os = "linux") {
            assert_eq!(
                folders,
                [
                    PathBuf::from("/plugins"),
                    PathBuf::from("/home/u/.clap"),
                    PathBuf::from("/usr/lib/clap")
                ]
            );
        }
    }

    #[test]
    fn subfolders_and_file_links_are_searched_once_to_a_depth() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        let deep = root.join("a/b/c/d");
        std::fs::create_dir_all(deep.join("e")).expect("dirs");
        std::fs::write(deep.join("four.clap"), b"x").expect("write");
        std::fs::write(deep.join("e/five.clap"), b"x").expect("write");
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            symlink(deep.join("four.clap"), root.join("link.clap")).expect("link");
            symlink(root, root.join("a/loop")).expect("folder link");
            symlink(root.join("gone"), root.join("dangling.clap")).expect("link");
        }
        let search = ClapSearch {
            user_folder: Some(root.to_owned()),
            scan_standard_paths: false,
        };
        let found = search.candidates(None);
        assert_eq!(found.len(), 1, "one real file within reach: {found:?}");
    }

    #[test]
    fn clap_path_adds_folders_to_the_standard_ones() {
        let paths = std::env::join_paths(["/opt/clap", "/srv/clap"]).expect("join");
        let found = ClapSearch::standard_paths_with(None, Some(&paths));
        assert!(found.ends_with(&[PathBuf::from("/opt/clap"), PathBuf::from("/srv/clap")]));
    }

    #[test]
    fn only_clap_files_are_candidates() {
        let dir = tempfile::tempdir().expect("tempdir");
        for name in ["b.clap", "a.clap", "c.so", "d.txt"] {
            std::fs::write(dir.path().join(name), b"x").expect("write");
        }
        let names: Vec<_> = clap_files(dir.path())
            .iter()
            .map(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("")
                    .to_owned()
            })
            .collect();
        assert_eq!(names, ["a.clap", "b.clap"]);
        assert!(clap_files(&dir.path().join("missing")).is_empty());
    }
}
