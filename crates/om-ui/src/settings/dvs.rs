//! The DVS section: enable, mode, controlled deck, input device and vinyl length. Each accepted
//! edit is stored in the `dvs` preferences section and pushed to the app through [`DvsHost::apply`],
//! which applies it live. The page covers settings only: live status comes from the app.

use std::path::Path;

use super::{set_if_changed, SettingsError, SettingsResult};
use crate::preferences::{
    DvsPrefs, Preferences, DVS_DECKS, DVS_INPUT_PAIRS, MAX_DVS_LATENCY_MS, MAX_DVS_VINYL_SECONDS,
    MIN_DVS_LATENCY_MS, MIN_DVS_VINYL_SECONDS,
};

/// Sample rates offered when exporting the timecode.
pub const EXPORT_SAMPLE_RATES: [u32; 3] = om_dvs::EXPORT_SAMPLE_RATES;

/// Writes `seconds` of timecode to a WAV at `path`. Blocking: call it off the UI thread.
pub fn export_timecode(path: &Path, seconds: u32, sample_rate: u32) -> Result<(), String> {
    if !(MIN_DVS_VINYL_SECONDS..=MAX_DVS_VINYL_SECONDS).contains(&seconds) {
        return Err(format!(
            "length must be {MIN_DVS_VINYL_SECONDS} to {MAX_DVS_VINYL_SECONDS} seconds"
        ));
    }
    om_dvs::export_wav(path, sample_rate, seconds).map_err(|e| e.to_string())
}

/// What the DVS section needs from the app.
pub trait DvsHost {
    /// Pushes the stored settings; called after every change.
    fn apply(&mut self, prefs: &DvsPrefs);
}

pub struct DvsSettingsPage<'a> {
    prefs: &'a mut Preferences,
    host: &'a mut dyn DvsHost,
}

impl<'a> DvsSettingsPage<'a> {
    pub fn new(prefs: &'a mut Preferences, host: &'a mut dyn DvsHost) -> Self {
        Self { prefs, host }
    }

    pub fn settings(&self) -> &DvsPrefs {
        &self.prefs.dvs
    }

    pub fn set_enabled(&mut self, enabled: bool) -> SettingsResult<bool> {
        self.edit(|d| set_if_changed(&mut d.enabled, enabled))
    }

    /// `absolute`, `relative`, `internal` or `thru`.
    pub fn set_mode(&mut self, mode: &str) -> SettingsResult<bool> {
        let mode: om_dvs::DvsMode = mode
            .parse()
            .map_err(|_| SettingsError::InvalidValue { field: "mode" })?;
        self.edit(|d| set_if_changed(&mut d.mode, mode.as_str().to_owned()))
    }

    pub fn set_deck(&mut self, deck: u8) -> SettingsResult<bool> {
        if deck >= DVS_DECKS {
            return Err(SettingsError::InvalidValue { field: "deck" });
        }
        self.edit(|d| set_if_changed(&mut d.deck, deck))
    }

    /// Empty is the system default input. A device that is absent is kept for when it returns.
    pub fn set_input_device(&mut self, name: &str) -> SettingsResult<bool> {
        self.edit(|d| set_if_changed(&mut d.input_device, name.to_owned()))
    }

    /// 0 is inputs 1 and 2, 1 is 3 and 4.
    pub fn set_input_pair(&mut self, pair: u8) -> SettingsResult<bool> {
        if pair >= DVS_INPUT_PAIRS {
            return Err(SettingsError::InvalidValue {
                field: "input pair",
            });
        }
        self.edit(|d| set_if_changed(&mut d.input_pair, pair))
    }

    pub fn set_vinyl_length_seconds(&mut self, seconds: u32) -> SettingsResult<bool> {
        if !(MIN_DVS_VINYL_SECONDS..=MAX_DVS_VINYL_SECONDS).contains(&seconds) {
            return Err(SettingsError::InvalidValue {
                field: "vinyl length",
            });
        }
        self.edit(|d| set_if_changed(&mut d.vinyl_length_seconds, seconds))
    }

    pub fn set_latency_offset_ms(&mut self, ms: i32) -> SettingsResult<bool> {
        if !(MIN_DVS_LATENCY_MS..=MAX_DVS_LATENCY_MS).contains(&ms) {
            return Err(SettingsError::InvalidValue {
                field: "latency correction",
            });
        }
        self.edit(|d| set_if_changed(&mut d.latency_offset_ms, ms))
    }

    fn edit(&mut self, f: impl FnOnce(&mut DvsPrefs) -> bool) -> SettingsResult<bool> {
        let changed = f(&mut self.prefs.dvs);
        if changed {
            self.host.apply(&self.prefs.dvs);
        }
        Ok(changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Host(Vec<DvsPrefs>);
    impl DvsHost for Host {
        fn apply(&mut self, prefs: &DvsPrefs) {
            self.0.push(prefs.clone());
        }
    }

    #[test]
    fn edits_store_and_apply_only_on_change() {
        let mut prefs = Preferences::default();
        let mut host = Host::default();
        let mut page = DvsSettingsPage::new(&mut prefs, &mut host);
        assert!(page.set_enabled(true).unwrap());
        assert!(!page.set_enabled(true).unwrap());
        assert!(page.set_mode("Relative").unwrap());
        assert!(!page.set_mode("relative").unwrap());
        assert!(page.set_deck(1).unwrap());
        assert!(page.set_input_device("Phono").unwrap());
        assert!(page.set_input_pair(1).unwrap());
        assert!(page.set_vinyl_length_seconds(600).unwrap());
        assert!(page.set_latency_offset_ms(15).unwrap());
        assert_eq!(host.0.len(), 7);
        assert_eq!(prefs.dvs.mode, "relative");
        assert_eq!(host.0.last(), Some(&prefs.dvs));
    }

    #[test]
    fn hostile_values_are_refused_and_change_nothing() {
        let mut prefs = Preferences::default();
        let mut host = Host::default();
        let mut page = DvsSettingsPage::new(&mut prefs, &mut host);
        assert!(page.set_mode("warp").is_err());
        assert!(page.set_deck(4).is_err());
        assert!(page.set_input_pair(DVS_INPUT_PAIRS).is_err());
        assert!(page.set_vinyl_length_seconds(29).is_err());
        assert!(page.set_vinyl_length_seconds(3_601).is_err());
        assert!(page.set_latency_offset_ms(201).is_err());
        assert!(page.set_latency_offset_ms(-101).is_err());
        assert!(host.0.is_empty());
        assert_eq!(prefs.dvs, DvsPrefs::default());
    }
}
