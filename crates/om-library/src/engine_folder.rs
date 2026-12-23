//! Finds an Engine DJ library: a folder `Engine Library` with the database `Database2/m.db`.

use crate::error::ImportError;
use std::path::{Component, Path, PathBuf};

const LIBRARY_NAME: &str = "Engine Library";
const DATABASE_FOLDER: &str = "Database2";
const DATABASE_NAME: &str = "m.db";

/// The absolute library folder for a chosen library folder, `Database2` folder or `m.db` file.
pub fn library_folder(chosen: &Path) -> Option<PathBuf> {
    let chosen = normalized(chosen)?;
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

/// Absolute and without `.` or `..`, so the folders above the library and the climb guard name
/// the same drive. `None` when `..` leaves the root.
fn normalized(path: &Path) -> Option<PathBuf> {
    let absolute = std::path::absolute(path).ok()?;
    let mut out = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => out.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    return None;
                }
            }
            Component::Normal(part) => out.push(part),
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn a_chosen_folder_is_normalized_before_looking_at_its_name() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("sub")).unwrap();
        fs::create_dir_all(dir.path().join("Engine Library/Database2")).unwrap();
        let library = dir.path().join("Engine Library");
        let through = dir.path().join("sub/../Engine Library");
        assert_eq!(library_folder(&through), Some(library.clone()));
        let database = library.join("Database2");
        assert_eq!(library_folder(&database.join("..")), Some(library));
        assert_eq!(
            normalized(Path::new("/Volumes/USB/../x")),
            Some(PathBuf::from("/Volumes/x"))
        );
        assert_eq!(normalized(Path::new("/..")), None);
    }
}
