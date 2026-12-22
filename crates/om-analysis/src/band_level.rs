//! Loudness over time of the whole clip and of its bass, in fixed blocks. The bass comes from a
//! fourth-order low-pass, so a kick or a bass line shows and a pad or a voice does not.

use crate::AudioClip;
use om_dsp::{design_low_pass, Biquad};

/// Dynamic range of every level here, in dB below the clip's loudest block.
pub(crate) const RANGE_DB: f64 = 40.0;
/// Kick and bass fundamentals sit below this; most chords, voices and snares sit above it.
const LOW_BAND_HZ: f32 = 150.0;
/// Q values of the two sections of a fourth-order Butterworth low-pass.
const BUTTERWORTH_4_Q: [f32; 2] = [0.541_196_1, 1.306_563];
/// Keeps the logarithm finite on digital silence.
const POWER_FLOOR: f64 = 1.0e-12;

/// Samples per block of `hop_seconds`; at least one.
pub(crate) fn hop_samples(clip: &AudioClip, hop_seconds: f64) -> usize {
    (hop_seconds * clip.sample_rate).max(1.0) as usize
}

/// Mean power of each `hop`-sample block (the last one may be shorter).
pub(crate) fn block_power(samples: &[f32], hop: usize) -> Vec<f64> {
    power_through(samples, hop, |s| s)
}

/// [`block_power`] of the bass alone.
pub(crate) fn low_block_power(clip: &AudioClip, hop: usize) -> Vec<f64> {
    let mut filters = BUTTERWORTH_4_Q.map(|q| {
        let mut filter = Biquad::new();
        filter.set_coeffs(design_low_pass(clip.sample_rate as f32, LOW_BAND_HZ, q));
        filter
    });
    power_through(&clip.samples, hop, |s| {
        filters.iter_mut().fold(s, |x, f| f.process_sample(0, x))
    })
}

fn power_through(samples: &[f32], hop: usize, mut through: impl FnMut(f32) -> f32) -> Vec<f64> {
    samples
        .chunks(hop.max(1))
        .map(|block| {
            let sum: f64 = block.iter().map(|&s| f64::from(through(s)).powi(2)).sum();
            sum / block.len() as f64
        })
        .collect()
}

pub(crate) fn to_db(power: f64) -> f64 {
    10.0 * (power + POWER_FLOOR).log10()
}

/// Loudest entry of `power` in dB; `None` when it is empty.
pub(crate) fn top_db(power: &[f64]) -> Option<f64> {
    power.iter().copied().reduce(f64::max).map(to_db)
}

/// 0..1 over the [`RANGE_DB`] below `top`.
pub(crate) fn level(power: f64, top: f64) -> f64 {
    ((to_db(power) - (top - RANGE_DB)) / RANGE_DB).clamp(0.0, 1.0)
}

/// Power of a [`level`], relative to the loudest block.
pub(crate) fn level_power(level: f32) -> f64 {
    10.0f64.powf((f64::from(level) - 1.0) * RANGE_DB / 10.0)
}

/// Level of the mean power of `levels`. The bass is averaged this way: with one kick a bar, a mean
/// of levels swings with the number of silent blocks between the kicks.
pub(crate) fn mean_level(levels: &[f32]) -> f64 {
    let sum: f64 = levels.iter().map(|&v| level_power(v)).sum();
    level(sum / levels.len().max(1) as f64, 0.0)
}
