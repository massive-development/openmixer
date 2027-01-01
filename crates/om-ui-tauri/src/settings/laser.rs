//! The Laser page's wire formats.

use om_laser::{Pattern, Protocol};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LaserPage {
    pub enabled: bool,
    pub protocol: Protocol,
    pub host: String,
    pub pattern: Pattern,
    pub patterns: Vec<Pattern>,
    /// `#rrggbb`.
    pub color: String,
    /// Percent.
    pub brightness: u8,
    pub size: u8,
    /// Percent; below this Size some figures are too small to be drawn.
    pub min_visible_size: u8,
    /// -100..=100.
    pub min_height: i8,
    pub status: LaserStatusDto,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LaserPhaseDto {
    #[default]
    Disarmed,
    Connecting,
    Armed,
    Fault,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LaserStatusDto {
    pub phase: LaserPhaseDto,
    pub error: Option<String>,
}

/// One edit or action of the Laser page.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "field", rename_all = "camelCase", deny_unknown_fields)]
pub enum LaserChange {
    Enable { value: bool },
    Protocol { value: Protocol },
    Host { value: String },
    Pattern { value: Pattern },
    Color { value: String },
    Brightness { value: u32 },
    Size { value: u32 },
    MinHeight { value: i32 },
    Arm { confirmed: bool },
    Disarm,
}
