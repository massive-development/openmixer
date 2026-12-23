//! What the place of a foreign library's folder says about its drive. Shared by the formats that
//! store paths without one (Serato, Engine DJ).

/// Enough files to outvote a few deleted ones, few enough to check on a slow disk.
const SAMPLE_FILES: usize = 64;

/// The drive root above `folder`, without its final separator (`""` for `/`); `None` when the
/// place is not one of the usual ones. `folder` is absolute, with forward slashes.
pub fn known_drive(folder: &str) -> Option<String> {
    let parts: Vec<&str> = folder.trim_end_matches('/').split('/').collect();
    let parent = &parts[..parts.len().saturating_sub(1)];
    let depth = match parent {
        [drive, ..] if drive.ends_with(':') => 1,
        ["", "", _host, _share, ..] => 4,
        ["", "Volumes", _name, ..] => 3,
        [root @ .., "Users", _user, "Music"] => root.len(),
        _ => return None,
    };
    Some(parent[..depth].join("/"))
}

pub fn forward_slashes(folder: &str) -> String {
    let is_windows = folder.starts_with("\\\\") || folder.as_bytes().get(1) == Some(&b':');
    if is_windows {
        folder.replace('\\', "/")
    } else {
        folder.to_owned()
    }
}

/// True for a path component that means the same thing on Windows as on Unix. Windows drops
/// trailing spaces and dots from a component, so `.. `, `.. .` and `...` name a parent, and
/// `a. ` names `a`. Empty components are separators and are left to the caller.
pub fn safe_component(part: &str) -> bool {
    !part.contains([':', '\0']) && (part.is_empty() || !part.ends_with([' ', '.']))
}

/// Spread over the whole list, because one album may be gone while the rest is there.
pub fn sample_of<'a>(paths: &[&'a str]) -> Vec<&'a str> {
    let step = paths.len().div_ceil(SAMPLE_FILES).max(1);
    paths.iter().step_by(step).copied().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_windows_paths_change_separators() {
        assert_eq!(forward_slashes("E:\\_Serato_"), "E:/_Serato_");
        assert_eq!(forward_slashes("/odd\\name"), "/odd\\name");
    }

    #[test]
    fn unusual_places_have_no_known_drive() {
        assert_eq!(known_drive("/media/dj/USB/Library"), None);
        assert_eq!(known_drive("/Library"), None);
        assert_eq!(known_drive("/Users/dj/Music/Library").unwrap(), "");
    }

    #[test]
    fn components_windows_would_rewrite_are_unsafe() {
        for bad in [".. ", ".. .", "...", "a. ", "a...", "dir ", ". "] {
            assert!(!safe_component(bad), "{bad:?}");
        }
        for good in ["", "a", "a.b", "..a", ".hidden", "Music"] {
            assert!(safe_component(good), "{good:?}");
        }
    }

    #[test]
    fn the_sample_is_bounded() {
        let paths = vec!["a"; 100_000];
        assert!(sample_of(&paths).len() <= SAMPLE_FILES);
        assert_eq!(sample_of(&["a", "b"]), ["a", "b"]);
    }
}
