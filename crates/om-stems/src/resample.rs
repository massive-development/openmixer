//! Streaming resampler for one channel, on rubato's synchronous FFT resampler (a fixed ratio is
//! what it is for; its delay is a whole number of frames, so trimming it is exact). The start-up
//! delay is dropped and the tail flushed with zeros, so a whole track passes through in arbitrary
//! chunks and comes out exactly [`StreamResampler::output_len`] frames long. Not real-time: `push`
//! and `finish` grow the caller's `Vec`. After construction the resampling itself allocates
//! nothing. Used to bring any input to the model's rate and the stems back to the input's rate.
//!
//! A run can also restart mid-signal ([`StreamResampler::span`], [`StreamResampler::resample_span`]):
//! rubato's FFT resampler works in fixed input blocks, and each output block depends only on its
//! own input block and the one before. A restart on a block boundary of the whole run, one block
//! early plus a spare, therefore reproduces the whole run's output bit for bit.

use audioadapter_buffers::direct::InterleavedSlice;
use om_engine::resample::fft_resampler;
use rubato::{Fft, Resampler};

use crate::separator::StemError;

/// Highest rate accepted, in Hz (the FFT size grows with the reduced rate fraction).
const MAX_RATE_HZ: f64 = 768_000.0;
/// Largest conversion ratio accepted, either way.
const MAX_RATIO: f64 = 64.0;
/// Extra blocks a restarted run reads on each side, beyond the one the overlap needs.
const SPARE_BLOCKS: u64 = 1;

/// Input a restarted run needs to reproduce output frames `[out_from, out_to)` of one run over the
/// whole signal (see [`StreamResampler::span`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResampleSpan {
    /// First input frame to push (a block boundary of the whole run).
    pub in_from: u64,
    /// End of the input to push (exclusive), clipped to the signal's length.
    pub in_to: u64,
    /// Output frames the restarted run produces before `out_from`.
    pub skip: usize,
    /// `out_to - out_from`.
    pub len: usize,
}
#[derive(Debug)]
pub struct StreamResampler {
    inner: Fft<f32>,
    /// Input samples per output sample.
    step: f64,
    /// Input frames per rubato call (fixed for `FixedSync::Input`).
    chunk: usize,
    /// The input chunk being filled; the first `filled` frames are valid.
    chunk_in: Vec<f32>,
    filled: usize,
    chunk_out: Vec<f32>,
    /// Leading output frames still to drop (the filter delay).
    delay_left: usize,
    pushed: u64,
    emitted: u64,
}

impl StreamResampler {
    /// Rates are whole Hz (container and model rates are); a fractional rate is rounded.
    ///
    /// # Errors
    /// [`StemError::Invalid`] if a rate is not finite, below 1 Hz or above 768 kHz, if the ratio
    /// is beyond 64:1 either way, or if rubato refuses the pair.
    pub fn new(in_rate: f64, out_rate: f64) -> Result<Self, StemError> {
        let ok = |r: f64| r.is_finite() && (1.0..=MAX_RATE_HZ).contains(&r.round());
        if !(ok(in_rate) && ok(out_rate)) {
            return Err(StemError::Invalid(format!(
                "sample rates {in_rate} -> {out_rate} Hz (need whole rates from 1 Hz to {MAX_RATE_HZ} Hz)"
            )));
        }
        let (rate_in, rate_out) = (in_rate.round(), out_rate.round());
        let ratio = rate_out / rate_in;
        if !(1.0 / MAX_RATIO..=MAX_RATIO).contains(&ratio) {
            return Err(StemError::Invalid(format!(
                "resampling ratio {rate_in} -> {rate_out} Hz is beyond {MAX_RATIO}:1"
            )));
        }
        let inner = fft_resampler(rate_in as usize, rate_out as usize, 1).map_err(|e| {
            StemError::Invalid(format!("resampler {rate_in} -> {rate_out} Hz: {e}"))
        })?;
        let chunk = inner.input_frames_next();
        Ok(Self {
            step: rate_in / rate_out,
            chunk,
            chunk_in: vec![0.0; chunk],
            filled: 0,
            chunk_out: vec![0.0; inner.output_frames_max()],
            delay_left: inner.output_delay(),
            inner,
            pushed: 0,
            emitted: 0,
        })
    }

    /// Output frames for `n_in` input frames: `round(n_in / step)`.
    pub fn output_len(in_rate: f64, out_rate: f64, n_in: u64) -> u64 {
        (n_in as f64 * out_rate.round() / in_rate.round()).round() as u64
    }

    /// Resamples `chunk_in` (already zero-padded to a whole chunk) and appends at most `limit`
    /// frames to `out` in total, after dropping the filter delay.
    fn run_chunk(&mut self, out: &mut Vec<f32>, limit: u64) {
        let frames_out = self.inner.output_frames_next();
        let input = InterleavedSlice::new(&self.chunk_in[..], 1, self.chunk)
            .expect("one channel, one chunk");
        let mut output =
            InterleavedSlice::new_mut(&mut self.chunk_out[..frames_out], 1, frames_out)
                .expect("one channel, one chunk");
        let (_, written) = self
            .inner
            .process_into_buffer(&input, &mut output, None)
            .expect("buffers are sized from the resampler's own limits");
        let skip = self.delay_left.min(written);
        self.delay_left -= skip;
        let room = limit.saturating_sub(self.emitted) as usize;
        let take = (written - skip).min(room);
        out.extend_from_slice(&self.chunk_out[skip..skip + take]);
        self.emitted += take as u64;
    }

    /// Feeds input; appends every output frame that is now fully determined.
    pub fn push(&mut self, input: &[f32], out: &mut Vec<f32>) {
        self.pushed += input.len() as u64;
        let mut rest = input;
        while !rest.is_empty() {
            let take = rest.len().min(self.chunk - self.filled);
            self.chunk_in[self.filled..self.filled + take].copy_from_slice(&rest[..take]);
            self.filled += take;
            rest = &rest[take..];
            if self.filled == self.chunk {
                self.filled = 0;
                self.run_chunk(out, u64::MAX);
            }
        }
    }

    /// Ends the stream (zero-extended) and appends the remaining frames so the total is exactly
    /// [`Self::output_len`] of everything pushed.
    pub fn finish(&mut self, out: &mut Vec<f32>) {
        let total = self.stream_len(self.pushed);
        self.flush_to(out, total);
    }

    /// Output frames this stream produces in total for `n_in` input frames (what [`Self::finish`]
    /// stops at).
    pub fn stream_len(&self, n_in: u64) -> u64 {
        (n_in as f64 / self.step).round() as u64
    }

    /// Runs zero-extended chunks until `total` frames have been emitted.
    fn flush_to(&mut self, out: &mut Vec<f32>, total: u64) {
        while self.emitted < total {
            self.chunk_in[self.filled..].fill(0.0);
            self.filled = 0;
            self.run_chunk(out, total);
        }
    }

    /// Starts a new stream, as if just built (no allocation).
    pub fn reset(&mut self) {
        self.inner.reset();
        self.chunk_in.fill(0.0);
        self.filled = 0;
        self.delay_left = self.inner.output_delay();
        self.pushed = 0;
        self.emitted = 0;
    }

    /// Plans a restart that reproduces output frames `[out_from, out_to)` of one run over an
    /// `in_len`-frame signal. The first restarted block lacks its predecessor's overlap, so the run
    /// starts a block before the first one needed (plus a spare).
    pub fn span(&self, in_len: u64, out_from: u64, out_to: u64) -> ResampleSpan {
        let out_to = out_to.max(out_from);
        let (block_in, block_out) = (self.chunk as u64, self.inner.output_frames_next() as u64);
        let delay = self.inner.output_delay() as u64;
        let first = ((out_from + delay) / block_out).saturating_sub(1 + SPARE_BLOCKS);
        let last = (out_to + delay).saturating_sub(1) / block_out + SPARE_BLOCKS;
        ResampleSpan {
            in_from: (first * block_in).min(in_len),
            in_to: ((last + 1) * block_in).min(in_len),
            skip: (out_from - first * block_out) as usize,
            len: (out_to - out_from) as usize,
        }
    }

    /// Restarts the stream and appends output frames `[out_from, out_to)` of `span` to `out`.
    /// `input` holds input frames `[span.in_from, span.in_to)`.
    pub fn resample_span(&mut self, span: &ResampleSpan, input: &[f32], out: &mut Vec<f32>) {
        self.reset();
        let start = out.len();
        self.push(input, out);
        // Past the signal's end this zero-extends exactly as `finish` does in the whole run.
        self.flush_to(out, (span.skip + span.len) as u64);
        out.truncate(start + span.skip + span.len);
        out.drain(start..start + span.skip);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    fn sine(freq: f64, rate: f64, n: usize) -> Vec<f32> {
        (0..n)
            .map(|i| (2.0 * PI * freq * i as f64 / rate).sin() as f32 * 0.5)
            .collect()
    }

    fn run(rin: f64, rout: f64, x: &[f32], chunk: usize) -> Vec<f32> {
        let mut r = StreamResampler::new(rin, rout).expect("valid rates");
        let mut out = Vec::new();
        for c in x.chunks(chunk) {
            r.push(c, &mut out);
        }
        r.finish(&mut out);
        out
    }

    #[test]
    fn length_is_exact_and_chunking_does_not_matter() {
        let x = sine(1000.0, 48_000.0, 48_000);
        let a = run(48_000.0, 44_100.0, &x, 1000);
        let b = run(48_000.0, 44_100.0, &x, 7777);
        let mut r = StreamResampler::new(48_000.0, 44_100.0).expect("valid rates");
        assert_eq!(a.len() as u64, r.stream_len(48_000));
        // A reset stream runs exactly like a new one.
        let mut c = Vec::new();
        r.push(&x[..999], &mut c);
        r.reset();
        c.clear();
        r.push(&x, &mut c);
        r.finish(&mut c);
        assert_eq!(a, c);
        assert_eq!(
            a.len() as u64,
            StreamResampler::output_len(48_000.0, 44_100.0, 48_000)
        );
        assert_eq!(a, b);
    }

    #[test]
    fn sine_survives_down_and_up() {
        for (r1, r2) in [
            (48_000.0, 44_100.0),
            (96_000.0, 44_100.0),
            (22_050.0, 44_100.0),
        ] {
            let x = sine(1000.0, r1, (r1 as usize) / 2);
            let mid = run(r1, r2, &x, 4096);
            let back = run(r2, r1, &mid, 4096);
            assert_eq!(back.len(), x.len());
            let margin = 2000.min(x.len() / 4);
            let err = x[margin..x.len() - margin]
                .iter()
                .zip(&back[margin..])
                .map(|(a, b)| (a - b).abs())
                .fold(0.0f32, f32::max);
            assert!(err < 2e-3, "{r1}->{r2}: max error {err}");
        }
    }

    #[test]
    fn dc_is_preserved() {
        let x = vec![0.3f32; 5000];
        let y = run(44_100.0, 48_000.0, &x, 999);
        // The step at each end rings for a few hundred frames; the interior must be flat.
        assert!(y[600..y.len() - 600].iter().all(|v| (v - 0.3).abs() < 1e-4));
    }

    #[test]
    fn a_restarted_span_equals_the_whole_run_bit_for_bit() {
        for (rin, rout) in [
            (48_000.0, 44_100.0),
            (22_050.0, 44_100.0),
            (96_000.0, 44_100.0),
        ] {
            let n = rin as usize / 3 + 77;
            let x = sine(997.0, rin, n);
            let whole = run(rin, rout, &x, 5000);
            let total = whole.len() as u64;
            let mut r = StreamResampler::new(rin, rout).expect("valid rates");
            let mut out = vec![9.0f32; 3];
            for (from, to) in [
                (0, 1),
                (0, 4000),
                (1234, 9000),
                (5000, total),
                (total - 1, total),
            ] {
                let span = r.span(n as u64, from, to);
                out.truncate(3);
                r.resample_span(
                    &span,
                    &x[span.in_from as usize..span.in_to as usize],
                    &mut out,
                );
                assert_eq!(out[..3], [9.0; 3], "appends");
                assert!(
                    out[3..] == whole[from as usize..to as usize],
                    "{rin}->{rout}: [{from}, {to})"
                );
            }
        }
    }

    #[test]
    fn bad_rates_are_errors_not_panics() {
        for (a, b) in [
            (0.0, 44_100.0),
            (44_100.0, 0.0),
            (0.4, 44_100.0),
            (f64::NAN, 44_100.0),
            (44_100.0, f64::NAN),
            (f64::INFINITY, 44_100.0),
            (-48_000.0, 44_100.0),
            (1e12, 44_100.0),
            (1.0, 768_000.0),
            (768_000.0, 1.0),
            (8_000.0, 768_000.0),
        ] {
            assert!(
                matches!(StreamResampler::new(a, b), Err(StemError::Invalid(_))),
                "{a} -> {b} should be Invalid"
            );
        }
        assert!(StreamResampler::new(96_000.0, 44_100.0).is_ok());
        assert!(StreamResampler::new(768_000.0, 44_100.0).is_ok());
    }
}
