//! Constants and validation of the OpenMixer timecode v1 signal.

use crate::DvsError;

/// Pilot tone frequency at normal speed.
pub const PILOT_HZ: f64 = 6_000.0;
/// Position tone frequency at vinyl position 0.
pub const POSITION_LOW_HZ: f64 = 400.0;
/// Position tone frequency at the end of the vinyl.
pub const POSITION_HIGH_HZ: f64 = 2_000.0;
/// Default vinyl side length.
pub const DEFAULT_VINYL_SECONDS: f64 = 900.0;
/// Shortest accepted vinyl length.
pub const MIN_VINYL_SECONDS: f64 = 10.0;
/// Longest accepted vinyl length (position resolution falls as the side gets longer).
pub const MAX_VINYL_SECONDS: f64 = 3_600.0;
/// Lowest supported sample rate.
pub const MIN_SAMPLE_RATE: f64 = 44_100.0;
/// Highest supported sample rate.
pub const MAX_SAMPLE_RATE: f64 = 96_000.0;

/// Share of the right channel given to the direction marker; the rest is the position tone.
pub(crate) const MARKER_SHARE: f64 = 0.2;

/// Position tone frequency at normal speed; `position` is clamped to the vinyl.
pub fn position_tone_hz(position: f64, vinyl_length: f64) -> f64 {
    let along = (position / vinyl_length).clamp(0.0, 1.0);
    POSITION_LOW_HZ + along * (POSITION_HIGH_HZ - POSITION_LOW_HZ)
}

pub(crate) fn check_sample_rate(rate: f64) -> Result<f64, DvsError> {
    if (MIN_SAMPLE_RATE..=MAX_SAMPLE_RATE).contains(&rate) {
        Ok(rate)
    } else {
        Err(DvsError::SampleRate(rate))
    }
}

pub(crate) fn check_vinyl_length(seconds: f64) -> Result<f64, DvsError> {
    if (MIN_VINYL_SECONDS..=MAX_VINYL_SECONDS).contains(&seconds) {
        Ok(seconds)
    } else {
        Err(DvsError::VinylLength(seconds))
    }
}
