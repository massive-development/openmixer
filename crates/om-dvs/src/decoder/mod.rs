//! Streaming timecode decoder.
//!
//! Every [`HOP_SECONDS`] a short window gives speed and direction and a long window gives an
//! absolute position fix; in between, the position is dead-reckoned from the speed. Results do not
//! depend on how the input is split into blocks. Nothing allocates after construction. A short
//! unreadable span keeps the last speed (see `holdover`).

mod history;
mod holdover;
pub(crate) mod pair;
mod reading;
mod track;

pub use reading::{DvsReading, SignalState};

use crate::signal;
use crate::tone::{self, Window};
use crate::DvsError;
use history::History;
use holdover::Holdover;
use track::Tracker;

/// Slowest readable speed factor.
pub const MIN_SPEED: f64 = 0.1;
/// Fastest readable speed factor.
pub const MAX_SPEED: f64 = 3.4;
/// Below this RMS (about -50 dBFS) a channel counts as silent.
pub(crate) const MIN_RMS: f64 = 0.003_16;
/// Analysis interval.
const HOP_SECONDS: f64 = 0.005;
/// Speed window: short, so scratches are followed.
const SPEED_SECONDS: f64 = 0.012;
/// Position window: long, so the frequency ratio is precise.
pub(crate) const POSITION_SECONDS: f64 = 0.05;
const MIN_SPEED_PURITY: f64 = 0.7;
const MIN_FIX_PURITY: f64 = 0.9;
/// Fewer position-tone cycles than this in the long window are too coarse for a fix.
const MIN_FIX_CYCLES: f64 = 6.0;

/// Decodes interleaved stereo timecode into speed and position.
pub struct TimecodeDecoder {
    sample_rate: f64,
    vinyl_length: f64,
    history: History,
    short: Window,
    long: Window,
    scratch: Vec<f32>,
    hop: usize,
    since_analysis: usize,
    tracker: Tracker,
    holdover: Holdover,
    reading: DvsReading,
}

impl TimecodeDecoder {
    pub fn new(sample_rate: f64, vinyl_length_seconds: f64) -> Result<Self, DvsError> {
        let sample_rate = signal::check_sample_rate(sample_rate)?;
        let vinyl_length = signal::check_vinyl_length(vinyl_length_seconds)?;
        let frames = |seconds: f64| (seconds * sample_rate).round() as usize;
        let long = Window::new(frames(POSITION_SECONDS));
        Ok(Self {
            sample_rate,
            vinyl_length,
            history: History::new(long.len()),
            short: Window::new(frames(SPEED_SECONDS)),
            scratch: vec![0.0; long.len()],
            long,
            hop: frames(HOP_SECONDS),
            since_analysis: 0,
            tracker: Tracker::default(),
            holdover: Holdover::default(),
            reading: DvsReading {
                remaining_seconds: vinyl_length,
                ..DvsReading::default()
            },
        })
    }

    /// Configured vinyl length in seconds.
    pub fn vinyl_length(&self) -> f64 {
        self.vinyl_length
    }

    /// Consumes interleaved stereo (a trailing odd sample is ignored) and reports the state.
    pub fn process(&mut self, interleaved: &[f32]) -> DvsReading {
        for frame in interleaved.chunks_exact(2) {
            self.history.push(finite(frame[0]), finite(frame[1]));
            self.since_analysis += 1;
            if self.since_analysis >= self.hop {
                self.analyse();
                self.since_analysis = 0;
            }
        }
        self.current()
    }

    /// Same as [`Self::process`] for a block of stereo frames.
    pub fn process_frames(&mut self, frames: &[[f32; 2]]) -> DvsReading {
        self.process(frames.as_flattened())
    }

    /// The latest reading, extrapolated to the newest sample.
    fn current(&self) -> DvsReading {
        let mut reading = self.reading;
        if reading.locked {
            let ahead = reading.speed * self.since_analysis as f64 / self.sample_rate;
            reading.position_seconds =
                (reading.position_seconds + ahead).clamp(0.0, self.vinyl_length);
        }
        reading.remaining_seconds = self.vinyl_length - reading.position_seconds;
        reading
    }

    fn analyse(&mut self) {
        let step = self.hop as f64 / self.sample_rate;
        match self.measure_speed() {
            Ok(speed) => {
                self.holdover.read(speed);
                self.tracker.advance(speed * step, self.vinyl_length);
                if let Some(fix) = self.measure_position(speed) {
                    self.tracker.fix(fix);
                }
                self.publish(speed, self.lock_state());
            }
            Err(state) => self.unread(state, step),
        }
    }

    /// Keeps the last speed through a short bad span, else reports the loss.
    fn unread(&mut self, state: SignalState, step: f64) {
        let audible = f64::from(self.reading.left_rms.max(self.reading.right_rms)) >= MIN_RMS;
        match self.holdover.bridge(step, audible) {
            Some(speed) => {
                self.tracker.advance(speed * step, self.vinyl_length);
                self.publish(speed, self.lock_state());
            }
            None => {
                self.tracker.lose(step);
                self.publish(0.0, state);
            }
        }
    }

    fn lock_state(&self) -> SignalState {
        if self.tracker.has_fix {
            SignalState::Locked
        } else {
            SignalState::Acquiring
        }
    }

    fn publish(&mut self, speed: f64, state: SignalState) {
        self.reading.speed = speed;
        self.reading.state = state;
        self.reading.locked = state == SignalState::Locked;
        self.reading.position_seconds = self.tracker.position;
    }

    fn measure_speed(&mut self) -> Result<f64, SignalState> {
        let (left, right) = self
            .history
            .last(self.short.len())
            .ok_or(SignalState::NoSignal)?;
        let (lr, rr) = (tone::stats(left).1.sqrt(), tone::stats(right).1.sqrt());
        (self.reading.left_rms, self.reading.right_rms) = (lr as f32, rr as f32);
        self.reading.purity = 0.0;
        if lr < MIN_RMS || rr < MIN_RMS {
            return Err(SignalState::NoSignal);
        }
        let pilot = pair::find_pilot(left, right, &self.short).ok_or(SignalState::Stopped)?;
        let speed = pilot.speed(self.sample_rate);
        self.reading.purity = pilot.tone.purity as f32;
        self.reading.swapped = pilot.swapped;
        if speed < MIN_SPEED {
            return Err(SignalState::Stopped);
        }
        // Slack so the limit itself is not rejected by rounding.
        if speed > MAX_SPEED * 1.001 || pilot.tone.purity < MIN_SPEED_PURITY {
            return Err(SignalState::Unreadable);
        }
        let direction = pilot.direction().ok_or(SignalState::Unreadable)?;
        Ok(direction * speed)
    }

    /// Absolute position now, from the long window's centre plus the distance travelled since.
    fn measure_position(&mut self, speed: f64) -> Option<f64> {
        let (left, right) = self.history.last(self.long.len())?;
        let pilot = pair::find_pilot(left, right, &self.long)?;
        let position = pilot.position_tone(&self.long, &mut self.scratch)?;
        let cycles = position.omega * self.long.len() as f64 / std::f64::consts::TAU;
        let clean = pilot.tone.purity >= MIN_FIX_PURITY && position.purity >= MIN_FIX_PURITY;
        if !clean || cycles < MIN_FIX_CYCLES {
            return None;
        }
        let centre = pair::encoded_position(&pilot.tone, &position, self.vinyl_length)?;
        let lag = self.long.len() as f64 / 2.0 / self.sample_rate;
        Some((centre + speed * lag).clamp(0.0, self.vinyl_length))
    }
}

fn finite(sample: f32) -> f32 {
    if sample.is_finite() {
        sample
    } else {
        0.0
    }
}
