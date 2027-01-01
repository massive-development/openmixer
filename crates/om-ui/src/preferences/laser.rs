//! The `laser` preferences section. The feature is off by default (`enabled`) and there is no
//! stored armed state: arming is an explicit action in each session.

use super::{bool_or, int_or, string_or};
use om_laser::{Pattern, Protocol};
use serde_json::{Map, Value};

#[derive(Debug, Clone, PartialEq)]
pub struct LaserPrefs {
    /// The user has turned the laser output on in settings; arming is still separate.
    pub enabled: bool,
    pub protocol: Protocol,
    /// Host name or IP address, optionally with `:port`; empty = not set up.
    pub host: String,
    pub pattern: Pattern,
    pub color: [u8; 3],
    /// Percent of full power.
    pub brightness: u8,
    /// Percent of the field used.
    pub size: u8,
    /// Nothing is lit below this height, -100..=100 percent; 0 keeps beams in the upper half.
    pub min_height: i8,
}

impl Default for LaserPrefs {
    fn default() -> Self {
        Self {
            enabled: false,
            protocol: Protocol::default(),
            host: String::new(),
            pattern: Pattern::default(),
            color: [0, 255, 0],
            brightness: 10,
            size: 50,
            min_height: 0,
        }
    }
}

pub(super) fn write(l: &LaserPrefs) -> Map<String, Value> {
    let mut s = Map::new();
    s.insert("enabled".into(), l.enabled.into());
    s.insert(
        "protocol".into(),
        serde_json::to_value(l.protocol).unwrap_or_default(),
    );
    s.insert("host".into(), l.host.clone().into());
    s.insert(
        "pattern".into(),
        serde_json::to_value(l.pattern).unwrap_or_default(),
    );
    s.insert("color".into(), l.color.to_vec().into());
    s.insert("brightness".into(), l.brightness.into());
    s.insert("size".into(), l.size.into());
    s.insert("minHeight".into(), l.min_height.into());
    s
}

/// A damaged or out-of-range value reads as the default, never as more light.
pub(super) fn read(s: &Map<String, Value>, l: &mut LaserPrefs) {
    let int = |key: &str, lo: i64, hi: i64, fallback: i64| int_or(s.get(key), lo, hi, fallback);
    l.enabled = bool_or(s.get("enabled"), l.enabled);
    if let Some(Ok(protocol)) = s.get("protocol").cloned().map(serde_json::from_value) {
        l.protocol = protocol;
    }
    if let Some(Ok(pattern)) = s.get("pattern").cloned().map(serde_json::from_value) {
        l.pattern = pattern;
    }
    if let Some(Ok(color)) = s.get("color").cloned().map(serde_json::from_value) {
        l.color = color;
    }
    l.host = string_or(s.get("host"), std::mem::take(&mut l.host));
    l.brightness = int("brightness", 0, 100, i64::from(l.brightness)) as u8;
    l.size = int("size", 0, 100, i64::from(l.size)) as u8;
    l.min_height = int("minHeight", -100, 100, i64::from(l.min_height)) as i8;
}

#[cfg(test)]
mod tests {
    use super::super::Preferences;
    use super::*;

    #[test]
    fn laser_round_trips_and_hostile_values_never_add_light() {
        let mut p = Preferences::default();
        p.laser.enabled = true;
        p.laser.protocol = Protocol::EtherDream;
        p.laser.host = "dac.local".into();
        p.laser.min_height = 20;
        assert_eq!(Preferences::from_json(&p.to_json()).unwrap().laser, p.laser);
        let bad = r#"{"version":13,"laser":{"enabled":"yes","protocol":"usb","brightness":1000,"size":-1,
            "minHeight":-500,"color":[999,0,0],"armed":true}}"#;
        assert_eq!(
            Preferences::from_json(bad).unwrap().laser,
            LaserPrefs::default()
        );
    }
}
