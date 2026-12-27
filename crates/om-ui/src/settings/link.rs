//! The Link section: whether the beat is shared, and its timing offset. No network here.

use super::{set_if_changed, SettingsError, SettingsResult};
use crate::preferences::{LinkPrefs, Preferences, MAX_LINK_OFFSET_MS};

/// What the Link section needs from the app.
pub trait LinkHost {
    /// Pushes the stored settings; a changed `enabled` joins or leaves the session.
    fn apply(&mut self, prefs: &LinkPrefs);
}

pub struct LinkSettingsPage<'a> {
    prefs: &'a mut Preferences,
    host: &'a mut dyn LinkHost,
}

impl<'a> LinkSettingsPage<'a> {
    pub fn new(prefs: &'a mut Preferences, host: &'a mut dyn LinkHost) -> Self {
        Self { prefs, host }
    }

    pub fn set_enabled(&mut self, on: bool) -> SettingsResult<bool> {
        self.edit(|l| set_if_changed(&mut l.enabled, on))
    }

    pub fn set_offset_ms(&mut self, offset: i32) -> SettingsResult<bool> {
        let offset = i16::try_from(offset)
            .ok()
            .filter(|o| (-MAX_LINK_OFFSET_MS..=MAX_LINK_OFFSET_MS).contains(o))
            .ok_or_else(|| {
                SettingsError::Lighting(format!(
                    "offset must be between -{MAX_LINK_OFFSET_MS} and {MAX_LINK_OFFSET_MS} ms"
                ))
            })?;
        self.edit(|l| set_if_changed(&mut l.offset_ms, offset))
    }

    fn edit(&mut self, f: impl FnOnce(&mut LinkPrefs) -> bool) -> SettingsResult<bool> {
        let changed = f(&mut self.prefs.link);
        self.host.apply(&self.prefs.link);
        Ok(changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Host(Vec<LinkPrefs>);

    impl LinkHost for Host {
        fn apply(&mut self, prefs: &LinkPrefs) {
            self.0.push(prefs.clone());
        }
    }

    #[test]
    fn edits_are_validated_and_pushed() {
        let mut prefs = Preferences::default();
        let mut host = Host::default();
        let mut page = LinkSettingsPage::new(&mut prefs, &mut host);
        assert!(page.set_enabled(true).unwrap());
        assert!(!page.set_enabled(true).unwrap());
        assert!(page.set_offset_ms(-500).unwrap());
        for bad in [-501, 501, i32::MAX] {
            assert!(page.set_offset_ms(bad).is_err(), "{bad}");
        }
        assert_eq!(prefs.link.offset_ms, -500);
        assert_eq!(host.0.len(), 3);
        assert_eq!(host.0.last(), Some(&prefs.link));
    }
}
