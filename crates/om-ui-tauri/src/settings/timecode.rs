//! The Timecode page's wire formats.

use om_timecode::FrameRate;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TimecodePage {
    pub mtc_enabled: bool,
    pub midi_port: String,
    pub ports: Vec<TimecodePort>,
    pub ltc_enabled: bool,
    /// 1-based; 0 = none chosen.
    pub ltc_channel: u16,
    pub max_ltc_channel: u16,
    /// Percent.
    pub ltc_level: u8,
    pub rate: FrameRate,
    pub rates: Vec<FrameRate>,
    /// 1-based deck; 0 follows the deck being heard.
    pub lead: u8,
    pub decks: Vec<TimecodeDeck>,
    pub max_offset_seconds: f64,
    pub status: TimecodeStatusDto,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct TimecodePort {
    pub id: String,
    pub name: String,
}

/// The track on a deck and its stored offset.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TimecodeDeck {
    /// 1-based.
    pub deck: usize,
    /// Empty when the deck has no library track, which then has no offset.
    pub title: String,
    pub offset_seconds: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TimecodeStatusDto {
    pub lead: Option<usize>,
    pub time: String,
    pub running: bool,
    pub mtc_error: Option<String>,
    pub ltc_problem: Option<String>,
}

/// One edit of the Timecode page.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "field", rename_all = "camelCase", deny_unknown_fields)]
pub enum TimecodeChange {
    MtcEnable { value: bool },
    MidiPort { value: String },
    LtcEnable { value: bool },
    LtcChannel { value: u32 },
    LtcLevel { value: u32 },
    Rate { value: FrameRate },
    Lead { value: u32 },
    Offset { deck: usize, value: f64 },
}
