//! STFT and inverse STFT in the layout of Demucs' hybrid models ("complex as channels").
//!
//! Conventions, taken from the Demucs `HTDemucs._spec` / `_ispec` source as remembered offline and
//! NOT yet checked against an exported model (see [`crate::ModelContract`]):
//! periodic Hann window, `n_fft` 4096, hop 1024, `normalized=True` (forward scaled by
//! `1/sqrt(n_fft)`), `center=True` with reflect padding, applied after a first reflect pad of
//! `hop/2*3` samples (plus the tail needed to reach `ceil(len/hop)*hop`); the Nyquist bin is
//! dropped and the first two and last frames are cut, leaving `n_fft/2` bins and `ceil(len/hop)`
//! frames. The inverse re-adds a zero Nyquist bin and two zero frames per side, runs a normalised
//! overlap-add inverse, and crops `hop/2*3` from the start.
//!
//! Layout of a spectrum buffer: `[4][bins][frames]` flattened, channel order
//! `left.re, left.im, right.re, right.im`.

use realfft::num_complex::Complex;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};
use std::f32::consts::PI;
use std::sync::Arc;

pub struct Spectral {
    n_fft: usize,
    hop: usize,
    window: Vec<f32>,
    fwd: Arc<dyn RealToComplex<f32>>,
    inv: Arc<dyn ComplexToReal<f32>>,
}

/// Buffers a [`Spectral`] transform reuses across calls ([`Spectral::forward_into`],
/// [`Spectral::inverse_into`]), so a segment loop does not allocate per call. Results do not
/// depend on what the buffers held before.
#[derive(Default)]
pub struct SpectralScratch {
    padded: Vec<f32>,
    framed: Vec<f32>,
    frame: Vec<f32>,
    spectrum: Vec<Complex<f32>>,
    fft: Vec<Complex<f32>>,
    acc: Vec<f32>,
    env: Vec<f32>,
}

/// `numpy`/`torch` "reflect" index (edge sample not repeated), valid for any offset.
fn reflect_index(i: i64, len: usize) -> usize {
    if len <= 1 {
        return 0;
    }
    let period = 2 * (len as i64 - 1);
    let m = i.rem_euclid(period);
    (if m < len as i64 { m } else { period - m }) as usize
}

fn reflect_pad(x: &[f32], before: usize, after: usize, out: &mut Vec<f32>) {
    out.clear();
    for i in 0..(x.len() + before + after) {
        out.push(x[reflect_index(i as i64 - before as i64, x.len())]);
    }
}

impl Spectral {
    pub fn new(n_fft: usize, hop: usize) -> Self {
        assert!(
            n_fft.is_power_of_two()
                && hop > 0
                && n_fft.is_multiple_of(hop)
                && hop.is_multiple_of(2)
        );
        let window = (0..n_fft)
            .map(|n| 0.5 - 0.5 * (2.0 * PI * n as f32 / n_fft as f32).cos())
            .collect();
        let mut planner = RealFftPlanner::<f32>::new();
        Self {
            n_fft,
            hop,
            window,
            fwd: planner.plan_fft_forward(n_fft),
            inv: planner.plan_fft_inverse(n_fft),
        }
    }

    pub fn bins(&self) -> usize {
        self.n_fft / 2
    }

    pub fn frames(&self, len: usize) -> usize {
        len.div_ceil(self.hop)
    }

    /// Elements of a spectrum buffer for `len` samples.
    pub fn spec_len(&self, len: usize) -> usize {
        4 * self.bins() * self.frames(len)
    }

    /// Sizes the frame, spectrum and FFT work buffers for this transform.
    fn size_fft_buffers(&self, scratch: &mut SpectralScratch) {
        let fft_len = self.fwd.get_scratch_len().max(self.inv.get_scratch_len());
        scratch.frame.resize(self.n_fft, 0.0);
        scratch
            .spectrum
            .resize(self.fwd.complex_len(), Complex::new(0.0, 0.0));
        scratch.fft.resize(fft_len, Complex::new(0.0, 0.0));
    }

    fn forward_channel(&self, x: &[f32], out: &mut [f32], channel: usize, s: &mut SpectralScratch) {
        let len = x.len();
        let frames = self.frames(len);
        let bins = self.bins();
        let pad = self.hop / 2 * 3;
        reflect_pad(x, pad, pad + frames * self.hop - len, &mut s.padded);
        reflect_pad(&s.padded, self.n_fft / 2, self.n_fft / 2, &mut s.framed);
        let scale = 1.0 / (self.n_fft as f32).sqrt();
        self.size_fft_buffers(s);
        let fft_len = self.fwd.get_scratch_len();
        let (re_base, im_base) = (
            2 * channel * bins * frames,
            (2 * channel + 1) * bins * frames,
        );
        for t in 0..frames {
            // Frame index 2 + t of the full STFT.
            let start = (t + 2) * self.hop;
            for (i, v) in s.frame.iter_mut().enumerate() {
                *v = s.framed[start + i] * self.window[i];
            }
            self.fwd
                .process_with_scratch(&mut s.frame, &mut s.spectrum, &mut s.fft[..fft_len])
                .expect("buffer sizes are fixed by the plan");
            for b in 0..bins {
                out[re_base + b * frames + t] = s.spectrum[b].re * scale;
                out[im_base + b * frames + t] = s.spectrum[b].im * scale;
            }
        }
    }

    /// Spectrum of a stereo signal (`left.len() == right.len()`).
    pub fn forward(&self, left: &[f32], right: &[f32]) -> Vec<f32> {
        let mut out = Vec::new();
        self.forward_into(left, right, &mut out, &mut SpectralScratch::default());
        out
    }

    /// [`Self::forward`] into `out` (resized to [`Self::spec_len`]), reusing `scratch`.
    pub fn forward_into(
        &self,
        left: &[f32],
        right: &[f32],
        out: &mut Vec<f32>,
        scratch: &mut SpectralScratch,
    ) {
        // Every element is written below, so stale values need no clearing.
        out.resize(self.spec_len(left.len()), 0.0);
        self.forward_channel(left, out, 0, scratch);
        self.forward_channel(right, out, 1, scratch);
    }

    fn inverse_channel(&self, z: &[f32], channel: usize, out: &mut [f32], s: &mut SpectralScratch) {
        let len = out.len();
        let frames = self.frames(len);
        let bins = self.bins();
        let pad = self.hop / 2 * 3;
        let total_frames = frames + 4;
        let full_len = self.n_fft + self.hop * (total_frames - 1);
        for buf in [&mut s.acc, &mut s.env] {
            buf.clear();
            buf.resize(full_len, 0.0);
        }
        let (re_base, im_base) = (
            2 * channel * bins * frames,
            (2 * channel + 1) * bins * frames,
        );
        self.size_fft_buffers(s);
        let fft_len = self.inv.get_scratch_len();
        let scale = 1.0 / (self.n_fft as f32).sqrt();
        for t in 0..total_frames {
            s.spectrum
                .iter_mut()
                .for_each(|c| *c = Complex::new(0.0, 0.0));
            if (2..2 + frames).contains(&t) {
                let k = t - 2;
                for b in 0..bins {
                    s.spectrum[b] =
                        Complex::new(z[re_base + b * frames + k], z[im_base + b * frames + k]);
                }
            }
            s.spectrum[0].im = 0.0;
            // The Nyquist bin (index bins) stays zero, as in Demucs.
            self.inv
                .process_with_scratch(&mut s.spectrum, &mut s.frame, &mut s.fft[..fft_len])
                .expect("buffer sizes are fixed by the plan");
            let start = t * self.hop;
            for i in 0..self.n_fft {
                s.acc[start + i] += s.frame[i] * scale * self.window[i];
                s.env[start + i] += self.window[i] * self.window[i];
            }
        }
        let offset = self.n_fft / 2 + pad;
        for (i, o) in out.iter_mut().enumerate() {
            let e = s.env[offset + i];
            *o = if e > 1e-11 {
                s.acc[offset + i] / e
            } else {
                0.0
            };
        }
    }

    /// Inverse of [`Self::forward`] for `len` samples per channel.
    pub fn inverse(&self, z: &[f32], len: usize) -> (Vec<f32>, Vec<f32>) {
        let (mut left, mut right) = (Vec::new(), Vec::new());
        self.inverse_into(
            z,
            len,
            (&mut left, &mut right),
            &mut SpectralScratch::default(),
        );
        (left, right)
    }

    /// [`Self::inverse`] into `left` and `right` (resized to `len`), reusing `scratch`.
    pub fn inverse_into(
        &self,
        z: &[f32],
        len: usize,
        (left, right): (&mut Vec<f32>, &mut Vec<f32>),
        scratch: &mut SpectralScratch,
    ) {
        assert_eq!(z.len(), self.spec_len(len), "spectrum size");
        left.resize(len, 0.0);
        right.resize(len, 0.0);
        self.inverse_channel(z, 0, left, scratch);
        self.inverse_channel(z, 1, right, scratch);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(n: usize, f: f32) -> Vec<f32> {
        (0..n)
            .map(|i| (2.0 * PI * f * i as f32 / 44100.0).sin() * 0.5)
            .collect()
    }

    #[test]
    fn shapes_match_htdemucs() {
        let s = Spectral::new(4096, 1024);
        assert_eq!(s.frames(343_980), 336);
        assert_eq!(s.bins(), 2048);
    }

    #[test]
    fn round_trip_recovers_the_signal() {
        let s = Spectral::new(512, 128);
        for n in [3000usize, 5000] {
            let l = tone(n, 440.0);
            let r = tone(n, 1234.0);
            let z = s.forward(&l, &r);
            let (l2, r2) = s.inverse(&z, n);
            // As in Demucs, the first two and last frames are cut, so the edges (about 1.5
            // windows) are attenuated rather than exact; the interior must be.
            let m = 800;
            let err = l[m..n - m]
                .iter()
                .zip(&l2[m..n - m])
                .chain(r[m..n - m].iter().zip(&r2[m..n - m]))
                .map(|(a, b)| (a - b).abs())
                .fold(0.0, f32::max);
            assert!(err < 1e-3, "n={n} err={err}");
        }
    }

    #[test]
    fn reused_buffers_give_the_same_bits_as_fresh_ones() {
        let s = Spectral::new(512, 128);
        let mut scratch = SpectralScratch::default();
        let (mut z, mut l2, mut r2) = (vec![7.0; 3], vec![7.0; 9], Vec::new());
        // A longer call first leaves stale values in every buffer.
        for n in [5000usize, 3000, 3001] {
            let (l, r) = (tone(n, 440.0 + n as f32), tone(n, 1234.0));
            s.forward_into(&l, &r, &mut z, &mut scratch);
            assert!(z == s.forward(&l, &r), "forward, n={n}");
            s.inverse_into(&z, n, (&mut l2, &mut r2), &mut scratch);
            assert!(
                (l2.clone(), r2.clone()) == s.inverse(&z, n),
                "inverse, n={n}"
            );
        }
    }

    #[test]
    fn spectrum_is_linear_and_peaks_at_the_tone() {
        let s = Spectral::new(512, 128);
        let l = tone(2048, 861.328_1); // bin 10 of a 512 FFT at 44.1 kHz
        let z = s.forward(&l, &vec![0.0; 2048]);
        let frames = s.frames(2048);
        let mag = |b: usize| {
            let t = frames / 2;
            let re = z[b * frames + t];
            let im = z[(s.bins() * frames) + b * frames + t];
            re.hypot(im)
        };
        assert!(mag(10) > 5.0 * mag(40));
    }
}
