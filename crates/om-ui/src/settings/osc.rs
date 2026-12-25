//! The OSC section: where the performance state is sent. No network here.

use super::{set_if_changed, SettingsError, SettingsResult};
use crate::preferences::{validate_osc_host, OscPrefs, Preferences, MAX_OSC_RATE, MIN_OSC_RATE};

/// What the OSC section needs from the app.
pub trait OscHost {
    /// Pushes the stored settings; a changed `enabled` starts or stops the output.
    fn apply(&mut self, prefs: &OscPrefs);
}

pub struct OscSettingsPage<'a> {
    prefs: &'a mut Preferences,
    host: &'a mut dyn OscHost,
}

impl<'a> OscSettingsPage<'a> {
    pub fn new(prefs: &'a mut Preferences, host: &'a mut dyn OscHost) -> Self {
        Self { prefs, host }
    }

    pub fn set_enabled(&mut self, on: bool) -> SettingsResult<bool> {
        self.edit(|o| set_if_changed(&mut o.enabled, on))
    }

    pub fn set_host(&mut self, host: &str) -> SettingsResult<bool> {
        let host = host.trim();
        validate_osc_host(host).map_err(SettingsError::Lighting)?;
        self.edit(|o| set_if_changed(&mut o.host, host.to_owned()))
    }

    pub fn set_port(&mut self, port: u32) -> SettingsResult<bool> {
        let port = u16::try_from(port)
            .ok()
            .filter(|p| *p > 0)
            .ok_or_else(|| SettingsError::Lighting("port must be between 1 and 65535".into()))?;
        self.edit(|o| set_if_changed(&mut o.port, port))
    }

    pub fn set_rate(&mut self, rate: u32) -> SettingsResult<bool> {
        let range = MIN_OSC_RATE..=MAX_OSC_RATE;
        let rate = u8::try_from(rate)
            .ok()
            .filter(|r| range.contains(r))
            .ok_or_else(|| {
                SettingsError::Lighting(format!(
                    "rate must be between {MIN_OSC_RATE} and {MAX_OSC_RATE}"
                ))
            })?;
        self.edit(|o| set_if_changed(&mut o.rate, rate))
    }

    fn edit(&mut self, f: impl FnOnce(&mut OscPrefs) -> bool) -> SettingsResult<bool> {
        let changed = f(&mut self.prefs.osc);
        self.host.apply(&self.prefs.osc);
        Ok(changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Host(Vec<OscPrefs>);

    impl OscHost for Host {
        fn apply(&mut self, prefs: &OscPrefs) {
            self.0.push(prefs.clone());
        }
    }

    #[test]
    fn edits_are_validated_and_pushed() {
        let mut prefs = Preferences::default();
        let mut host = Host::default();
        let mut page = OscSettingsPage::new(&mut prefs, &mut host);
        assert!(page.set_host("a:1").is_err());
        assert!(page.set_port(0).is_err());
        assert!(page.set_port(65_536).is_err());
        assert!(page.set_rate(61).is_err());
        assert!(page.set_host(" visuals.local ").unwrap());
        assert!(page.set_port(7000).unwrap());
        assert!(page.set_rate(1).unwrap());
        assert!(page.set_enabled(true).unwrap());
        assert_eq!(prefs.osc.host, "visuals.local");
        assert_eq!(host.0.len(), 4);
    }
}
