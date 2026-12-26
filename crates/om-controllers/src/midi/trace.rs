//! Recorded MIDI stream:
//! `{"version": 2, "name": ..., "device": ..., "events": [{"time": seconds, "bytes": "B0 07 64"}]}`.
//! Version 1 has no `version` or `device`. Replayed headlessly to test mappings without hardware.

use crate::midi::error::MidiError;
use crate::midi::mapper::MidiMapper;
use crate::midi::message::message_length;
pub use crate::parse_hex;
use serde_json::{json, Map, Value};
use std::fs;
use std::path::Path;

/// The newest trace format this build reads, and the one it writes.
pub const TRACE_VERSION: u32 = 2;

const FALLBACK_DEVICE: &str = "Simulated controller";

#[derive(Clone, Debug, PartialEq)]
pub struct TimedMidi {
    /// Seconds from the start of the trace.
    pub time: f64,
    /// Raw message bytes, status first.
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MidiTrace {
    pub name: String,
    /// Display name of the input the trace was recorded from; empty when unknown.
    pub device: String,
    pub events: Vec<TimedMidi>,
}

impl MidiTrace {
    pub fn add(&mut self, time: f64, bytes: Vec<u8>) {
        self.events.push(TimedMidi { time, bytes });
    }

    /// The name to simulate the source controller under.
    pub fn device_name(&self) -> &str {
        [&self.device, &self.name]
            .into_iter()
            .find(|s| !s.is_empty())
            .map_or(FALLBACK_DEVICE, String::as_str)
    }

    pub fn from_json(json: &str) -> Result<Self, MidiError> {
        let root_value: Value =
            serde_json::from_str(json).map_err(|_| invalid("Trace is not a JSON object"))?;
        let root = root_value
            .as_object()
            .ok_or_else(|| invalid("Trace is not a JSON object"))?;
        // Version first: a newer format may change what the other fields mean.
        check_version(root).map_err(|e| invalid(e.to_string()))?;
        let device = parse_device(root).map_err(|e| invalid(e.to_string()))?;
        let list = root
            .get("events")
            .and_then(Value::as_array)
            .ok_or_else(|| invalid("Trace has no \"events\" array"))?;

        let events = list
            .iter()
            .enumerate()
            .map(|(i, v)| parse_event(v).map_err(|e| invalid(format!("event {i}: {e}"))))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            name: root
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            device,
            events,
        })
    }

    pub fn from_file(path: &Path) -> Result<Self, MidiError> {
        if !path.is_file() {
            return Err(MidiError::NotFound(path.to_path_buf()));
        }
        Self::from_json(&fs::read_to_string(path)?)
    }

    pub fn to_json(&self) -> String {
        let events: Vec<Value> = self
            .events
            .iter()
            .map(|e| {
                let hex: Vec<String> = e.bytes.iter().map(|b| format!("{b:02X}")).collect();
                json!({ "time": e.time, "bytes": hex.join(" ") })
            })
            .collect();
        serde_json::to_string_pretty(&json!({
            "version": TRACE_VERSION,
            "name": self.name,
            "device": self.device,
            "events": events,
        }))
        .unwrap_or_default()
    }
}

/// Why a trace is rejected; `from_json` prefixes the event index to per-event reasons.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum TraceError {
    #[error("not an object")]
    NotObject,
    #[error("missing or invalid bytes")]
    BadBytes,
    #[error("first byte is not a status byte")]
    NotStatus,
    #[error("wrong message length")]
    WrongLength,
    #[error("unsupported trace version {0} (this build reads 1 to {TRACE_VERSION})")]
    UnsupportedVersion(u64),
    #[error("\"version\" is not a whole number")]
    BadVersion,
    #[error("\"device\" is not a string")]
    BadDevice,
}

fn check_version(root: &Map<String, Value>) -> Result<(), TraceError> {
    let Some(value) = root.get("version") else {
        return Ok(());
    };
    let version = value.as_u64().ok_or(TraceError::BadVersion)?;
    if (1..=u64::from(TRACE_VERSION)).contains(&version) {
        Ok(())
    } else {
        Err(TraceError::UnsupportedVersion(version))
    }
}

fn parse_device(root: &Map<String, Value>) -> Result<String, TraceError> {
    match root.get("device") {
        None => Ok(String::new()),
        Some(value) => value
            .as_str()
            .map(str::to_owned)
            .ok_or(TraceError::BadDevice),
    }
}

fn parse_event(v: &Value) -> Result<TimedMidi, TraceError> {
    let o = v.as_object().ok_or(TraceError::NotObject)?;
    let bytes = o
        .get("bytes")
        .and_then(Value::as_str)
        .and_then(parse_hex)
        .ok_or(TraceError::BadBytes)?;

    let status = bytes[0];
    if status & 0x80 == 0 {
        return Err(TraceError::NotStatus);
    }
    // Sysex length is variable, so only fixed-length messages are length-checked.
    if let Some(len) = message_length(status) {
        if len != bytes.len() {
            return Err(TraceError::WrongLength);
        }
    }
    let time = o.get("time").and_then(Value::as_f64).unwrap_or(0.0);
    Ok(TimedMidi { time, bytes })
}

fn invalid(message: impl Into<String>) -> MidiError {
    MidiError::Invalid(message.into())
}

/// Replays as fast as possible; returns the total number of parameter updates.
pub fn replay_trace(trace: &MidiTrace, mapper: &MidiMapper) -> usize {
    trace
        .events
        .iter()
        .map(|e| mapper.handle_message(&e.bytes))
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reason(json: &str) -> String {
        match MidiTrace::from_json(json) {
            Err(MidiError::Invalid(message)) => message,
            other => panic!("expected Invalid, got {other:?}"),
        }
    }

    #[test]
    fn each_bad_event_names_its_index_and_rule() {
        let event = |body: &str| format!(r#"{{"events":[{{"time":0,{body}}}]}}"#);
        assert_eq!(reason(r#"{"events":[1]}"#), "event 0: not an object");
        assert_eq!(
            reason(&event(r#""bytes":"zz""#)),
            "event 0: missing or invalid bytes"
        );
        assert_eq!(
            reason(&event(r#""bytes":"07 7F""#)),
            "event 0: first byte is not a status byte"
        );
        assert_eq!(
            reason(&event(r#""bytes":"B0 07""#)),
            "event 0: wrong message length"
        );
    }

    #[test]
    fn a_version_1_trace_has_no_device() {
        let json = r#"{"name":"Fader sweep","events":[{"time":0.00,"bytes":"B0 07 00"}]}"#;
        let trace = MidiTrace::from_json(json).unwrap();
        assert_eq!(trace.device, "");
        assert_eq!(trace.device_name(), "Fader sweep");
        assert_eq!(trace.events.len(), 1);
    }

    #[test]
    fn a_version_2_trace_round_trips_with_its_device() {
        let mut trace = MidiTrace {
            name: "take".into(),
            device: "Generic Mixer".into(),
            ..MidiTrace::default()
        };
        trace.add(0.25, vec![0xB0, 0x07, 0x7F]);
        let json = trace.to_json();
        let root: Value = serde_json::from_str(&json).unwrap();
        assert_eq!(root["version"], 2);
        assert_eq!(root["device"], "Generic Mixer");
        assert_eq!(root["events"][0]["bytes"], "B0 07 7F");
        assert_eq!(MidiTrace::from_json(&json).unwrap(), trace);
    }

    #[test]
    fn versions_outside_the_supported_range_are_rejected() {
        for version in [0, 3, 99] {
            let message = reason(&format!(r#"{{"version":{version},"events":[]}}"#));
            assert!(
                message.starts_with(&format!("unsupported trace version {version}")),
                "{message}"
            );
        }
        assert!(MidiTrace::from_json(r#"{"version":1,"events":[]}"#).is_ok());
    }

    #[test]
    fn wrong_field_types_are_named() {
        assert_eq!(
            reason(r#"{"version":"2","events":[]}"#),
            "\"version\" is not a whole number"
        );
        assert_eq!(
            reason(r#"{"device":7,"events":[]}"#),
            "\"device\" is not a string"
        );
    }

    #[test]
    fn device_name_falls_back_to_the_name_then_a_placeholder() {
        let mut trace = MidiTrace::default();
        assert_eq!(trace.device_name(), "Simulated controller");
        trace.name = "take".into();
        assert_eq!(trace.device_name(), "take");
        trace.device = "Pad".into();
        assert_eq!(trace.device_name(), "Pad");
    }

    #[test]
    fn a_valid_event_parses() {
        let json = r#"{"events":[{"time":1.5,"bytes":"B0 07 7F"}]}"#;
        let trace = MidiTrace::from_json(json).unwrap();
        assert_eq!(
            trace.events,
            vec![TimedMidi {
                time: 1.5,
                bytes: vec![0xB0, 0x07, 0x7F]
            }]
        );
    }
}
