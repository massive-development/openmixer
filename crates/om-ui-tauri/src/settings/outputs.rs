//! Wire forms of the DMX and OSC settings pages.

use om_lighting::dmx::{DmxProtocol, Fixture};
use serde::{Deserialize, Serialize};

/// What a network output is doing.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputStatus {
    pub running: bool,
    pub packets: u64,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DmxLimits {
    pub max_fixtures: u32,
    pub max_universe: u16,
    pub max_count: u16,
    pub min_fps: u8,
    pub max_fps: u8,
    pub max_priority: u8,
    pub min_sensitivity: u8,
    pub max_sensitivity: u8,
    pub min_flashes: u8,
    pub max_flashes: u8,
}

/// The DMX page.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DmxPage {
    pub enabled: bool,
    pub protocol: DmxProtocol,
    pub host: String,
    pub multicast: bool,
    pub priority: u8,
    pub fps: u8,
    pub brightness: u8,
    pub sensitivity: u8,
    pub max_flashes: u8,
    pub auto_gain: bool,
    /// `#rrggbb`, decks A to D.
    pub deck_colors: Vec<String>,
    pub fixtures: Vec<Fixture>,
    pub limits: DmxLimits,
    pub status: OutputStatus,
}

/// One edit of the DMX page.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "field", rename_all = "camelCase", deny_unknown_fields)]
pub enum DmxChange {
    Enable {
        value: bool,
    },
    Protocol {
        value: DmxProtocol,
    },
    Host {
        value: String,
    },
    Multicast {
        value: bool,
    },
    Priority {
        value: u32,
    },
    Fps {
        value: u32,
    },
    Brightness {
        value: u32,
    },
    Sensitivity {
        value: u32,
    },
    MaxFlashes {
        value: u32,
    },
    AutoGain {
        value: bool,
    },
    DeckColor {
        index: usize,
        value: String,
    },
    /// The whole patch.
    Fixtures {
        value: Vec<Fixture>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OscLimits {
    pub min_rate: u8,
    pub max_rate: u8,
}

/// The OSC page.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OscPage {
    pub enabled: bool,
    pub host: String,
    pub port: u16,
    pub rate: u8,
    pub limits: OscLimits,
    pub status: OutputStatus,
}

/// One edit of the OSC page.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "field", rename_all = "camelCase", deny_unknown_fields)]
pub enum OscChange {
    Enable { value: bool },
    Host { value: String },
    Port { value: u32 },
    Rate { value: u32 },
}

#[cfg(test)]
mod tests {
    use super::*;
    use om_lighting::dmx::{FixtureFollow, FixtureProfile};

    // The same literals are sent by `web/src/lib/settings/outputs.ts`.
    #[test]
    fn every_change_the_pages_send_reads() {
        let dmx = |json: &str| serde_json::from_str::<DmxChange>(json).unwrap();
        assert_eq!(
            dmx(r#"{"field":"protocol","value":"sacn"}"#),
            DmxChange::Protocol {
                value: DmxProtocol::Sacn
            }
        );
        assert_eq!(
            dmx(r##"{"field":"deckColor","index":1,"value":"#000000"}"##),
            DmxChange::DeckColor {
                index: 1,
                value: "#000000".into()
            }
        );
        let patch = r#"{"field":"fixtures","value":[{"universe":1,"address":1,"count":2,
            "profile":"rgbw","follow":"spectrum"}]}"#;
        assert_eq!(
            dmx(patch),
            DmxChange::Fixtures {
                value: vec![Fixture {
                    count: 2,
                    profile: FixtureProfile::Rgbw,
                    follow: FixtureFollow::Spectrum,
                    ..Fixture::default()
                }]
            }
        );
        for field in ["enable", "multicast", "autoGain"] {
            dmx(&format!(r#"{{"field":"{field}","value":true}}"#));
        }
        for field in ["priority", "fps", "brightness", "sensitivity", "maxFlashes"] {
            dmx(&format!(r#"{{"field":"{field}","value":1}}"#));
        }
        let osc = |json: &str| serde_json::from_str::<OscChange>(json).unwrap();
        osc(r#"{"field":"enable","value":true}"#);
        osc(r#"{"field":"host","value":"a"}"#);
        assert_eq!(
            osc(r#"{"field":"port","value":9000}"#),
            OscChange::Port { value: 9000 }
        );
        osc(r#"{"field":"rate","value":30}"#);
    }

    #[test]
    fn the_status_is_camel_case() {
        let status = OutputStatus {
            running: true,
            packets: 2,
            error: None,
        };
        assert_eq!(
            serde_json::to_string(&status).unwrap(),
            r#"{"running":true,"packets":2,"error":null}"#
        );
    }
}
