//! Streaming conversion of interleaved stereo to 48 kHz. Worker thread only.

use crate::BroadcastError;
use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{Fft, FixedSync, Resampler, WindowFunction};

pub(crate) const OUTPUT_RATE: u32 = 48_000;
const BLOCK_FRAMES: usize = 1024;

pub(crate) struct Converter {
    inner: Fft<f32>,
    rate_in: u32,
    pending: Vec<f32>,
    block: Vec<f32>,
    /// Leading output frames that are only the filter's delay.
    skip: usize,
    fed: u64,
    produced: u64,
}

fn failed(e: impl std::fmt::Display) -> BroadcastError {
    BroadcastError::Encode(format!("resampler: {e}"))
}

impl Converter {
    pub fn new(rate_in: u32) -> Result<Self, BroadcastError> {
        let inner = Fft::<f32>::new_custom(
            rate_in as usize,
            OUTPUT_RATE as usize,
            BLOCK_FRAMES,
            1,
            2,
            WindowFunction::BlackmanHarris2,
            FixedSync::Input,
        )
        .map_err(failed)?;
        Ok(Self {
            block: vec![0.0; inner.output_frames_max() * 2],
            skip: inner.output_delay(),
            pending: Vec::new(),
            inner,
            rate_in,
            fed: 0,
            produced: 0,
        })
    }

    /// Appends whatever is ready to `out`.
    pub fn convert(&mut self, input: &[f32], out: &mut Vec<f32>) -> Result<(), BroadcastError> {
        self.fed += (input.len() / 2) as u64;
        self.pending.extend_from_slice(input);
        while self.pending.len() >= self.inner.input_frames_next() * 2 {
            self.run_block(out)?;
        }
        Ok(())
    }

    /// Pushes silence through until every input frame has come out.
    pub fn flush(&mut self, out: &mut Vec<f32>) -> Result<(), BroadcastError> {
        let target = (self.fed * u64::from(OUTPUT_RATE) + u64::from(self.rate_in) / 2)
            / u64::from(self.rate_in);
        while self.produced < target {
            self.pending.resize(self.inner.input_frames_next() * 2, 0.0);
            self.run_block(out)?;
        }
        let excess = (self.produced - target) as usize;
        out.truncate(out.len().saturating_sub(excess * 2));
        self.produced = target;
        Ok(())
    }

    fn run_block(&mut self, out: &mut Vec<f32>) -> Result<(), BroadcastError> {
        let frames = self.inner.input_frames_next();
        let capacity = self.block.len() / 2;
        let source =
            InterleavedSlice::new(&self.pending[..frames * 2], 2, frames).map_err(failed)?;
        let mut sink = InterleavedSlice::new_mut(&mut self.block, 2, capacity).map_err(failed)?;
        let (used, made) = self
            .inner
            .process_into_buffer(&source, &mut sink, None)
            .map_err(failed)?;
        self.pending.drain(..used * 2);
        let skipped = self.skip.min(made);
        self.skip -= skipped;
        out.extend_from_slice(&self.block[skipped * 2..made * 2]);
        self.produced += (made - skipped) as u64;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_length_follows_the_rate_ratio() {
        for rate in [22_050u32, 32_000, 44_100, 88_200, 96_000, 192_000] {
            let mut converter = Converter::new(rate).unwrap();
            let mut out = Vec::new();
            let block = vec![0.25f32; 333 * 2];
            for _ in 0..100 {
                converter.convert(&block, &mut out).unwrap();
            }
            converter.flush(&mut out).unwrap();
            let expected = (33_300.0 * 48_000.0 / f64::from(rate)).round() as usize;
            assert_eq!(out.len() / 2, expected, "{rate}");
            assert!((out[out.len() / 2] - 0.25).abs() < 0.01, "{rate}");
        }
    }
}
