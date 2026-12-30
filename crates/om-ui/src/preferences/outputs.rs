//! The `dmx` and `osc` sections: network outputs that are off, and silent, until turned on.

use om_lighting::dmx::{validate_patch, DmxProtocol, Fixture, MAX_DMX_FPS};
use serde_json::{Map, Value};

pub const MIN_DMX_FPS: u8 = 1;
pub const MAX_DMX_PRIORITY: u8 = 200;
pub const MIN_OSC_RATE: u8 = 1;
pub const MAX_OSC_RATE: u8 = 60;
pub const DEFAULT_OSC_PORT: u16 = 9000;
/// The deck identity colours of the built-in theme, decks A to D.
pub const DEFAULT_DMX_DECK_COLORS: [[u8; 3]; 4] = [
    [0xE3, 0xA2, 0x4F],
    [0x86, 0xA9, 0xCB],
    [0x9C, 0xB5, 0x85],
    [0xC9, 0x70, 0x5C],
];

/// DMX output over Art-Net or sACN.
#[derive(Debug, Clone, PartialEq)]
pub struct DmxPrefs {
    pub enabled: bool,
    pub protocol: DmxProtocol,
    /// Node address with an optional `:port`; empty is allowed for sACN multicast.
    pub host: String,
    /// sACN only: send to each universe's multicast group.
    pub multicast: bool,
    pub priority: u8,
    pub fps: u8,
    pub brightness: u8,
    pub sensitivity: u8,
    pub auto_gain: bool,
    /// Flashes the fixtures may start in any one second.
    pub max_flashes: u8,
    pub deck_colors: [[u8; 3]; 4],
    pub fixtures: Vec<Fixture>,
    /// 32 hex digits naming this sender to sACN receivers; made when first enabled.
    pub cid: String,
}

impl Default for DmxPrefs {
    fn default() -> Self {
        Self {
            enabled: false,
            protocol: DmxProtocol::ArtNet,
            host: String::new(),
            multicast: true,
            priority: 100,
            fps: 30,
            brightness: 255,
            sensitivity: 100,
            auto_gain: true,
            max_flashes: om_lighting::DEFAULT_FLASHES,
            deck_colors: DEFAULT_DMX_DECK_COLORS,
            fixtures: vec![Fixture::default()],
            cid: String::new(),
        }
    }
}

impl DmxPrefs {
    /// Why the output cannot run as set; `Ok` when it can.
    pub fn ready(&self) -> Result<(), String> {
        let multicast = self.protocol == DmxProtocol::Sacn && self.multicast;
        if self.host.is_empty() {
            return match multicast {
                true => Ok(()),
                false => Err("Enter the address of the node first.".into()),
            };
        }
        om_lighting::udp_host(&self.host)
            .map(drop)
            .map_err(|e| e.to_string())
    }
}

/// OSC state output for visuals software.
#[derive(Debug, Clone, PartialEq)]
pub struct OscPrefs {
    pub enabled: bool,
    pub host: String,
    pub port: u16,
    /// The most messages batches a second.
    pub rate: u8,
}

impl Default for OscPrefs {
    fn default() -> Self {
        Self {
            enabled: false,
            host: "127.0.0.1".into(),
            port: DEFAULT_OSC_PORT,
            rate: 30,
        }
    }
}

/// A host name or IP address for OSC: the port has its own field.
pub fn validate_osc_host(host: &str) -> Result<(), String> {
    let name = om_lighting::udp_host(host).map_err(|e| e.to_string())?;
    match name == host || host.starts_with('[') && host.ends_with(']') {
        true => Ok(()),
        false => Err("Enter the port in its own field.".into()),
    }
}

/// A component id is 32 hex digits.
pub fn valid_cid(cid: &str) -> bool {
    cid.len() == 32 && cid.bytes().all(|b| b.is_ascii_hexdigit())
}

pub(super) fn write_dmx(d: &DmxPrefs) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("enabled".into(), d.enabled.into());
    m.insert("protocol".into(), serde_json::json!(d.protocol));
    m.insert("host".into(), d.host.clone().into());
    m.insert("multicast".into(), d.multicast.into());
    m.insert("priority".into(), d.priority.into());
    m.insert("fps".into(), d.fps.into());
    m.insert("brightness".into(), d.brightness.into());
    m.insert("sensitivity".into(), d.sensitivity.into());
    m.insert("autoGain".into(), d.auto_gain.into());
    m.insert("maxFlashes".into(), d.max_flashes.into());
    m.insert("deckColors".into(), serde_json::json!(d.deck_colors));
    m.insert("fixtures".into(), serde_json::json!(d.fixtures));
    m.insert("cid".into(), d.cid.clone().into());
    m
}

pub(super) fn write_osc(o: &OscPrefs) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("enabled".into(), o.enabled.into());
    m.insert("host".into(), o.host.clone().into());
    m.insert("port".into(), o.port.into());
    m.insert("rate".into(), o.rate.into());
    m
}

fn number(s: &Map<String, Value>, key: &str, lo: u64, hi: u64, fallback: u64) -> u64 {
    s.get(key)
        .and_then(Value::as_u64)
        .map_or(fallback, |v| v.clamp(lo, hi))
}

fn flag(s: &Map<String, Value>, key: &str, fallback: bool) -> bool {
    s.get(key).and_then(Value::as_bool).unwrap_or(fallback)
}

/// Each value falls back on its own; an output that cannot run as stored reads as off.
pub(super) fn read_dmx(s: &Map<String, Value>, d: &mut DmxPrefs) {
    let value = |key: &str| s.get(key).cloned().unwrap_or_default();
    d.protocol = serde_json::from_value(value("protocol")).unwrap_or(d.protocol);
    d.multicast = flag(s, "multicast", d.multicast);
    d.auto_gain = flag(s, "autoGain", d.auto_gain);
    if let Some(host) = s.get("host").and_then(Value::as_str) {
        if host.is_empty() || om_lighting::udp_host(host).is_ok() {
            host.clone_into(&mut d.host);
        }
    }
    let max_priority = MAX_DMX_PRIORITY.into();
    d.priority = number(s, "priority", 0, max_priority, d.priority.into()) as u8;
    let (lo, hi) = (MIN_DMX_FPS.into(), MAX_DMX_FPS.into());
    d.fps = number(s, "fps", lo, hi, d.fps.into()) as u8;
    d.brightness = number(s, "brightness", 0, 255, d.brightness.into()) as u8;
    let (lo, hi) = (
        super::MIN_LIGHTING_SENSITIVITY.into(),
        super::MAX_LIGHTING_SENSITIVITY.into(),
    );
    d.sensitivity = number(s, "sensitivity", lo, hi, d.sensitivity.into()) as u8;
    d.max_flashes = super::read_flashes(s, d.max_flashes);
    d.deck_colors = serde_json::from_value(value("deckColors")).unwrap_or(d.deck_colors);
    // A patch is taken whole: half of one would light the wrong fixtures.
    if let Ok(fixtures) = serde_json::from_value::<Vec<Fixture>>(value("fixtures")) {
        if validate_patch(&fixtures).is_ok() {
            d.fixtures = fixtures;
        }
    }
    if let Some(cid) = s
        .get("cid")
        .and_then(Value::as_str)
        .filter(|c| valid_cid(c))
    {
        cid.clone_into(&mut d.cid);
    }
    d.enabled = flag(s, "enabled", d.enabled) && d.ready().is_ok();
}

pub(super) fn read_osc(s: &Map<String, Value>, o: &mut OscPrefs) {
    let host = s.get("host").and_then(Value::as_str);
    if let Some(host) = host.filter(|h| validate_osc_host(h).is_ok()) {
        host.clone_into(&mut o.host);
    }
    o.port = number(s, "port", 1, u16::MAX.into(), o.port.into()) as u16;
    let (lo, hi) = (MIN_OSC_RATE.into(), MAX_OSC_RATE.into());
    o.rate = number(s, "rate", lo, hi, o.rate.into()) as u8;
    o.enabled = flag(s, "enabled", o.enabled);
}

#[cfg(test)]
mod tests {
    use super::super::{Preferences, PREFERENCES_VERSION};
    use super::*;
    use om_lighting::dmx::{FixtureFollow, FixtureProfile};

    #[test]
    fn a_damaged_flash_limit_reads_as_the_default() {
        for bad in ["0", "11", "1000", "-1", "\"9\"", "null"] {
            let text = format!(
                r#"{{"version":{PREFERENCES_VERSION},
                    "dmx":{{"maxFlashes":{bad}}},"lighting":{{"maxFlashes":{bad}}}}}"#
            );
            let read = Preferences::from_json(&text).unwrap();
            assert_eq!(read.dmx.max_flashes, om_lighting::DEFAULT_FLASHES, "{bad}");
            assert_eq!(
                read.lighting.max_flashes,
                om_lighting::DEFAULT_FLASHES,
                "{bad}"
            );
        }
    }

    #[test]
    fn the_sections_are_additive_and_roundtrip() {
        let old = Preferences::from_json(r#"{"version":11}"#).unwrap();
        assert_eq!(old.dmx, DmxPrefs::default());
        assert_eq!(old.osc, OscPrefs::default());
        assert!(!old.dmx.enabled && !old.osc.enabled);
        let dmx = DmxPrefs {
            enabled: true,
            protocol: DmxProtocol::Sacn,
            host: "10.0.0.5:5568".into(),
            multicast: false,
            priority: 150,
            fps: 44,
            brightness: 10,
            sensitivity: 50,
            auto_gain: false,
            max_flashes: 5,
            deck_colors: [[1, 2, 3]; 4],
            fixtures: vec![Fixture {
                universe: 2,
                address: 9,
                count: 4,
                profile: FixtureProfile::Rgbw,
                follow: FixtureFollow::Beat,
            }],
            cid: "0123456789abcdef0123456789abcdef".into(),
        };
        let osc = OscPrefs {
            enabled: true,
            host: "visuals.local".into(),
            port: 7000,
            rate: 60,
        };
        let prefs = Preferences {
            dmx: dmx.clone(),
            osc: osc.clone(),
            ..Preferences::default()
        };
        let back = Preferences::from_json(&prefs.to_json()).unwrap();
        assert_eq!((back.dmx, back.osc), (dmx, osc));
    }

    #[test]
    fn hostile_values_fall_back_one_by_one() {
        let text = format!(
            r#"{{"version":{PREFERENCES_VERSION},
              "dmx":{{"enabled":true,"host":"http://x","fps":999,"priority":999,"cid":"zz",
                     "fixtures":[{{"universe":1,"address":600,"count":1,"profile":"rgb","follow":"level"}}]}},
              "osc":{{"enabled":true,"host":"a:1","port":0,"rate":0}}}}"#
        );
        let p = Preferences::from_json(&text).unwrap();
        let expected = DmxPrefs {
            fps: MAX_DMX_FPS,
            priority: MAX_DMX_PRIORITY,
            ..DmxPrefs::default()
        };
        // Art-Net without a usable host reads as off.
        assert_eq!(p.dmx, expected);
        assert_eq!(p.osc.host, "127.0.0.1");
        assert_eq!((p.osc.port, p.osc.rate), (1, 1));
    }

    #[test]
    fn only_sacn_multicast_runs_without_a_host() {
        let mut dmx = DmxPrefs::default();
        assert!(dmx.ready().is_err());
        dmx.protocol = DmxProtocol::Sacn;
        assert!(dmx.ready().is_ok());
        dmx.multicast = false;
        assert!(dmx.ready().is_err());
    }

    #[test]
    fn an_osc_host_has_no_port() {
        for good in ["127.0.0.1", "visuals.local", "[::1]"] {
            assert!(validate_osc_host(good).is_ok(), "{good}");
        }
        for bad in ["", "a:9000", "http://a", "a b"] {
            assert!(validate_osc_host(bad).is_err(), "{bad}");
        }
    }
}
