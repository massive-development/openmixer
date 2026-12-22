//! Synthetic test signals for analysis tests (no copyrighted audio), plus a temporary-file helper
//! for the file-backed tests.

use crate::AudioClip;
use om_testing::fs::TempDir;
use om_testing::signals::sine_amp;
use std::f64::consts::PI;
use std::path::{Path, PathBuf};

pub const RATE: f64 = 44_100.0;

pub fn silence(seconds: f64, rate: f64) -> AudioClip {
    AudioClip::new(vec![0.0; (seconds * rate) as usize], rate)
}

/// Deterministic noise source; the sequence is not bit-compatible with any other generator.
/// The tests that use it are tolerance-based, so the exact noise does not matter.
pub struct TestRandom(u64);

impl TestRandom {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    /// splitmix64, mapped to `[0, 1)`.
    pub fn next_f32(&mut self) -> f32 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        ((z >> 40) as f32) * (1.0 / 16_777_216.0)
    }
}

/// Damped 1 kHz burst (about 30 ms) at `time_seconds`.
pub fn add_click(clip: &mut AudioClip, time_seconds: f64, gain: f32) {
    add_damped_sine(clip, time_seconds, gain, 1000.0, 150.0, 0.03);
}

/// Kick-like low thump: damped 55 Hz sine, about 150 ms.
pub fn add_kick(clip: &mut AudioClip, time_seconds: f64, gain: f32) {
    add_damped_sine(clip, time_seconds, gain, 55.0, 25.0, 0.15);
}

fn add_damped_sine(
    clip: &mut AudioClip,
    time_seconds: f64,
    gain: f32,
    freq: f64,
    decay: f64,
    length_seconds: f64,
) {
    let rate = clip.sample_rate;
    let start = (time_seconds * rate) as usize;
    let length = (length_seconds * rate) as usize;
    for i in 0..length {
        let Some(sample) = clip.samples.get_mut(start + i) else {
            break;
        };
        let t = i as f64 / rate;
        *sample += gain * ((-t * decay).exp() * (2.0 * PI * freq * t).sin()) as f32;
    }
}

/// Click track. Every `beats_per_bar`-th beat, starting at beat `accent_beat`, also gets a kick
/// (negative `accent_beat` means no kicks).
pub fn click_track(
    bpm: f64,
    seconds: f64,
    first_beat_seconds: f64,
    accent_beat: i32,
    beats_per_bar: i32,
    rate: f64,
) -> AudioClip {
    let mut clip = silence(seconds, rate);
    let period = 60.0 / bpm;
    let mut beat = 0i32;
    let mut t = first_beat_seconds;
    while t < seconds {
        add_click(&mut clip, t, 0.8);
        if accent_beat >= 0 && beat % beats_per_bar == accent_beat {
            add_kick(&mut clip, t, 0.9);
        }
        t += period;
        beat += 1;
    }
    clip
}

/// Sine tone over the whole clip.
pub fn add_tone(clip: &mut AudioClip, freq: f64, gain: f32) {
    add_tone_between(clip, freq, gain, 0.0, f64::INFINITY);
}

/// Sine tone between `from_seconds` and `to_seconds` (clipped to the clip). The phase is set by
/// the absolute sample index, so adjacent tones join without a discontinuity.
pub fn add_tone_between(
    clip: &mut AudioClip,
    freq: f64,
    gain: f32,
    from_seconds: f64,
    to_seconds: f64,
) {
    let rate = clip.sample_rate;
    let from = (from_seconds * rate) as usize;
    let to = ((to_seconds * rate) as usize).min(clip.samples.len());
    let wave = sine_amp(freq, gain, rate, to);
    for (s, w) in clip.samples[from..to].iter_mut().zip(&wave[from..to]) {
        *s += w;
    }
}

pub fn add_noise(clip: &mut AudioClip, gain: f32, seed: u64) {
    let mut random = TestRandom::new(seed);
    for s in &mut clip.samples {
        *s += gain * (2.0 * random.next_f32() - 1.0);
    }
}

/// A unique path inside a temporary directory, removed on drop. The file itself is not created.
pub struct TempFile {
    _dir: TempDir,
    path: PathBuf,
}

impl TempFile {
    pub fn new(extension: &str) -> Self {
        let dir = TempDir::new("om_analysis");
        let path = dir.file(&format!("signal.{extension}"));
        Self { _dir: dir, path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// What plays in one part of a [`Song`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Part {
    /// Soft hats only.
    Quiet,
    /// Kick on every beat, a held bass note and hats.
    Full,
    /// The hats and a loud chord of `Full` without its kick and bass.
    NoBass,
    /// A soft held chord.
    Pad,
    /// A snare roll that gets louder and doubles its rate halfway, over no bass.
    Rise,
}

/// A track of known structure on a known grid.
pub struct Song<'a> {
    pub bpm: f64,
    pub beats_per_bar: usize,
    /// Time of the first downbeat; silence before it.
    pub downbeat_seconds: f64,
    /// Length in bars and content of each part.
    pub parts: &'a [(usize, Part)],
}

impl Song<'_> {
    pub fn beat_seconds(&self) -> f64 {
        60.0 / self.bpm
    }

    pub fn bar_seconds(&self) -> f64 {
        self.beat_seconds() * self.beats_per_bar as f64
    }

    /// Where each part starts after the first, in seconds.
    pub fn boundaries(&self) -> Vec<f64> {
        let mut bars = 0;
        let starts = self.parts.iter().map(|(length, _)| {
            bars += length;
            self.downbeat_seconds + bars as f64 * self.bar_seconds()
        });
        starts.take(self.parts.len().saturating_sub(1)).collect()
    }

    pub fn grid(&self) -> crate::BeatGridModel {
        crate::BeatGridModel::constant(
            self.bpm,
            RATE,
            self.downbeat_seconds * RATE,
            self.beats_per_bar as i32,
        )
    }

    pub fn render(&self) -> AudioClip {
        let bars: usize = self.parts.iter().map(|(length, _)| length).sum();
        let seconds = self.downbeat_seconds + bars as f64 * self.bar_seconds();
        let mut clip = silence(seconds, RATE);
        let mut from = self.downbeat_seconds;
        for &(length, part) in self.parts {
            self.play(&mut clip, part, from, length * self.beats_per_bar);
            from += length as f64 * self.bar_seconds();
        }
        clip
    }

    fn play(&self, clip: &mut AudioClip, part: Part, from: f64, beats: usize) {
        let beat = self.beat_seconds();
        let to = from + beats as f64 * beat;
        match part {
            Part::Pad => add_tone_between(clip, 330.0, 0.03, from, to),
            Part::NoBass => add_tone_between(clip, 440.0, 0.3, from, to),
            Part::Full => {
                add_tone_between(clip, 55.0, 0.3, from, to);
                (0..beats).for_each(|b| add_kick(clip, from + b as f64 * beat, 0.6));
            }
            Part::Quiet | Part::Rise => {}
        }
        for eighth in 0..beats * 2 {
            let t = from + eighth as f64 * beat / 2.0;
            let done = eighth as f64 / (beats * 2) as f64;
            match part {
                Part::Rise => self.roll(clip, t, done),
                Part::Pad => {}
                _ => add_click(clip, t, 0.05),
            }
        }
    }

    /// One eighth note of the snare roll, `done` of the way through it.
    fn roll(&self, clip: &mut AudioClip, t: f64, done: f64) {
        let gain = 0.03 * 10.0f64.powf(done) as f32;
        add_click(clip, t, gain);
        if done >= 0.5 {
            add_click(clip, t + self.beat_seconds() / 4.0, gain);
        }
    }
}
