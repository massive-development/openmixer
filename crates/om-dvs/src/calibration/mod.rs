//! Calibration diagnostics for a captured stretch of the input, taken while the timecode record
//! plays at normal speed (a slower record pushes the position tone into the rumble band).

mod issue;
mod measure;
mod tonal;

pub use issue::{CalibrationIssue, Channel};
pub use measure::ChannelMeasure;

use crate::{signal, DvsError};
use measure::{db_to_power, power_to_db};

/// A channel below this RMS has no signal.
const NO_SIGNAL_DBFS: f64 = -60.0;
/// A channel below this RMS is too quiet for reliable tracking.
const LOW_SIGNAL_DBFS: f64 = -30.0;
/// Full-scale samples per channel before the input counts as clipping.
const CLIP_SAMPLES: usize = 4;
/// Peaks above this leave too little headroom for pops and wear.
const HEADROOM_DBFS: f64 = -1.0;
/// Channel correlation above this means both carry the same signal.
const MONO_CORRELATION: f64 = 0.98;
/// Low-frequency content above this, and close to the signal, is interference.
const LOW_FREQUENCY_DBFS: f64 = -40.0;
const LOW_FREQUENCY_RELATIVE_DB: f64 = -20.0;
/// Unexplained share of the power above this (under 20 dB SNR) is excessive noise.
const NOISE_SHARE: f64 = 0.01;
/// Share of blocks that must read as timecode.
const MIN_LOCKED_SHARE: f64 = 0.5;

/// Measurements of one capture.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CalibrationReport {
    pub left: ChannelMeasure,
    pub right: ChannelMeasure,
    /// Correlation between the channels, -1..=1.
    pub correlation: f64,
    /// Most of the capture reads as timecode.
    pub tonal_lock: bool,
    /// The pilot is on the right channel.
    pub swapped: bool,
    /// The direction marker and the position disagree: one channel is inverted.
    pub inverted: bool,
    /// Unexplained noise relative to the signal, when timecode was recognised.
    pub noise_dbc: Option<f64>,
}

impl CalibrationReport {
    /// Analyses interleaved stereo; needs at least 50 ms, a second or more is better.
    pub fn analyse(interleaved: &[f32], sample_rate: f64) -> Result<Self, DvsError> {
        let rate = signal::check_sample_rate(sample_rate)?;
        let needed = tonal::block_frames(rate);
        if interleaved.len() / 2 < needed {
            return Err(DvsError::TooShort { needed });
        }
        let (left, right) = split(interleaved);
        let (lm, rm) = (
            measure::channel(&left, rate),
            measure::channel(&right, rate),
        );
        let tonal = tonal::analyse(&left, &right, rate);
        let tonal_lock = tonal.locked_share >= MIN_LOCKED_SHARE;
        Ok(Self {
            left: lm,
            right: rm,
            correlation: measure::correlation(&left, &right),
            tonal_lock,
            swapped: tonal_lock && tonal.swapped_share > 0.5,
            inverted: tonal_lock && tonal.inverted,
            noise_dbc: tonal_lock.then(|| noise_dbc(&lm, &rm, tonal.residual_power)),
        })
    }

    /// Problems found, in a fixed order; empty means ready to play.
    pub fn issues(&self) -> Vec<CalibrationIssue> {
        let mut issues = Vec::new();
        self.level_issues(&mut issues);
        self.signal_issues(&mut issues);
        issues.sort_unstable();
        issues
    }

    fn channels(&self) -> [(Channel, &ChannelMeasure); 2] {
        [(Channel::Left, &self.left), (Channel::Right, &self.right)]
    }

    fn clipping(&self) -> bool {
        self.channels()
            .iter()
            .any(|(_, c)| c.clipped_samples >= CLIP_SAMPLES)
    }

    fn low_frequency(&self) -> bool {
        self.channels().iter().any(|(_, c)| {
            c.low_frequency_dbfs > LOW_FREQUENCY_DBFS
                && c.low_frequency_dbfs > c.rms_dbfs + LOW_FREQUENCY_RELATIVE_DB
        })
    }

    fn level_issues(&self, issues: &mut Vec<CalibrationIssue>) {
        for (channel, c) in self.channels() {
            if c.rms_dbfs < NO_SIGNAL_DBFS {
                issues.push(CalibrationIssue::NoSignal(channel));
            } else if c.rms_dbfs < LOW_SIGNAL_DBFS {
                issues.push(CalibrationIssue::LowSignal(channel));
            }
        }
        if self.clipping() {
            issues.push(CalibrationIssue::Clipping);
        } else if self
            .channels()
            .iter()
            .any(|(_, c)| c.peak_dbfs > HEADROOM_DBFS)
        {
            issues.push(CalibrationIssue::InsufficientHeadroom);
        }
        if self.low_frequency() {
            issues.push(CalibrationIssue::LowFrequencyInterference);
        }
    }

    /// Content checks, which only mean something with signal on both channels.
    fn signal_issues(&self, issues: &mut Vec<CalibrationIssue>) {
        if self
            .channels()
            .iter()
            .any(|(_, c)| c.rms_dbfs < NO_SIGNAL_DBFS)
        {
            return;
        }
        if self.correlation.abs() > MONO_CORRELATION {
            issues.push(CalibrationIssue::MonoSignal);
            return;
        }
        if self.swapped {
            issues.push(CalibrationIssue::LeftRightSwapped);
        }
        if self.inverted {
            issues.push(CalibrationIssue::InvertedChannel);
        }
        // Clipping and hum already explain distortion or a failed read.
        if self.clipping() || self.low_frequency() {
            return;
        }
        match self.noise_dbc {
            Some(noise) if noise > power_to_db(NOISE_SHARE) => {
                issues.push(CalibrationIssue::ExcessiveNoise);
            }
            None => issues.push(CalibrationIssue::InvalidSignal),
            Some(_) => {}
        }
    }
}

/// Residual power over signal power, not counting what the low-frequency check already covers.
fn noise_dbc(left: &ChannelMeasure, right: &ChannelMeasure, residual: f64) -> f64 {
    let low = db_to_power(left.low_frequency_dbfs) + db_to_power(right.low_frequency_dbfs);
    let total = db_to_power(left.rms_dbfs) + db_to_power(right.rms_dbfs);
    power_to_db((residual - low).max(0.0) / total.max(1e-14))
}

fn split(interleaved: &[f32]) -> (Vec<f32>, Vec<f32>) {
    interleaved
        .chunks_exact(2)
        .map(|f| {
            let clean = |s: f32| if s.is_finite() { s } else { 0.0 };
            (clean(f[0]), clean(f[1]))
        })
        .unzip()
}
