//! Synthesises timecode v1, for tests, demos and calibration without a turntable.

use crate::signal::{self, MARKER_SHARE, PILOT_HZ};
use crate::DvsError;
use std::f64::consts::TAU;

/// Phase-continuous timecode source that moves along the vinyl as it renders.
#[derive(Debug, Clone)]
pub struct TimecodeGenerator {
    sample_rate: f64,
    vinyl_length: f64,
    amplitude: f64,
    position: f64,
    pilot_phase: f64,
    tone_phase: f64,
}

impl TimecodeGenerator {
    /// Starts at position 0 with a peak amplitude of 0.5.
    pub fn new(sample_rate: f64, vinyl_length_seconds: f64) -> Result<Self, DvsError> {
        Ok(Self {
            sample_rate: signal::check_sample_rate(sample_rate)?,
            vinyl_length: signal::check_vinyl_length(vinyl_length_seconds)?,
            amplitude: 0.5,
            position: 0.0,
            pilot_phase: 0.0,
            tone_phase: 0.0,
        })
    }

    /// Peak amplitude of each channel (full scale is 1.0).
    pub fn set_amplitude(&mut self, amplitude: f32) {
        self.amplitude = f64::from(amplitude.max(0.0));
    }

    /// Moves the needle (a needle drop); tone phases stay continuous.
    pub fn set_position(&mut self, seconds: f64) {
        self.position = seconds.clamp(0.0, self.vinyl_length);
    }

    /// Current needle position in seconds.
    pub fn position(&self) -> f64 {
        self.position
    }

    /// Fills interleaved stereo at `speed` (1.0 normal, negative backwards, 0 stopped).
    pub fn render(&mut self, speed: f64, out: &mut [f32]) {
        for frame in out.chunks_exact_mut(2) {
            let (left, right) = self.next_frame(speed);
            frame[0] = left;
            frame[1] = right;
        }
    }

    /// Renders `frames` stereo frames into a new buffer.
    pub fn render_vec(&mut self, speed: f64, frames: usize) -> Vec<f32> {
        let mut out = vec![0.0; frames * 2];
        self.render(speed, &mut out);
        out
    }

    fn next_frame(&mut self, speed: f64) -> (f32, f32) {
        let tone = 0.8_f64.mul_add(self.tone_phase.cos(), MARKER_SHARE * self.pilot_phase.sin());
        let left = self.amplitude * self.pilot_phase.cos();
        let right = self.amplitude * tone;
        self.advance(speed);
        (left as f32, right as f32)
    }

    fn advance(&mut self, speed: f64) {
        let tone_hz = signal::position_tone_hz(self.position, self.vinyl_length);
        let step = TAU * speed / self.sample_rate;
        self.pilot_phase = (self.pilot_phase + step * PILOT_HZ).rem_euclid(TAU);
        self.tone_phase = (self.tone_phase + step * tone_hz).rem_euclid(TAU);
        self.set_position(self.position + speed / self.sample_rate);
    }
}
