//! Turns Engine DJ's relative track paths into local ones. They start at the `Engine Library`
//! folder and usually leave it (`../Music/a.mp3`), but never the drive: each drive has its own
//! database.

use crate::engine_folder::database_folder;
use crate::file_url::local_path;
use crate::library_drive::{forward_slashes, known_drive, safe_component, sample_of};
use std::path::Path;

/// The folder the stored paths start at.
pub struct PathBase {
    /// Without a final separator.
    drive: String,
    /// Folders from the drive to the base.
    folders: Vec<String>,
    /// False when none of the sampled files exists, so the base is only a guess.
    pub confirmed: bool,
}

impl PathBase {
    /// One description says the paths start at `Database2` instead, so existing files decide; a
    /// tie goes to the library folder.
    pub fn find(library: &Path, stored: &[&str]) -> Self {
        let sample = sample_of(stored);
        let mut base = Self::new(library);
        let found = base.count_existing(&sample);
        base.confirmed = found > 0 || sample.is_empty();
        if found == sample.len() {
            return base;
        }
        let mut other = Self::new(&database_folder(library));
        if other.count_existing(&sample) > found {
            other.confirmed = true;
            return other;
        }
        base
    }

    /// `folder` is absolute.
    fn new(folder: &Path) -> Self {
        let folder = forward_slashes(&folder.to_string_lossy());
        let drive = known_drive(&folder).unwrap_or_else(|| mount_point(&folder));
        let below = folder.strip_prefix(&drive).unwrap_or(&folder);
        let folders = below.split('/').filter(|p| !p.is_empty());
        Self {
            folders: folders.map(str::to_owned).collect(),
            drive,
            confirmed: false,
        }
    }

    /// `None` when the path is empty, absolute, or climbs above the drive.
    pub fn local_path(&self, stored: &str) -> Option<String> {
        let is_absolute =
            stored.starts_with(['/', '\\']) || stored.as_bytes().get(1) == Some(&b':');
        if stored.is_empty() || is_absolute || stored.contains('\0') {
            return None;
        }
        let mut parts: Vec<&str> = self.folders.iter().map(String::as_str).collect();
        for part in stored.split(['/', '\\']) {
            match part {
                "" | "." => {}
                ".." => drop(parts.pop()?),
                // Windows also reads backslashes as separators and drops trailing spaces and dots.
                _ if !safe_component(part) => return None,
                _ => parts.push(part),
            }
        }
        local_path(&format!("{}/{}", self.drive, parts.join("/")))
    }

    fn count_existing(&self, sample: &[&str]) -> usize {
        let exists = |stored: &&&str| {
            self.local_path(stored)
                .is_some_and(|p| Path::new(&p).is_file())
        };
        sample.iter().filter(exists).count()
    }
}

/// Where Linux mounts other drives, else the system root.
fn mount_point(folder: &str) -> String {
    let parts: Vec<&str> = folder.split('/').collect();
    let depth = match parts.as_slice() {
        ["", "run", "media", _user, _drive, _, ..] => 5,
        ["", "media", _user, _drive, _, ..] => 4,
        ["", "mnt", _drive, _, ..] => 3,
        _ => return String::new(),
    };
    parts[..depth].join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resolve(library: &str, stored: &str) -> Option<String> {
        let path = PathBase::new(Path::new(library)).local_path(stored)?;
        Some(path.replace('\\', "/"))
    }

    #[test]
    fn paths_start_at_the_library_folder() {
        for (library, stored, expected) in [
            (
                "/Users/dj/Music/Engine Library",
                "../a.mp3",
                "/Users/dj/Music/a.mp3",
            ),
            (
                "/Users/dj/Music/Engine Library",
                "../../../x/a.mp3",
                "/Users/x/a.mp3",
            ),
            (
                "/Volumes/USB/Engine Library",
                "Music/a.mp3",
                "/Volumes/USB/Engine Library/Music/a.mp3",
            ),
            (
                "/Volumes/USB/Engine Library",
                "../a/./b//c.mp3",
                "/Volumes/USB/a/b/c.mp3",
            ),
            (
                "C:/Users/dj/Music/Engine Library",
                "../../../../x/a.mp3",
                "C:/x/a.mp3",
            ),
            (
                "//nas/share/Engine Library",
                "../a.mp3",
                "//nas/share/a.mp3",
            ),
            (
                "/media/dj/USB/Engine Library",
                "../a.mp3",
                "/media/dj/USB/a.mp3",
            ),
            (
                "/mnt/c/Users/dj/Music/Engine Library",
                "../../../../a.mp3",
                "/mnt/c/a.mp3",
            ),
            ("/srv/Engine Library", "../../x/a.mp3", "/x/a.mp3"),
        ] {
            assert_eq!(
                resolve(library, stored).as_deref(),
                Some(expected),
                "{library} {stored}"
            );
        }
    }

    #[test]
    fn paths_stay_on_the_drive() {
        for (library, climb) in [
            ("/Users/dj/Music/Engine Library", 4),
            ("/Volumes/USB/Engine Library", 1),
            ("C:/Users/dj/Music/Engine Library", 4),
            ("//nas/share/Engine Library", 1),
            ("/media/dj/USB/Engine Library", 1),
            ("/run/media/dj/USB/Engine Library", 1),
            ("/mnt/usb/Engine Library", 1),
        ] {
            let path = |levels| format!("{}a.mp3", "../".repeat(levels));
            assert!(resolve(library, &path(climb)).is_some(), "{library}");
            assert_eq!(resolve(library, &path(climb + 1)), None, "{library}");
        }
    }

    #[test]
    fn unusable_paths_are_refused() {
        for bad in [
            "",
            "/etc/passwd",
            "C:/a",
            "\\\\nas\\a",
            "a\\..\\..\\..\\b",
            "a/.. /b",
            "a/.. ./b",
            "a/.../b",
            "a/foo. /b",
            "a/foo ",
            "a\\.. \\b",
            "a\0b",
        ] {
            assert_eq!(resolve("/Volumes/USB/Engine Library", bad), None, "{bad:?}");
        }
        for good in ["../..a.mp3", "Music/a.b.mp3", ".hidden/a"] {
            assert!(
                resolve("/Volumes/USB/Engine Library", good).is_some(),
                "{good:?}"
            );
        }
    }
}
