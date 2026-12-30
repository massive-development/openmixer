//! Which file the live map came from and which files would not load, so that a save never destroys
//! bindings the live map does not hold.

use crate::midi::error::MidiError;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

/// How many set-aside copies of one file are kept before a save is refused.
const MAX_COPIES: usize = 100;

/// Why a map file would not load, and where a save put the old file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadFailure {
    pub reason: String,
    pub kept_as: Option<PathBuf>,
}

#[derive(Default)]
pub(crate) struct MapFiles {
    /// The file the live map was last read from or written to.
    source: Option<PathBuf>,
    failed: HashMap<PathBuf, LoadFailure>,
}

impl MapFiles {
    pub(crate) fn loaded(&mut self, path: &Path) {
        self.failed.remove(path);
        self.source = Some(path.to_path_buf());
    }

    pub(crate) fn refused(&mut self, path: &Path, reason: String) {
        let failure = LoadFailure {
            reason,
            kept_as: None,
        };
        self.failed.insert(path.to_path_buf(), failure);
        self.source.take_if(|source| source == path);
    }

    pub(crate) fn saved(&mut self, path: &Path) {
        self.source = Some(path.to_path_buf());
    }

    pub(crate) fn failure(&self, path: &Path) -> Option<LoadFailure> {
        self.failed.get(path).cloned()
    }

    /// Copies `path` aside when the live map does not hold its content: `.bad` for a file that
    /// would not load, `.old` for one that was never loaded.
    pub(crate) fn keep_foreign(&mut self, path: &Path) -> Result<(), MidiError> {
        if !path.is_file() || self.source.as_deref() == Some(path) {
            return Ok(());
        }
        match self.failed.get_mut(path) {
            Some(failure) => failure.kept_as = Some(copy_aside(path, "bad")?),
            None => {
                copy_aside(path, "old")?;
            }
        }
        Ok(())
    }
}

/// Copies `path` to the first free `<path>.<suffix>[n]`; an earlier copy is never overwritten.
fn copy_aside(path: &Path, suffix: &str) -> Result<PathBuf, MidiError> {
    for n in 0..MAX_COPIES {
        let mut name = path.as_os_str().to_owned();
        name.push(format!(".{suffix}"));
        if n > 0 {
            name.push(n.to_string());
        }
        let target = PathBuf::from(name);
        if !target.exists() {
            fs::copy(path, &target)?;
            return Ok(target);
        }
    }
    Err(MidiError::Invalid(format!(
        "{} already has {MAX_COPIES} kept copies; remove some",
        path.display()
    )))
}
