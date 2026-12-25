//! The `timecode` preferences section: MTC and LTC output. Off until the user turns it on.

use super::{bool_or, int_or, string_or};
use om_timecode::FrameRate;
use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// Longest per-track offset either way, in seconds.
pub const MAX_TIMECODE_OFFSET_SECONDS: f64 = 86_400.0;
/// Bounds the stored offsets so a damaged file cannot grow without limit.
pub const MAX_TIMECODE_OFFSETS: usize = 10_000;
/// Highest 1-based device channel LTC can be sent to.
pub const MAX_LTC_CHANNEL: u16 = 64;
/// Decks a lead can be fixed to, 1-based.
pub const MAX_TIMECODE_LEAD: u8 = 4;

#[derive(Debug, Clone, PartialEq)]
pub struct TimecodePrefs {
    pub mtc_enabled: bool,
    /// MIDI output port id; empty = none chosen.
    pub midi_port: String,
    pub ltc_enabled: bool,
    /// 1-based device channel; 0 = none chosen.
    pub ltc_channel: u16,
    /// LTC peak level, percent of full scale.
    pub ltc_level: u8,
    pub rate: FrameRate,
    /// 1-based deck timecode is fixed to; 0 follows the deck being heard.
    pub lead: u8,
    /// Seconds added to a track's position, by library id.
    pub offsets: BTreeMap<i64, f64>,
}

impl Default for TimecodePrefs {
    fn default() -> Self {
        Self {
            mtc_enabled: false,
            midi_port: String::new(),
            ltc_enabled: false,
            ltc_channel: 0,
            ltc_level: 25,
            rate: FrameRate::default(),
            lead: 0,
            offsets: BTreeMap::new(),
        }
    }
}

impl TimecodePrefs {
    pub fn any_enabled(&self) -> bool {
        self.mtc_enabled || self.ltc_enabled
    }

    pub fn offset(&self, track: i64) -> f64 {
        self.offsets.get(&track).copied().unwrap_or(0.0)
    }

    /// Stores a track's offset; zero removes it. False when the value or the table is out of range.
    pub fn set_offset(&mut self, track: i64, seconds: f64) -> bool {
        if !seconds.is_finite() || seconds.abs() > MAX_TIMECODE_OFFSET_SECONDS {
            return false;
        }
        if seconds == 0.0 {
            self.offsets.remove(&track);
        } else if self.offsets.len() < MAX_TIMECODE_OFFSETS || self.offsets.contains_key(&track) {
            self.offsets.insert(track, seconds);
        } else {
            return false;
        }
        true
    }
}

pub(super) fn write(t: &TimecodePrefs) -> Map<String, Value> {
    let offsets: Map<String, Value> = t
        .offsets
        .iter()
        .map(|(id, &seconds)| (id.to_string(), seconds.into()))
        .collect();
    let mut s = Map::new();
    s.insert("mtcEnabled".into(), t.mtc_enabled.into());
    s.insert("midiPort".into(), t.midi_port.clone().into());
    s.insert("ltcEnabled".into(), t.ltc_enabled.into());
    s.insert("ltcChannel".into(), t.ltc_channel.into());
    s.insert("ltcLevel".into(), t.ltc_level.into());
    s.insert(
        "rate".into(),
        serde_json::to_value(t.rate).unwrap_or_default(),
    );
    s.insert("lead".into(), t.lead.into());
    s.insert("offsets".into(), offsets.into());
    s
}

pub(super) fn read(s: &Map<String, Value>, t: &mut TimecodePrefs) {
    let int = |key: &str, max: i64, fallback: i64| int_or(s.get(key), 0, max, fallback);
    t.mtc_enabled = bool_or(s.get("mtcEnabled"), t.mtc_enabled);
    t.midi_port = string_or(s.get("midiPort"), std::mem::take(&mut t.midi_port));
    t.ltc_enabled = bool_or(s.get("ltcEnabled"), t.ltc_enabled);
    t.ltc_channel = int("ltcChannel", i64::from(MAX_LTC_CHANNEL), 0) as u16;
    t.ltc_level = int("ltcLevel", 100, i64::from(t.ltc_level)) as u8;
    t.lead = int("lead", i64::from(MAX_TIMECODE_LEAD), 0) as u8;
    if let Some(Ok(rate)) = s.get("rate").cloned().map(serde_json::from_value) {
        t.rate = rate;
    }
    if let Some(offsets) = s.get("offsets").and_then(Value::as_object) {
        for (id, seconds) in offsets {
            if let (Ok(id), Some(seconds)) = (id.parse(), seconds.as_f64()) {
                t.set_offset(id, seconds);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::Preferences;
    use super::*;

    #[test]
    fn timecode_round_trips_and_hostile_values_fall_back() {
        let mut p = Preferences::default();
        assert!(!p.timecode.any_enabled());
        p.timecode.ltc_enabled = true;
        p.timecode.ltc_channel = 5;
        p.timecode.rate = FrameRate::F2997Df;
        assert!(p.timecode.set_offset(7, -1.5));
        assert!(!p.timecode.set_offset(8, f64::INFINITY));
        assert_eq!(
            Preferences::from_json(&p.to_json()).unwrap().timecode,
            p.timecode
        );
        let bad = r#"{"version":13,"timecode":{"mtcEnabled":"yes","ltcChannel":999,"rate":"60",
            "lead":9,"offsets":{"x":1,"3":"a","4":1e9}}}"#;
        assert_eq!(
            Preferences::from_json(bad).unwrap().timecode,
            TimecodePrefs::default()
        );
    }
}
