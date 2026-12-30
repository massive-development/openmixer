//! Windowed single-tone estimator shared by the decoder and the calibration analyser.
//!
//! A coarse frequency from hysteresis zero crossings is refined by the phase advance between two
//! overlapping Hann windows, then the tone is fitted and subtracted to measure what is left over.

use std::f64::consts::{PI, TAU};

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Complex {
    pub re: f64,
    pub im: f64,
}

impl Complex {
    /// `e^(i·angle)`.
    fn unit(angle: f64) -> Self {
        let (im, re) = angle.sin_cos();
        Self { re, im }
    }

    fn mul(self, o: Self) -> Self {
        Self {
            re: self.re * o.re - self.im * o.im,
            im: self.re * o.im + self.im * o.re,
        }
    }

    pub fn conj(self) -> Self {
        Self {
            re: self.re,
            im: -self.im,
        }
    }

    pub fn norm_sqr(self) -> f64 {
        self.re * self.re + self.im * self.im
    }
}

/// Precomputed Hann weights for one analysis length.
#[derive(Debug, Clone)]
pub(crate) struct Window {
    full: Vec<f64>,
    wide: Overlap,
    narrow: Overlap,
}

/// Two equal sub-windows, `hop` samples apart.
#[derive(Debug, Clone)]
struct Overlap {
    weights: Vec<f64>,
    hop: usize,
}

impl Overlap {
    fn new(len: usize, hop: usize) -> Self {
        Self {
            weights: hann(len - hop),
            hop,
        }
    }
}

impl Window {
    pub fn new(len: usize) -> Self {
        Self {
            full: hann(len),
            // A short hop tolerates a rough start; a long one then resists noise.
            wide: Overlap::new(len, len / 4),
            narrow: Overlap::new(len, len / 2),
        }
    }

    pub fn len(&self) -> usize {
        self.full.len()
    }
}

fn hann(len: usize) -> Vec<f64> {
    (0..len)
        .map(|n| 0.5 - 0.5 * (TAU * (n as f64 + 0.5) / len as f64).cos())
        .collect()
}

/// A fitted tone: `x[n] ≈ mean + Re(amp·e^(i·omega·n))`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Tone {
    /// Radians per sample.
    pub omega: f64,
    pub amp: Complex,
    pub variance: f64,
    /// Share of the variance the tone explains, 0..=1.
    pub purity: f64,
}

impl Tone {
    pub fn residual(&self) -> f64 {
        self.variance * (1.0 - self.purity)
    }
}

/// Mean and variance of the samples.
pub(crate) fn stats(x: &[f32]) -> (f64, f64) {
    let n = x.len().max(1) as f64;
    let mean = x.iter().map(|&s| f64::from(s)).sum::<f64>() / n;
    let var = x
        .iter()
        .map(|&s| (f64::from(s) - mean).powi(2))
        .sum::<f64>()
        / n;
    (mean, var)
}

/// Rough frequency (radians per sample) from rising crossings; `None` below two cycles.
pub(crate) fn coarse(x: &[f32]) -> Option<f64> {
    let (mean, var) = stats(x);
    if let Some(omega) = near_nyquist(x, mean) {
        return Some(omega);
    }
    // Above the direction marker's swing, so it cannot add crossings to the position tone.
    let threshold = 0.7 * var.sqrt();
    let (mut armed, mut count, mut first, mut last) = (false, 0_u32, 0.0, 0.0);
    let mut previous = 0.0;
    for (n, &s) in x.iter().enumerate() {
        let value = f64::from(s) - mean;
        if value < -threshold {
            armed = true;
        } else if armed && value > threshold {
            armed = false;
            last = n as f64 - (value - threshold) / (value - previous);
            first = if count == 0 { last } else { first };
            count += 1;
        }
        previous = value;
    }
    (count >= 2 && last > first).then(|| TAU * f64::from(count - 1) / (last - first))
}

/// Below this cosine (under 3.5 samples a cycle) crossings are too coarse to count.
const HIGH_COSINE: f64 = -0.25;

/// The frequency of a tone too high for crossing counting (a record thrown fast), from the least
/// squares fit of `x[n] + x[n-2] = 2 cos(w) x[n-1]`, exact for one tone up to Nyquist.
fn near_nyquist(x: &[f32], mean: f64) -> Option<f64> {
    let (mut cross, mut power) = (0.0, 0.0);
    for w in x.windows(3) {
        let [a, b, c] = [0, 1, 2].map(|i| f64::from(w[i]) - mean);
        cross += (a + c) * b;
        power += b * b;
    }
    let cosine = cross / (2.0 * power);
    (power > 0.0 && cosine < HIGH_COSINE).then(|| cosine.max(-1.0).acos())
}

/// Complex amplitude at `omega`, with `start` keeping phases on the caller's time base.
fn demodulate(x: &[f32], weights: &[f64], omega: f64, start: usize) -> Complex {
    let total: f64 = weights.iter().sum();
    let mean = x
        .iter()
        .zip(weights)
        .map(|(&s, w)| f64::from(s) * w)
        .sum::<f64>()
        / total;
    let step = Complex::unit(-omega);
    let mut rotor = Complex::unit(-omega * start as f64);
    let mut sum = Complex::default();
    for (&s, &w) in x.iter().zip(weights) {
        let value = (f64::from(s) - mean) * w;
        sum.re += rotor.re * value;
        sum.im += rotor.im * value;
        rotor = rotor.mul(step);
    }
    Complex {
        re: sum.re * 2.0 / total,
        im: sum.im * 2.0 / total,
    }
}

/// Amplitude of a known frequency over the whole window.
pub(crate) fn project(x: &[f32], window: &Window, omega: f64) -> Complex {
    demodulate(x, &window.full, omega, 0)
}

/// Writes `x` minus the tone into `out`.
pub(crate) fn subtract(x: &[f32], omega: f64, amp: Complex, out: &mut [f32]) {
    let step = Complex::unit(omega);
    let mut rotor = amp;
    for (o, &s) in out.iter_mut().zip(x) {
        *o = s - rotor.re as f32;
        rotor = rotor.mul(step);
    }
}

fn refine(x: &[f32], overlap: &Overlap, omega: f64) -> f64 {
    let (weights, hop) = (&overlap.weights, overlap.hop);
    let early = demodulate(&x[..weights.len()], weights, omega, 0);
    let late = demodulate(&x[hop..], weights, omega, hop);
    let turn = late.mul(early.conj());
    (omega + turn.im.atan2(turn.re) / hop as f64).clamp(0.0, PI)
}

fn residual_power(x: &[f32], mean: f64, omega: f64, amp: Complex) -> f64 {
    let step = Complex::unit(omega);
    let mut rotor = amp;
    let mut sum = 0.0;
    for &s in x {
        sum += (f64::from(s) - mean - rotor.re).powi(2);
        rotor = rotor.mul(step);
    }
    sum / x.len().max(1) as f64
}

/// Fits the dominant tone near `start`; `x.len()` must equal the window length.
pub(crate) fn fit(x: &[f32], window: &Window, start: f64) -> Tone {
    let (mean, variance) = stats(x);
    let omega = refine(x, &window.narrow, refine(x, &window.wide, start));
    let amp = project(x, window, omega);
    let purity = if variance > 0.0 {
        (1.0 - residual_power(x, mean, omega, amp) / variance).clamp(0.0, 1.0)
    } else {
        0.0
    };
    Tone {
        omega,
        amp,
        variance,
        purity,
    }
}
