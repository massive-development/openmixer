//! Raw per-channel level measurements.

use crate::tone;
use std::f64::consts::{PI, SQRT_2};

/// Samples at or above this magnitude count as clipped.
const CLIP_LEVEL: f32 = 0.999;
/// Corner of the rumble/hum filter; far below the lowest position tone at normal speed.
const LOW_CUTOFF_HZ: f64 = 100.0;
/// Filter settling time ignored by the low-frequency measurement.
const SETTLE_SECONDS: f64 = 0.04;
/// Reported instead of minus infinity.
const FLOOR_DB: f64 = -140.0;

/// Levels of one channel.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChannelMeasure {
    pub peak_dbfs: f64,
    /// RMS with the DC offset removed.
    pub rms_dbfs: f64,
    /// RMS below about 100 Hz, DC included.
    pub low_frequency_dbfs: f64,
    pub dc_offset: f64,
    /// Samples at full scale.
    pub clipped_samples: usize,
}

pub(crate) fn power_to_db(power: f64) -> f64 {
    (10.0 * power.max(1e-14).log10()).max(FLOOR_DB)
}

pub(crate) fn db_to_power(db: f64) -> f64 {
    10.0_f64.powf(db / 10.0)
}

pub(crate) fn channel(samples: &[f32], sample_rate: f64) -> ChannelMeasure {
    let (mean, variance) = tone::stats(samples);
    let peak = samples.iter().fold(0.0_f32, |p, s| p.max(s.abs()));
    ChannelMeasure {
        peak_dbfs: power_to_db(f64::from(peak).powi(2)),
        rms_dbfs: power_to_db(variance),
        low_frequency_dbfs: power_to_db(low_power(samples, sample_rate)),
        dc_offset: mean,
        clipped_samples: samples.iter().filter(|s| s.abs() >= CLIP_LEVEL).count(),
    }
}

/// Pearson correlation of the two channels, 0 when either is silent.
pub(crate) fn correlation(left: &[f32], right: &[f32]) -> f64 {
    let ((ml, vl), (mr, vr)) = (tone::stats(left), tone::stats(right));
    let covariance = left
        .iter()
        .zip(right)
        .map(|(&l, &r)| (f64::from(l) - ml) * (f64::from(r) - mr))
        .sum::<f64>()
        / left.len().max(1) as f64;
    let scale = (vl * vr).sqrt();
    if scale > 0.0 {
        covariance / scale
    } else {
        0.0
    }
}

/// Mean square after a fourth-order low-pass (two cascaded Butterworth biquads).
fn low_power(samples: &[f32], sample_rate: f64) -> f64 {
    let mut stages = [Biquad::low_pass(sample_rate), Biquad::low_pass(sample_rate)];
    let settle = ((SETTLE_SECONDS * sample_rate) as usize).min(samples.len() / 4);
    let mut sum = 0.0;
    for (n, &s) in samples.iter().enumerate() {
        let out = stages.iter_mut().fold(f64::from(s), |x, f| f.run(x));
        if n >= settle {
            sum += out * out;
        }
    }
    sum / (samples.len() - settle).max(1) as f64
}

struct Biquad {
    b: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
}

impl Biquad {
    fn low_pass(sample_rate: f64) -> Self {
        let k = (PI * LOW_CUTOFF_HZ / sample_rate).tan();
        let norm = 1.0 / (1.0 + SQRT_2 * k + k * k);
        Self {
            b: k * k * norm,
            a1: 2.0 * (k * k - 1.0) * norm,
            a2: (1.0 - SQRT_2 * k + k * k) * norm,
            z1: 0.0,
            z2: 0.0,
        }
    }

    fn run(&mut self, x: f64) -> f64 {
        let y = self.b * x + self.z1;
        self.z1 = 2.0 * self.b * x - self.a1 * y + self.z2;
        self.z2 = self.b * x - self.a2 * y;
        y
    }
}
