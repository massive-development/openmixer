//! Finds an Engine DJ library: a folder `Engine Library` with the database `Database2/m.db`.

use crate::error::ImportError;
use std::path::{Path, PathBuf};

const LIBRARY_NAME: &str = "Engine Library";
const DATABASE_FOLDER: &str = "Database2";
const DATABASE_NAME: &str = "m.db";

/// The absolute library folder for a chosen library folder, `Database2` folder or `m.db` file.
pub fn library_folder(chosen: &Path) -> Option<PathBuf> {
    let chosen = std::path::absolute(chosen).ok()?;
    if chosen.is_dir() {
        // The name alone is enough, so a folder without a database gets a clear error.
        let is_library = is_named(&chosen, LIBRARY_NAME) || database_file(&chosen).is_file();
        return if is_library {
            Some(chosen)
        } else {
            parent_of_database_folder(&chosen)
        };
    }
    let parent = chosen.parent()?;
    if !is_named(&chosen, DATABASE_NAME) || !chosen.is_file() {
        return None;
    }
    // An `m.db` right in the library folder belongs to version 1; it gets its own error below.
    let is_version_1 = is_named(parent, LIBRARY_NAME);
    let version_1 = is_version_1.then(|| parent.to_path_buf());
    parent_of_database_folder(parent).or(version_1)
}

/// The database of a library folder, or why there is none.
pub fn find_database(library: &Path) -> Result<PathBuf, ImportError> {
    let path = database_file(library);
    if !path.exists() && library.join(DATABASE_NAME).is_file() {
        return Err(ImportError::Unsupported {
            what: "Engine Prime 1; open it once with Engine DJ 2 or later".to_owned(),
        });
    }
    Ok(path)
}

pub fn database_folder(library: &Path) -> PathBuf {
    library.join(DATABASE_FOLDER)
}

fn database_file(library: &Path) -> PathBuf {
    database_folder(library).join(DATABASE_NAME)
}

fn parent_of_database_folder(folder: &Path) -> Option<PathBuf> {
    let is_database_folder = is_named(folder, DATABASE_FOLDER);
    folder
        .parent()
        .filter(|_| is_database_folder)
        .map(PathBuf::from)
}

fn is_named(path: &Path, name: &str) -> bool {
    path.file_name().is_some_and(|n| n == name)
}
