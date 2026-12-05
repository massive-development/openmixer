//! `SegmentCore` and `SegmentInputReader` against the sequential pipeline: each segment read at
//! random gives the network the same input, and the core's output overlap-adds to the pipeline's
//! output, bit for bit. Fake networks only.

use om_analysis::NullAnalysisContext;
use om_stems::{
    HtDemucsPipeline, ModelContract, RandomAccessSource, SegmentCore, SegmentInput,
    SegmentInputReader, SegmentOutput, SegmentScratch, SliceSource, StemError, StemInference,
    StemKind, StemSetSink,
};
use std::sync::{Arc, Mutex};

const SEG: usize = 4000;

fn contract() -> ModelContract {
    ModelContract {
        segment_samples: SEG,
        ..ModelContract::htdemucs()
    }
}

/// The spectrum variant at a small FFT, so the frequency branch is exercised too.
fn spec_contract() -> ModelContract {
    ModelContract {
        segment_samples: 3000,
        n_fft: 512,
        hop: 128,
        spec_input: Some("z".into()),
        spec_output: Some("zout".into()),
        ..ModelContract::htdemucs()
    }
}

/// A content-dependent split (no call counter, so the order of segments does not matter) that
/// records every network input.
struct Recorder {
    mixes: Arc<Mutex<Vec<Vec<f32>>>>,
}

impl Recorder {
    fn new() -> (Self, Arc<Mutex<Vec<Vec<f32>>>>) {
        let mixes = Arc::new(Mutex::new(Vec::new()));
        (
            Self {
                mixes: mixes.clone(),
            },
            mixes,
        )
    }
}

impl StemInference for Recorder {
    fn run(
        &mut self,
        input: &SegmentInput<'_>,
        output: &mut SegmentOutput,
    ) -> Result<(), StemError> {
        self.mixes.lock().unwrap().push(input.mix.to_vec());
        output.stems.clear();
        for g in [0.1f32, 0.2, 0.3, 0.4] {
            output
                .stems
                .extend(input.mix.iter().map(|v| v * g + v * v * 0.01 * g));
        }
        output.spec = input.spec.map(|z| {
            (1..=4)
                .flat_map(|k| z.iter().map(move |v| v * 0.01 * k as f32))
                .collect()
        });
        Ok(())
    }
}

/// A random-access stereo slice.
struct Slice<'a> {
    left: &'a [f32],
    right: &'a [f32],
    rate: f64,
}

impl RandomAccessSource for Slice<'_> {
    fn sample_rate(&self) -> f64 {
        self.rate
    }
    fn total_frames(&self) -> u64 {
        self.left.len() as u64
    }
    fn read_at(&mut self, from: u64, dst: &mut [[f32; 2]]) -> Result<usize, StemError> {
        let from = (from as usize).min(self.left.len());
        let n = dst.len().min(self.left.len() - from);
        for (i, d) in dst[..n].iter_mut().enumerate() {
            *d = [self.left[from + i], self.right[from + i]];
        }
        Ok(n)
    }
}

fn signal(n: usize, seed: u32) -> Vec<f32> {
    let mut s = seed;
    (0..n)
        .map(|i| {
            s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (i as f32 * 0.021).sin() * 0.4 + (s as f32 / u32::MAX as f32 - 0.5) * 0.1 + 0.03
        })
        .collect()
}

/// Runs the pipeline sequentially; returns the network inputs it made and the stems.
fn sequential(
    contract: ModelContract,
    left: &[f32],
    right: &[f32],
    rate: f64,
) -> (Vec<Vec<f32>>, om_stems::StemSet) {
    let (net, mixes) = Recorder::new();
    let mut sink = StemSetSink::new(rate);
    HtDemucsPipeline::new(net, contract)
        .unwrap()
        .run(
            &mut SliceSource::stereo(left, right, rate),
            &mut sink,
            &NullAnalysisContext,
        )
        .unwrap();
    let mixes = mixes.lock().unwrap().clone();
    (mixes, sink.into_set())
}

/// Separates every segment through the reader and the core, last segment first. Checks each
/// network input against the sequential run's and returns each segment's stems
/// (`[kind_index * 2 + channel]`).
fn segment_by_segment(
    contract: ModelContract,
    source: &mut Slice<'_>,
    expected_mixes: &[Vec<f32>],
) -> Vec<Vec<Vec<f32>>> {
    let mut reader = SegmentInputReader::new(&contract, source).unwrap();
    let count = reader.segment_count() as usize;
    assert_eq!(count, expected_mixes.len(), "segment count");
    let (net, mixes) = Recorder::new();
    let mut core = SegmentCore::new(net, contract).unwrap();
    let mut scratch = SegmentScratch::default();
    let mut out = vec![Vec::new(); count];
    for c in (0..count).rev() {
        let (l, r) = reader.segment_input(source, c as u64).unwrap();
        let seg = core.run(l, r, &mut scratch, &NullAnalysisContext).unwrap();
        let seen = mixes.lock().unwrap().pop().unwrap();
        assert!(
            seen == expected_mixes[c],
            "segment {c}: network input differs"
        );
        out[c] = StemKind::ALL
            .into_iter()
            .flat_map(|k| [seg.channel(k, 0).to_vec(), seg.channel(k, 1).to_vec()])
            .collect();
    }
    let beyond = reader.total_model_frames() / reader.grid().hop as u64 + 1;
    let (l, _) = reader.segment_input(source, beyond).unwrap();
    assert!(l.is_empty(), "past the end");
    out
}

/// The pipeline's overlap-add, redone from per-segment stems in the same order of operations.
fn overlap_add(segs: &[Vec<Vec<f32>>], hop: usize, len: usize, total: usize) -> Vec<Vec<f32>> {
    let w = |i: usize| (i + 1).min(len - i) as f32;
    (0..8)
        .map(|idx| {
            let (mut acc, mut wsum) = (vec![0.0f32; total], vec![0.0f32; total]);
            for (c, seg) in segs.iter().enumerate() {
                for (i, v) in seg[idx].iter().enumerate() {
                    acc[c * hop + i] += w(i) * v;
                    wsum[c * hop + i] += w(i);
                }
            }
            acc.iter().zip(&wsum).map(|(a, s)| a / s).collect()
        })
        .collect()
}

fn check_model_rate(contract: ModelContract, n: usize) {
    let (left, right) = (signal(n, 1), signal(n, 2));
    let (mixes, set) = sequential(contract.clone(), &left, &right, 44_100.0);
    let grid = SegmentCore::new(Recorder::new().0, contract.clone())
        .unwrap()
        .grid();
    let mut source = Slice {
        left: &left,
        right: &right,
        rate: 44_100.0,
    };
    let segs = segment_by_segment(contract, &mut source, &mixes);
    let rebuilt = overlap_add(&segs, grid.hop, grid.len, n);
    for (k, kind) in StemKind::ALL.into_iter().enumerate() {
        let stem = &set.stems[&kind];
        assert!(rebuilt[2 * k] == stem.left, "{kind} left, n {n}");
        assert!(rebuilt[2 * k + 1] == stem.right, "{kind} right, n {n}");
    }
}

#[test]
fn segments_read_at_random_equal_the_sequential_run_at_the_model_rate() {
    for n in [
        1,
        1500,
        SEG,
        SEG + 1,
        SEG * 3 + SEG / 2 + 123,
        3000 + 3 * 3000,
    ] {
        check_model_rate(contract(), n);
    }
    check_model_rate(spec_contract(), 3000 * 2 + 400);
}

#[test]
fn resampled_segment_inputs_equal_the_sequential_run() {
    for (rate, n) in [
        (48_000.0, 19_207usize),
        (22_050.0, 8_821),
        (96_000.0, 38_400),
        (48_000.0, 80),
    ] {
        let (left, right) = (signal(n, 3), signal(n, 4));
        let (mixes, _) = sequential(contract(), &left, &right, rate);
        let mut source = Slice {
            left: &left,
            right: &right,
            rate,
        };
        segment_by_segment(contract(), &mut source, &mixes);
    }
}

#[test]
fn empty_and_bad_inputs_are_errors_not_panics() {
    let mut core = SegmentCore::new(Recorder::new().0, contract()).unwrap();
    let mut scratch = SegmentScratch::default();
    let long = vec![0.0f32; SEG + 1];
    for (l, r) in [
        (&[][..], &[][..]),
        (&long[..], &long[..]),
        (&long[..2], &long[..3]),
    ] {
        assert!(matches!(
            core.run(l, r, &mut scratch, &NullAnalysisContext),
            Err(StemError::Invalid(_))
        ));
    }
    let empty = Slice {
        left: &[],
        right: &[],
        rate: 44_100.0,
    };
    assert_eq!(
        SegmentInputReader::new(&contract(), &empty)
            .unwrap()
            .segment_count(),
        0
    );
    let bad_rate = Slice {
        left: &[],
        right: &[],
        rate: 10.0,
    };
    assert!(SegmentInputReader::new(&contract(), &bad_rate).is_err());
}
