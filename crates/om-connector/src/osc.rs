//! OSC 1.0 form of the same state `/state` serves, so there is one model of the performance.
//!
//! Every leaf of the JSON becomes one message: `decks[0].effectiveBpm` is
//! `/openmixer/deck/a/effectiveBpm`, `mix.crossfader` is `/openmixer/mix/crossfader`. Booleans are
//! `i` 0 or 1, integers `i`, other numbers `f`, text `s`; `null` sends nothing. Written from the
//! OSC 1.0 specification. Pure: the app owns the socket.

use crate::source::SourceState;
use crate::state::MixerView;
use serde_json::Value;
use std::collections::HashMap;
use std::time::{Duration, Instant};

const ROOT: &str = "/openmixer";
/// Keeps a bundle inside one Ethernet frame.
const MAX_BUNDLE: usize = 1400;
/// Text is cut here so that one message always fits a bundle.
const MAX_TEXT: usize = 256;
/// Everything is repeated this often, so a late or lossy receiver catches up.
const REFRESH: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, PartialEq)]
enum Arg {
    Int(i32),
    Float(f32),
    Text(String),
}

/// Turns successive states into OSC datagrams: what changed, and everything once a second.
#[derive(Debug, Default)]
pub struct OscEncoder {
    sent: HashMap<String, Arg>,
    refreshed: Option<Instant>,
}

impl OscEncoder {
    /// The bundles to send for this state; empty when nothing changed.
    pub fn datagrams(&mut self, state: &SourceState, now: Instant) -> Vec<Vec<u8>> {
        let refresh = self.refreshed.is_none_or(|at| now - at >= REFRESH);
        if refresh {
            self.refreshed = Some(now);
        }
        let mut messages = Vec::new();
        for (address, arg) in leaves(&MixerView::from(state)) {
            if refresh || self.sent.get(&address) != Some(&arg) {
                messages.push(message(&address, &arg));
                self.sent.insert(address, arg);
            }
        }
        bundles(messages)
    }

    /// Sends everything again next time, as after the destination changed.
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

/// The addresses and values of a state, in a stable order.
fn leaves(view: &MixerView) -> Vec<(String, Arg)> {
    let mut out = Vec::new();
    let Ok(Value::Object(sections)) = serde_json::to_value(view) else {
        return out;
    };
    for (name, section) in sections {
        // Sets are followed by the connector server, so here `set` would always read as idle.
        if name == "set" {
            continue;
        }
        if name == "decks" {
            for deck in section.as_array().into_iter().flatten() {
                let letter = deck["deck"].as_str().unwrap_or("?").to_ascii_lowercase();
                walk(format!("{ROOT}/deck/{letter}"), deck, &mut out);
            }
        } else {
            walk(format!("{ROOT}/{name}"), &section, &mut out);
        }
    }
    out
}

fn walk(address: String, value: &Value, out: &mut Vec<(String, Arg)>) {
    match value {
        Value::Null | Value::Array(_) => {}
        Value::Bool(b) => out.push((address, Arg::Int(i32::from(*b)))),
        Value::Number(n) => {
            let arg = match n.as_i64() {
                Some(i) => Arg::Int(i.clamp(i32::MIN.into(), i32::MAX.into()) as i32),
                None => Arg::Float(n.as_f64().unwrap_or(0.0) as f32),
            };
            out.push((address, arg));
        }
        Value::String(s) => {
            let mut end = s.len().min(MAX_TEXT);
            while !s.is_char_boundary(end) {
                end -= 1;
            }
            out.push((address, Arg::Text(s[..end].replace('\0', ""))));
        }
        Value::Object(fields) => {
            for (name, field) in fields {
                // The deck's letter is already in its address.
                if name != "deck" {
                    walk(format!("{address}/{name}"), field, out);
                }
            }
        }
    }
}

fn message(address: &str, arg: &Arg) -> Vec<u8> {
    let mut m = Vec::new();
    string(&mut m, address);
    match arg {
        Arg::Int(v) => {
            string(&mut m, ",i");
            m.extend_from_slice(&v.to_be_bytes());
        }
        Arg::Float(v) => {
            string(&mut m, ",f");
            m.extend_from_slice(&v.to_be_bytes());
        }
        Arg::Text(v) => {
            string(&mut m, ",s");
            string(&mut m, v);
        }
    }
    m
}

/// NUL terminated and padded to a multiple of four.
fn string(out: &mut Vec<u8>, s: &str) {
    out.extend_from_slice(s.as_bytes());
    let padding = 4 - s.len() % 4;
    out.resize(out.len() + padding, 0);
}

/// Messages packed into `#bundle`s with the "immediately" time tag.
fn bundles(messages: Vec<Vec<u8>>) -> Vec<Vec<u8>> {
    let header = || {
        let mut b = b"#bundle\0".to_vec();
        b.extend_from_slice(&1_u64.to_be_bytes());
        b
    };
    let mut out = Vec::new();
    let mut bundle = header();
    for m in messages {
        if bundle.len() > header().len() && bundle.len() + 4 + m.len() > MAX_BUNDLE {
            out.push(std::mem::replace(&mut bundle, header()));
        }
        bundle.extend_from_slice(&(m.len() as i32).to_be_bytes());
        bundle.extend_from_slice(&m);
    }
    if bundle.len() > header().len() {
        out.push(bundle);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::tests::source;

    /// Reads bundles back into `(address, tags, argument bytes)`.
    fn decode(datagrams: &[Vec<u8>]) -> Vec<(String, String, Vec<u8>)> {
        let text = |b: &[u8]| {
            let end = b.iter().position(|&c| c == 0).unwrap();
            (
                String::from_utf8(b[..end].to_vec()).unwrap(),
                (end / 4 + 1) * 4,
            )
        };
        let mut out = Vec::new();
        for d in datagrams {
            assert_eq!(&d[..8], b"#bundle\0");
            assert_eq!(&d[8..16], &1_u64.to_be_bytes());
            let mut rest = &d[16..];
            while !rest.is_empty() {
                let len = i32::from_be_bytes(rest[..4].try_into().unwrap()) as usize;
                let m = &rest[4..4 + len];
                assert_eq!(len % 4, 0);
                let (address, a) = text(m);
                let (tags, t) = text(&m[a..]);
                out.push((address, tags, m[a + t..].to_vec()));
                rest = &rest[4 + len..];
            }
        }
        out
    }

    fn find<'a>(
        m: &'a [(String, String, Vec<u8>)],
        address: &str,
    ) -> Option<&'a (String, String, Vec<u8>)> {
        m.iter().find(|(a, _, _)| a == address)
    }

    #[test]
    fn a_message_is_padded_and_big_endian() {
        assert_eq!(
            message("/a/b", &Arg::Int(1)),
            b"/a/b\0\0\0\0,i\0\0\0\0\0\x01"
        );
        assert_eq!(message("/abc", &Arg::Float(1.0))[12..], [0x3f, 0x80, 0, 0]);
        assert_eq!(
            message("/s", &Arg::Text("hiya".into()))[8..],
            *b"hiya\0\0\0\0"
        );
    }

    #[test]
    fn the_addresses_mirror_the_state_json() {
        let first = OscEncoder::default().datagrams(&source(), Instant::now());
        assert!(first.iter().all(|d| d.len() <= MAX_BUNDLE));
        let m = decode(&first);
        for (address, tags) in [
            ("/openmixer/deck/a/state", ",s"),
            ("/openmixer/deck/a/track/title", ",s"),
            ("/openmixer/deck/a/bpm", ",f"),
            ("/openmixer/deck/a/effectiveBpm", ",f"),
            ("/openmixer/deck/a/beat", ",f"),
            ("/openmixer/deck/a/bar", ",i"),
            ("/openmixer/deck/a/beatInBar", ",i"),
            ("/openmixer/deck/a/positionSec", ",f"),
            ("/openmixer/deck/a/fader", ",f"),
            ("/openmixer/deck/b/state", ",s"),
            ("/openmixer/mix/crossfader", ",f"),
            ("/openmixer/mix/masterGain", ",f"),
            ("/openmixer/broadcast/live", ",i"),
            ("/openmixer/recording/active", ",i"),
        ] {
            let found = find(&m, address).unwrap_or_else(|| panic!("{address}"));
            assert_eq!(found.1, tags, "{address}");
        }
        assert_eq!(
            find(&m, "/openmixer/deck/a/bar").unwrap().2,
            3_i32.to_be_bytes()
        );
        // An empty deck has no track, so nothing is sent for it.
        assert!(find(&m, "/openmixer/deck/b/track/title").is_none());
        assert!(find(&m, "/openmixer/deck/a/deck").is_none());
        assert!(!m.iter().any(|x| x.0.starts_with("/openmixer/set")));
    }

    #[test]
    fn only_changes_are_sent_until_the_refresh() {
        let mut encoder = OscEncoder::default();
        let mut state = source();
        let start = Instant::now();
        let all = decode(&encoder.datagrams(&state, start)).len();
        assert!(encoder.datagrams(&state, start).is_empty());
        state.engine.mixer.crossfader = 1.0;
        let changed = decode(&encoder.datagrams(&state, start));
        assert_eq!(changed.len(), 1);
        assert_eq!(changed[0].0, "/openmixer/mix/crossfader");
        assert_eq!(
            decode(&encoder.datagrams(&state, start + REFRESH)).len(),
            all
        );
        encoder.reset();
        assert_eq!(
            decode(&encoder.datagrams(&state, start + REFRESH)).len(),
            all
        );
    }
}
