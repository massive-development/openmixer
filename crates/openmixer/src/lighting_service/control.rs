//! The `lighting.*` ids from MIDI mappings and plugins. They last for the session: the stored
//! settings are not changed, and a later change of the same setting in Settings wins.

use super::{LightingService, Shared};
use om_core::param_id::LightingParam;
use om_core::sync::LockExt;
use om_core::{ParamId, ParamTarget};
use om_lighting::LightingPattern;
use om_ui::preferences::LightingPrefs;

/// Settings an id has changed since the page last did.
#[derive(Default, Clone, Copy)]
pub(super) struct Overrides {
    brightness: Option<u8>,
    pattern: Option<LightingPattern>,
}

impl Overrides {
    /// Forgets what a new stored value replaces.
    pub(super) fn settled_by(&mut self, was: &LightingPrefs, now: &LightingPrefs) {
        if was.brightness != now.brightness {
            self.brightness = None;
        }
        if was.pattern != now.pattern {
            self.pattern = None;
        }
    }
}

impl Shared {
    /// The stored settings with the session's overrides.
    pub(super) fn live_prefs(&self) -> LightingPrefs {
        let mut prefs = self.prefs.lock_unpoisoned().clone();
        let overrides = *self.overrides.lock_unpoisoned();
        prefs.brightness = overrides.brightness.unwrap_or(prefs.brightness);
        prefs.pattern = overrides.pattern.unwrap_or(prefs.pattern);
        prefs
    }
}

// 0 spectrum, 1 VU meter, 2 pulse; saved MIDI maps use these, so new ones are only appended.
fn pattern_of(value: f64) -> LightingPattern {
    match value.round() {
        v if v <= 0.0 => LightingPattern::Spectrum,
        1.0 => LightingPattern::VuMeter,
        _ => LightingPattern::Pulse,
    }
}

impl ParamTarget for LightingService {
    fn set_param(&self, id: &ParamId, value: f64) -> bool {
        let ParamId::Lighting(p) = id else {
            return false;
        };
        if !value.is_finite() {
            return true;
        }
        match p {
            LightingParam::Enable => self.set_enabled(value >= 0.5),
            LightingParam::Brightness => {
                let level = (value.clamp(0.0, 1.0) * 255.0).round() as u8;
                self.shared.overrides.lock_unpoisoned().brightness = Some(level);
            }
            LightingParam::Pattern => {
                self.shared.overrides.lock_unpoisoned().pattern = Some(pattern_of(value));
            }
        }
        true
    }
}
