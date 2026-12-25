//! Frame rates and the mapping between seconds and `hh:mm:ss:ff`, including drop frame.

use serde::{Deserialize, Serialize};

const MINUTES_PER_DAY: u64 = 24 * 60;

/// The four SMPTE rates a desk expects.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum FrameRate {
    #[serde(rename = "24")]
    F24,
    #[serde(rename = "25")]
    F25,
    /// 30000/1001 frames per second with drop-frame numbering.
    #[serde(rename = "29.97df")]
    F2997Df,
    #[default]
    #[serde(rename = "30")]
    F30,
}

impl FrameRate {
    pub const ALL: [FrameRate; 4] = [Self::F24, Self::F25, Self::F2997Df, Self::F30];

    /// Frames per second of real time.
    pub fn fps(self) -> f64 {
        match self {
            Self::F24 => 24.0,
            Self::F25 => 25.0,
            Self::F2997Df => 30_000.0 / 1001.0,
            Self::F30 => 30.0,
        }
    }

    /// Frame numbers per displayed second.
    pub fn nominal(self) -> u64 {
        match self {
            Self::F24 => 24,
            Self::F25 => 25,
            Self::F2997Df | Self::F30 => 30,
        }
    }

    /// The two rate bits of an MTC hours byte.
    pub fn mtc_code(self) -> u8 {
        match self {
            Self::F24 => 0,
            Self::F25 => 1,
            Self::F2997Df => 2,
            Self::F30 => 3,
        }
    }

    pub fn from_mtc_code(code: u8) -> Self {
        match code & 3 {
            0 => Self::F24,
            1 => Self::F25,
            2 => Self::F2997Df,
            _ => Self::F30,
        }
    }

    pub fn drop_frame(self) -> bool {
        self == Self::F2997Df
    }

    /// Frames in one 24 h cycle.
    pub fn frames_per_day(self) -> u64 {
        let nominal = self.nominal() * 60 * MINUTES_PER_DAY;
        if self.drop_frame() {
            // Two numbers skipped every minute except each tenth.
            nominal - 2 * (MINUTES_PER_DAY - MINUTES_PER_DAY / 10)
        } else {
            nominal
        }
    }

    /// The frame index at `seconds`, wrapped into one day (negative times count back from 24 h).
    pub fn frame_at(self, seconds: f64) -> u64 {
        if !seconds.is_finite() {
            return 0;
        }
        // The nudge keeps an exact frame boundary from rounding down to the frame before.
        let frames = (seconds * self.fps() + 1e-6).floor() as i64;
        frames.rem_euclid(self.frames_per_day() as i64) as u64
    }
}

/// A displayed timecode value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Timecode {
    pub hours: u8,
    pub minutes: u8,
    pub seconds: u8,
    pub frames: u8,
}

impl Timecode {
    pub fn from_frame(index: u64, rate: FrameRate) -> Self {
        let index = index % rate.frames_per_day();
        let nominal = rate.nominal();
        let number = if rate.drop_frame() {
            // 17982 real frames per ten minutes; 1798 per dropped minute.
            let (tens, rest) = (index / 17_982, index % 17_982);
            let dropped = 18 * tens + if rest < 2 { 0 } else { 2 * ((rest - 2) / 1798) };
            index + dropped
        } else {
            index
        };
        Self {
            hours: (number / (nominal * 3600) % 24) as u8,
            minutes: (number / (nominal * 60) % 60) as u8,
            seconds: (number / nominal % 60) as u8,
            frames: (number % nominal) as u8,
        }
    }

    pub fn to_frame(self, rate: FrameRate) -> u64 {
        let minutes = u64::from(self.hours) * 60 + u64::from(self.minutes);
        let number =
            (minutes * 60 + u64::from(self.seconds)) * rate.nominal() + u64::from(self.frames);
        if rate.drop_frame() {
            number - 2 * (minutes - minutes / 10)
        } else {
            number
        }
    }

    pub fn at(seconds: f64, rate: FrameRate) -> Self {
        Self::from_frame(rate.frame_at(seconds), rate)
    }
}

impl std::fmt::Display for Timecode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{:02}:{:02}:{:02}:{:02}",
            self.hours, self.minutes, self.seconds, self.frames
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_rate_round_trips_frame_numbers() {
        for rate in FrameRate::ALL {
            for index in (0..rate.frames_per_day()).step_by(997) {
                assert_eq!(Timecode::from_frame(index, rate).to_frame(rate), index);
            }
        }
    }

    #[test]
    fn drop_frame_skips_two_numbers_except_each_tenth_minute() {
        let r = FrameRate::F2997Df;
        assert_eq!(Timecode::from_frame(1799, r).to_string(), "00:00:59:29");
        assert_eq!(Timecode::from_frame(1800, r).to_string(), "00:01:00:02");
        assert_eq!(Timecode::from_frame(17_982, r).to_string(), "00:10:00:00");
        // Drop frame stays within a few frames of the wall clock after an hour.
        assert_eq!(Timecode::at(3600.0, r).to_string(), "01:00:00:00");
    }

    #[test]
    fn negative_and_nan_times_stay_in_range() {
        assert_eq!(
            Timecode::at(-1.0, FrameRate::F25).to_string(),
            "23:59:59:00"
        );
        assert_eq!(Timecode::at(f64::NAN, FrameRate::F25), Timecode::default());
    }
}
