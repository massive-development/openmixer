use std::fmt;

/// One input channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Channel {
    Left,
    Right,
}

impl fmt::Display for Channel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Left => "left",
            Self::Right => "right",
        })
    }
}

/// A calibration finding, listed in the order to fix them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum CalibrationIssue {
    NoSignal(Channel),
    LowSignal(Channel),
    Clipping,
    InsufficientHeadroom,
    MonoSignal,
    LeftRightSwapped,
    InvertedChannel,
    LowFrequencyInterference,
    ExcessiveNoise,
    InvalidSignal,
}

impl CalibrationIssue {
    /// A fix-it sentence to show the user.
    pub fn hint(self) -> &'static str {
        match self {
            Self::NoSignal(Channel::Left) => {
                "No signal on the left channel: check the left cable, cartridge lead and input selection."
            }
            Self::NoSignal(Channel::Right) => {
                "No signal on the right channel: check the right cable, cartridge lead and input selection."
            }
            Self::LowSignal(Channel::Left) => {
                "The left channel is very quiet: raise the input gain, use the phono input and clean the stylus."
            }
            Self::LowSignal(Channel::Right) => {
                "The right channel is very quiet: raise the input gain, use the phono input and clean the stylus."
            }
            Self::Clipping => {
                "The input is clipping: turn the input gain down, or switch from phono to line level."
            }
            Self::InsufficientHeadroom => {
                "The input is close to full scale: turn the input gain down a few decibels."
            }
            Self::MonoSignal => {
                "Both channels carry the same signal: turn off any mono switch and check the stereo wiring."
            }
            Self::LeftRightSwapped => {
                "Left and right are swapped: swap the two input plugs or the cartridge leads."
            }
            Self::InvertedChannel => {
                "One channel is inverted, so the record plays backwards: turn off any phase invert and check that no lead has its two wires crossed."
            }
            Self::LowFrequencyInterference => {
                "Rumble or hum detected: connect the turntable ground wire and keep cables away from power supplies."
            }
            Self::ExcessiveNoise => {
                "The signal is noisy: clean the record and stylus, and check the cable connections."
            }
            Self::InvalidSignal => {
                "No timecode recognised: play an OpenMixer timecode record at normal speed on this input and check for heavy noise or distortion."
            }
        }
    }
}
