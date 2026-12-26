//! `om-dvs`: Digital vinyl system: timecode control of the decks.
//!
//! # OpenMixer timecode v1
//!
//! An original, clean-room stereo signal. At normal speed (`1.0`):
//!
//! | channel | content |
//! |---------|---------|
//! | left    | pilot tone, `A·cos(θp)`, [`PILOT_HZ`] (6000 Hz) |
//! | right   | position tone, `0.8·A·cos(θs)`, plus a direction marker `0.2·A·sin(θp)` |
//!
//! The position tone rises linearly with the absolute vinyl position, from
//! [`POSITION_LOW_HZ`] (400 Hz) at 0 s to [`POSITION_HIGH_HZ`] (2000 Hz) at the vinyl length
//! (default [`DEFAULT_VINYL_SECONDS`]). Playback speed scales both phases, backwards too, so:
//!
//! * speed = received pilot frequency / 6000,
//! * position = from `6000 · f_position / f_pilot` (independent of speed, wow and flutter),
//! * direction = sign of the marker's quadrature against the pilot (`+90°` or `-90°`), which a
//!   single real tone per channel could not tell,
//! * swapped channels = the pilot (always over three times higher) is on the right.
//!
//! Threads: [`DvsInputTap::push`] runs on the audio thread. [`TimecodeDecoder::process`] does not
//! allocate either, but is meant for the thread draining [`DvsInputConsumer`]. Everything else is
//! control-side.

mod calibration;
mod controller;
mod decoder;
mod error;
mod export;
mod generator;
mod input;
mod mode;
mod signal;
mod tone;

pub use calibration::{CalibrationIssue, CalibrationReport, Channel, ChannelMeasure};
pub use controller::{DvsAction, DvsActions, DvsController, DvsUpdate, MAX_DECK_RATE};
pub use decoder::{DvsReading, SignalState, TimecodeDecoder, MAX_SPEED, MIN_SPEED};
pub use error::DvsError;
pub use export::{export_wav, ExportError, EXPORT_SAMPLE_RATES};
pub use generator::TimecodeGenerator;
pub use input::{DvsInput, DvsInputConsumer, DvsInputTap, INPUT_RING_SAMPLES};
pub use mode::DvsMode;
pub use signal::{
    position_tone_hz, DEFAULT_VINYL_SECONDS, MAX_SAMPLE_RATE, MAX_VINYL_SECONDS, MIN_SAMPLE_RATE,
    MIN_VINYL_SECONDS, PILOT_HZ, POSITION_HIGH_HZ, POSITION_LOW_HZ,
};
