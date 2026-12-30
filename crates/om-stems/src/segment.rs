//! One htdemucs segment on its own, shared by the offline [`crate::HtDemucsPipeline`] and a live
//! worker: the segment grid, random-access input for segment `c` ([`SegmentInputReader`]) and
//! [`SegmentCore`] (normalise, spectrum, network, finite check, denormalise). Overlap-add and
//! resampling the stems back stay with the caller.
//!
//! The grid is anchored at model frame 0: segment `c` covers `[c * hop, c * hop + len)`, the
//! windows the sequential pipeline runs, so a segment read at random equals the sequential one.

use crate::contract::ModelContract;
use crate::pipeline::{SegmentInput, SegmentOutput, StemInference, MIN_STD};
use crate::resample::StreamResampler;
use crate::separator::{StemError, StemKind};
use crate::spectral::{Spectral, SpectralScratch};
use om_analysis::AnalysisContext;
use om_engine::deck::SourceReader;

/// Frames read from a [`RandomAccessSource`] per call.
const READ_CHUNK: usize = 16_384;

/// A stereo waveform as `(left, right)`.
type StereoWave = (Vec<f32>, Vec<f32>);

/// Fixed-length segments with overlap, anchored at model frame 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SegmentGrid {
    /// Segment length in model frames (`contract.segment_samples`).
    pub len: usize,
    /// Distance between segment starts: `len` minus the overlap.
    pub hop: usize,
}

impl SegmentGrid {
    pub fn new(contract: &ModelContract) -> Self {
        let len = contract.segment_samples;
        let overlap = ((len as f32 * contract.overlap).round() as usize).min(len.saturating_sub(1));
        Self {
            len,
            hop: (len - overlap).max(1),
        }
    }

    /// First model frame of segment `c`.
    pub fn start(&self, c: u64) -> u64 {
        c * self.hop as u64
    }

    /// Segments the sequential pipeline runs over `total` model frames (the last one is the first
    /// that reaches the end).
    pub fn count(&self, total: u64) -> u64 {
        if total == 0 {
            return 0;
        }
        1 + total
            .saturating_sub(self.len as u64)
            .div_ceil(self.hop as u64)
    }

    /// Frames of segment `c` that hold input (the rest is zero padding); 0 past the end.
    pub fn valid(&self, c: u64, total: u64) -> usize {
        total.saturating_sub(self.start(c)).min(self.len as u64) as usize
    }
}

/// The network around one segment. Owns the network; the buffers live in a [`SegmentScratch`].
pub struct SegmentCore<I: StemInference> {
    inference: I,
    contract: ModelContract,
    spectral: Option<Spectral>,
}

/// Buffers one segment reuses: the normalised network input, its spectrum, the network's output
/// (which [`SegmentCore::run`] denormalises in place) and the inverted frequency branch.
#[derive(Default)]
pub struct SegmentScratch {
    mix: Vec<f32>,
    spec: Vec<f32>,
    out: SegmentOutput,
    /// The frequency branch per model stem, as waveforms.
    branch: Vec<StereoWave>,
    spectral: SpectralScratch,
}

/// One separated segment: the network's stems, denormalised, for the frames that held input.
pub struct SegmentStems<'a> {
    stems: &'a [f32],
    len: usize,
    valid: usize,
    order: [StemKind; 4],
}

impl SegmentStems<'_> {
    /// Frames per channel: the input's length.
    pub fn valid(&self) -> usize {
        self.valid
    }

    /// One channel (0 left, 1 right) of `kind`.
    pub fn channel(&self, kind: StemKind, channel: usize) -> &[f32] {
        debug_assert!(channel < 2);
        // A validated contract lists every kind once.
        let model_idx = self.order.iter().position(|&k| k == kind).unwrap_or(0);
        let start = (model_idx * 2 + channel) * self.len;
        &self.stems[start..start + self.valid]
    }
}

impl<I: StemInference> SegmentCore<I> {
    pub fn new(inference: I, contract: ModelContract) -> Result<Self, StemError> {
        contract.validate().map_err(StemError::Invalid)?;
        let spectral = contract
            .spec_input
            .is_some()
            .then(|| Spectral::new(contract.n_fft, contract.hop));
        Ok(Self {
            inference,
            contract,
            spectral,
        })
    }

    pub fn contract(&self) -> &ModelContract {
        &self.contract
    }

    /// See [`StemInference::rest`].
    pub(crate) fn rest(&mut self) {
        self.inference.rest();
    }

    pub fn grid(&self) -> SegmentGrid {
        SegmentGrid::new(&self.contract)
    }

    /// Separates one segment. `left` and `right` are its model-rate frames, at most
    /// `segment_samples` (fewer for a clip's last segment, padded with zeros for the network).
    /// `ctx` is only asked whether to stop once the network returns.
    ///
    /// # Errors
    /// [`StemError::Invalid`] for an empty or too long input or a non-finite model output,
    /// [`StemError::Inference`] for a wrongly sized one, [`StemError::Cancelled`] when `ctx` says so.
    pub fn run<'s>(
        &mut self,
        left: &[f32],
        right: &[f32],
        scratch: &'s mut SegmentScratch,
        ctx: &dyn AnalysisContext,
    ) -> Result<SegmentStems<'s>, StemError> {
        let n = self.contract.segment_samples;
        let valid = left.len();
        if valid == 0 || valid > n || right.len() != valid {
            return Err(StemError::Invalid(format!(
                "segment of {valid} frames for a {n}-frame model"
            )));
        }
        let (mean, std) = normalise(left, right, n, &mut scratch.mix);
        self.infer(scratch, ctx)?;
        self.denormalise(scratch, valid, mean, std)?;
        Ok(SegmentStems {
            stems: &scratch.out.stems,
            len: n,
            valid,
            order: self.contract.stem_order,
        })
    }

    /// Runs the network on `scratch.mix` and checks its output.
    fn infer(
        &mut self,
        scratch: &mut SegmentScratch,
        ctx: &dyn AnalysisContext,
    ) -> Result<(), StemError> {
        let n = self.contract.segment_samples;
        if let Some(s) = &self.spectral {
            let mix = &scratch.mix;
            s.forward_into(
                &mix[..n],
                &mix[n..],
                &mut scratch.spec,
                &mut scratch.spectral,
            );
        }
        let out = &mut scratch.out;
        self.inference.run(
            &SegmentInput {
                frames: n,
                mix: &scratch.mix,
                spec: self.spectral.is_some().then_some(scratch.spec.as_slice()),
            },
            out,
        )?;
        if out.stems.len() != 8 * n {
            return Err(StemError::Inference(format!(
                "model returned {} samples, expected {}",
                out.stems.len(),
                8 * n
            )));
        }
        if ctx.is_cancelled() {
            return Err(StemError::Cancelled);
        }
        // A NaN or infinite value would quantise to silence or a full-scale click; refuse the
        // whole job instead.
        let finite = |v: &[f32]| v.iter().all(|x| x.is_finite());
        if !finite(&out.stems) || out.spec.as_deref().is_some_and(|z| !finite(z)) {
            return Err(StemError::Invalid("non-finite model output".into()));
        }
        Ok(())
    }

    /// Adds the inverted frequency branch, then undoes the normalisation (each stem gets a quarter
    /// of the mean back), in place over the first `valid` frames.
    fn denormalise(
        &self,
        scratch: &mut SegmentScratch,
        valid: usize,
        mean: f32,
        std: f32,
    ) -> Result<(), StemError> {
        let n = self.contract.segment_samples;
        let has_branch = self.inverse_spectrum(scratch)?;
        let branches = &scratch.branch;
        for (model_idx, stem) in scratch.out.stems.chunks_exact_mut(2 * n).enumerate() {
            for (c, plane) in stem.chunks_exact_mut(n).enumerate() {
                let branch = branches
                    .get(model_idx)
                    .filter(|_| has_branch)
                    .map(|(l, r)| if c == 0 { l } else { r });
                for (i, v) in plane[..valid].iter_mut().enumerate() {
                    let mut x = *v;
                    if let Some(b) = branch {
                        x += b[i];
                    }
                    *v = x * std + mean * 0.25;
                }
            }
        }
        Ok(())
    }

    /// Inverts the frequency branch per model stem into `scratch.branch`; false when the model
    /// has none.
    fn inverse_spectrum(&self, scratch: &mut SegmentScratch) -> Result<bool, StemError> {
        let (Some(s), Some(z)) = (&self.spectral, &scratch.out.spec) else {
            return Ok(false);
        };
        let n = self.contract.segment_samples;
        let stem_len = s.spec_len(n);
        if z.len() != 4 * stem_len {
            return Err(StemError::Inference(
                "spectrum output has the wrong size".into(),
            ));
        }
        scratch.branch.resize_with(4, StereoWave::default);
        for (zs, (l, r)) in z.chunks_exact(stem_len).zip(&mut scratch.branch) {
            s.inverse_into(zs, n, (l, r), &mut scratch.spectral);
        }
        Ok(true)
    }
}

/// Fills `mix` (planar, `2 * n`) with the input normalised by its mono mix's mean and standard
/// deviation, zero-padded past the input; returns `(mean, std)`.
fn normalise(left: &[f32], right: &[f32], n: usize, mix: &mut Vec<f32>) -> (f32, f32) {
    let valid = left.len();
    let mono = |i: usize| f64::from(left[i] + right[i]) * 0.5;
    let mean = (0..valid).map(mono).sum::<f64>() / valid as f64;
    let var = (0..valid)
        .map(|i| {
            let d = mono(i) - mean;
            d * d
        })
        .sum::<f64>()
        / valid as f64;
    let (mean, std) = (mean as f32, (var.sqrt() as f32).max(MIN_STD));
    mix.resize(2 * n, 0.0);
    for (plane, src) in mix.chunks_exact_mut(n).zip([left, right]) {
        for (d, s) in plane.iter_mut().zip(src) {
            *d = (s - mean) / std;
        }
        plane[valid..].fill(0.0);
    }
    (mean, std)
}

/// Stereo audio readable from any frame: the live worker's own decoder, or a slice in tests.
pub trait RandomAccessSource {
    fn sample_rate(&self) -> f64;
    fn total_frames(&self) -> u64;
    /// Fills `dst` from frame `from`; returns the frames written (fewer only at the end).
    fn read_at(&mut self, from: u64, dst: &mut [[f32; 2]]) -> Result<usize, StemError>;
}

impl RandomAccessSource for SourceReader {
    fn sample_rate(&self) -> f64 {
        self.info().sample_rate
    }

    fn total_frames(&self) -> u64 {
        self.info().length_frames.max(0) as u64
    }

    fn read_at(&mut self, from: u64, dst: &mut [[f32; 2]]) -> Result<usize, StemError> {
        let from = i64::try_from(from)
            .map_err(|_| StemError::Invalid(format!("frame {from} is out of range")))?;
        Ok(self.read_stereo(from, dst))
    }
}

/// Reads segment `c` at the model's rate, in any order: the frames the sequential pipeline hands
/// the network for that segment, bit for bit. Different rates restart the input resamplers per
/// segment on the whole run's block grid (see [`StreamResampler::span`]). Buffers are reused.
pub struct SegmentInputReader {
    grid: SegmentGrid,
    total_src: u64,
    total_model: u64,
    /// One per channel; `None` when the source is at the model's rate.
    resamplers: Option<[StreamResampler; 2]>,
    block: Vec<[f32; 2]>,
    raw: [Vec<f32>; 2],
    planes: [Vec<f32>; 2],
}

impl SegmentInputReader {
    /// # Errors
    /// [`StemError::Invalid`] for an invalid contract or a source rate the pipeline refuses.
    pub fn new(
        contract: &ModelContract,
        source: &dyn RandomAccessSource,
    ) -> Result<Self, StemError> {
        contract.validate().map_err(StemError::Invalid)?;
        let src_rate = source.sample_rate();
        if !(src_rate.is_finite() && src_rate >= 1000.0) {
            return Err(StemError::Invalid(format!("sample rate {src_rate}")));
        }
        let model_rate = f64::from(contract.sample_rate);
        let total_src = source.total_frames();
        let resamplers = if (model_rate - src_rate).abs() > 1e-6 {
            Some([
                StreamResampler::new(src_rate, model_rate)?,
                StreamResampler::new(src_rate, model_rate)?,
            ])
        } else {
            None
        };
        let total_model = resamplers
            .as_ref()
            .map_or(total_src, |r| r[0].stream_len(total_src));
        Ok(Self {
            grid: SegmentGrid::new(contract),
            total_src,
            total_model,
            resamplers,
            block: vec![[0.0; 2]; READ_CHUNK],
            raw: [Vec::new(), Vec::new()],
            planes: [Vec::new(), Vec::new()],
        })
    }

    pub fn grid(&self) -> SegmentGrid {
        self.grid
    }

    /// The source's length at the model's rate.
    pub fn total_model_frames(&self) -> u64 {
        self.total_model
    }

    pub fn segment_count(&self) -> u64 {
        self.grid.count(self.total_model)
    }

    /// Segment `c`'s input as `(left, right)`, [`SegmentGrid::valid`] frames long (empty past the
    /// end). A source that reads short before its end reads as silence there.
    pub fn segment_input(
        &mut self,
        source: &mut dyn RandomAccessSource,
        c: u64,
    ) -> Result<(&[f32], &[f32]), StemError> {
        let from = self.grid.start(c);
        let to = from + self.grid.valid(c, self.total_model) as u64;
        match &mut self.resamplers {
            None => read_planar(source, from, to, &mut self.block, &mut self.planes)?,
            Some(resamplers) => {
                let span = resamplers[0].span(self.total_src, from, to);
                read_planar(
                    source,
                    span.in_from,
                    span.in_to,
                    &mut self.block,
                    &mut self.raw,
                )?;
                for ((r, raw), plane) in resamplers.iter_mut().zip(&self.raw).zip(&mut self.planes)
                {
                    plane.clear();
                    if to > from {
                        r.resample_span(&span, raw, plane);
                    }
                }
            }
        }
        Ok((&self.planes[0], &self.planes[1]))
    }
}

/// Reads source frames `[from, to)` into two planes, zero-filling anything the source does not
/// deliver.
fn read_planar(
    source: &mut dyn RandomAccessSource,
    from: u64,
    to: u64,
    block: &mut [[f32; 2]],
    planes: &mut [Vec<f32>; 2],
) -> Result<(), StemError> {
    planes.iter_mut().for_each(Vec::clear);
    let mut pos = from;
    while pos < to {
        let want = (to - pos).min(block.len() as u64) as usize;
        let got = source.read_at(pos, &mut block[..want])?.min(want);
        if got == 0 {
            break;
        }
        for f in &block[..got] {
            planes[0].push(f[0]);
            planes[1].push(f[1]);
        }
        pos += got as u64;
    }
    let len = to.saturating_sub(from) as usize;
    planes.iter_mut().for_each(|p| p.resize(len, 0.0));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wav::{dequantise, quantise, WavWriter};

    #[test]
    fn the_grid_matches_htdemucs() {
        let g = SegmentGrid::new(&ModelContract::htdemucs());
        assert_eq!((g.len, g.hop), (343_980, 257_985));
        assert_eq!(g.count(0), 0);
        assert_eq!(g.count(1), 1);
        assert_eq!(g.count(343_980), 1);
        assert_eq!(g.count(343_981), 2);
        assert_eq!(g.count(257_985 + 343_980), 2);
        assert_eq!(g.count(257_985 + 343_981), 3);
        assert_eq!(g.valid(1, 343_981), 85_996);
        assert_eq!(g.valid(2, 343_981), 0);
    }

    #[test]
    fn a_source_reader_reads_at_any_frame() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("ramp.wav");
        let n = 40_000usize;
        let left: Vec<f32> = (0..n).map(|i| (i % 1000) as f32 / 2000.0).collect();
        let right: Vec<f32> = left.iter().map(|v| -v).collect();
        let mut w = WavWriter::create(&path, 44_100).expect("create");
        w.write(&left, &right).expect("write");
        w.finish().expect("finish");

        let mut reader = SourceReader::open(&path).expect("open");
        assert_eq!(RandomAccessSource::sample_rate(&reader), 44_100.0);
        assert_eq!(reader.total_frames(), n as u64);
        for from in [30_000u64, 0, 12_345, 39_990] {
            let mut dst = [[0.0f32; 2]; 64];
            let got = reader.read_at(from, &mut dst).expect("read");
            assert_eq!(got, 64.min(n - from as usize), "from {from}");
            // The decoder's 16-bit scale may differ from ours by one part in 32 768.
            let close = |a: f32, b: f32| (a - b).abs() < 1e-4;
            for (i, f) in dst[..got].iter().enumerate() {
                let at = from as usize + i;
                assert!(close(f[0], dequantise(quantise(left[at]))), "left {at}");
                assert!(close(f[1], dequantise(quantise(right[at]))), "right {at}");
            }
        }
    }
}
