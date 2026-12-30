//! Remembers which plugin file was being opened, so a plugin that crashes or hangs the app while it
//! loads is skipped on the next start instead of blocking every start.
//!
//! Before a file is opened its path goes into the marker file `plugin-loading`, removed afterwards.
//! A marker found at start-up means that file took the app down: it moves to
//! `plugin-quarantine.json` and is skipped until the user asks to try it again.

use std::collections::BTreeSet;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

const MARKER: &str = "plugin-loading";
const LIST: &str = "plugin-quarantine.json";

#[derive(Debug)]
pub struct LoadGuard {
    marker: PathBuf,
    list: PathBuf,
    skipped: BTreeSet<PathBuf>,
}

impl LoadGuard {
    /// Reads the guard files in `dir`; a marker left by the last run quarantines its file. Also
    /// returns a line for anything that could not be read or written.
    pub fn open(dir: &Path) -> (Self, Vec<String>) {
        let mut guard = Self {
            marker: dir.join(MARKER),
            list: dir.join(LIST),
            skipped: BTreeSet::new(),
        };
        let mut issues = Vec::new();
        match fs::read_to_string(&guard.list) {
            Ok(text) => match serde_json::from_str::<Vec<PathBuf>>(&text) {
                Ok(list) => guard.skipped.extend(list),
                Err(error) => issues.push(format!("{}: {error}", guard.list.display())),
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => issues.push(format!("{}: {error}", guard.list.display())),
        }
        if let Ok(path) = fs::read_to_string(&guard.marker) {
            if !path.is_empty() {
                guard.skipped.insert(PathBuf::from(path));
                if let Err(error) = guard.save() {
                    issues.push(format!("{}: {error}", guard.list.display()));
                    return (guard, issues);
                }
            }
            guard.end();
        }
        (guard, issues)
    }

    /// Files skipped because they took the app down while loading.
    pub fn skipped(&self) -> impl Iterator<Item = &Path> {
        self.skipped.iter().map(PathBuf::as_path)
    }

    pub fn is_skipped(&self, file: &Path) -> bool {
        self.skipped.contains(file)
    }

    /// Writes the marker for `file` and waits until it is on disk.
    pub fn begin(&self, file: &Path) -> io::Result<()> {
        if let Some(dir) = self.marker.parent() {
            fs::create_dir_all(dir)?;
        }
        let mut marker = fs::File::create(&self.marker)?;
        marker.write_all(file.to_string_lossy().as_bytes())?;
        marker.sync_all()
    }

    /// The file opened without taking the app down.
    pub fn end(&self) {
        // A marker that cannot be removed only costs the user one "Try again".
        let _ = fs::remove_file(&self.marker);
    }

    /// Lets `file` load again.
    pub fn forgive(&mut self, file: &Path) -> io::Result<()> {
        if self.skipped.remove(file) {
            self.save()?;
        }
        Ok(())
    }

    fn save(&self) -> io::Result<()> {
        if let Some(dir) = self.list.parent() {
            fs::create_dir_all(dir)?;
        }
        let text = serde_json::to_string(&self.skipped).map_err(io::Error::other)?;
        let partial = self.list.with_extension("json.tmp");
        fs::write(&partial, text)?;
        fs::rename(partial, &self.list)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_marker_left_behind_quarantines_its_file_until_it_is_forgiven() {
        let dir = tempfile::tempdir().expect("temp dir");
        let bad = Path::new("/plugins/crash.clap");
        let (first, issues) = LoadGuard::open(dir.path());
        assert!(issues.is_empty() && !first.is_skipped(bad));
        first.begin(bad).expect("marker");
        // The app dies here: no `end`.

        let (second, _) = LoadGuard::open(dir.path());
        assert!(second.is_skipped(bad));
        drop(second);
        let (mut third, _) = LoadGuard::open(dir.path());
        assert_eq!(third.skipped().collect::<Vec<_>>(), [bad], "kept");
        third.forgive(bad).expect("saved");
        assert!(!LoadGuard::open(dir.path()).0.is_skipped(bad));
    }

    #[test]
    fn a_load_that_returns_leaves_nothing() {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = Path::new("/plugins/fine.clap");
        let (guard, _) = LoadGuard::open(dir.path());
        guard.begin(file).expect("marker");
        guard.end();
        assert!(!LoadGuard::open(dir.path()).0.is_skipped(file));
    }
}
