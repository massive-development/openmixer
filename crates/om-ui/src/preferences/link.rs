//! The `link` preferences section: Ableton Link output. Off until the user turns it on.

use super::{bool_or, int_or};
use serde_json::{Map, Value};

/// Largest timing offset either way, in milliseconds.
pub const MAX_LINK_OFFSET_MS: i16 = 500;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LinkPrefs {
    pub enabled: bool,
    /// Milliseconds the shared beat is moved later (negative = earlier).
    pub offset_ms: i16,
}

pub(super) fn write(l: &LinkPrefs) -> Map<String, Value> {
    let mut s = Map::new();
    s.insert("enabled".into(), l.enabled.into());
    s.insert("offsetMs".into(), l.offset_ms.into());
    s
}

pub(super) fn read(s: &Map<String, Value>, l: &mut LinkPrefs) {
    let max = i64::from(MAX_LINK_OFFSET_MS);
    l.enabled = bool_or(s.get("enabled"), l.enabled);
    l.offset_ms = int_or(s.get("offsetMs"), -max, max, l.offset_ms.into()) as i16;
}

#[cfg(test)]
mod tests {
    use super::super::{Preferences, PREFERENCES_VERSION};
    use super::*;

    #[test]
    fn the_section_is_additive_and_roundtrips() {
        for version in 1..=PREFERENCES_VERSION {
            let old = Preferences::from_json(&format!(r#"{{"version":{version}}}"#)).unwrap();
            assert_eq!(old.link, LinkPrefs::default(), "{version}");
            assert!(!old.link.enabled);
        }
        let link = LinkPrefs {
            enabled: true,
            offset_ms: -120,
        };
        let p = Preferences {
            link: link.clone(),
            ..Preferences::default()
        };
        assert_eq!(Preferences::from_json(&p.to_json()).unwrap().link, link);
    }

    #[test]
    fn hostile_values_read_as_the_defaults() {
        let bad = r#"{"version":14,"link":{"enabled":"yes","offsetMs":100000}}"#;
        let p = Preferences::from_json(bad).unwrap();
        assert_eq!(p.link, LinkPrefs::default());
    }
}
