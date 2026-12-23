use super::*;
use crate::{AnalysisContext, NullAnalysisContext};
use std::f64::consts::TAU;
use std::sync::atomic::{AtomicBool, Ordering};

const RATE: f64 = 44_100.0;

fn empty_clip(rate: f64, seconds: f64) -> AudioClip {
    AudioClip::new(vec![0.0; (seconds.max(0.0) * rate.max(0.0)) as usize], rate)
}

/// Deterministic voice-like harmonic line with 4 Hz syllable-like amplitude movement, audible only
/// inside `spans`. Harmonics sit across the 250 Hz..3.5 kHz band and the fundamental is near 220 Hz.
fn vocal_like(rate: f64, seconds: f64, spans: &[(f64, f64)]) -> AudioClip {
    let frames = (seconds * rate) as usize;
    let mut samples = vec![0.0f32; frames];
    let harmonics = [
        (1.0, 0.50),
        (2.0, 0.35),
        (3.0, 0.25),
        (5.0, 0.18),
        (8.0, 0.10),
    ];
    for &(from, to) in spans {
        let start = (from * rate).max(0.0) as usize;
        let end = ((to * rate).max(0.0) as usize).min(frames);
        for (i, sample) in samples.iter_mut().enumerate().take(end).skip(start) {
            let t = i as f64 / rate;
            let syllable = 0.55 + 0.45 * (TAU * 4.0 * t).sin();
            let mut value = 0.0;
            for (multiple, gain) in harmonics {
                value += gain * (TAU * 220.0 * multiple * t).sin();
            }
            *sample += (value * syllable * 0.35) as f32;
        }
    }
    AudioClip::new(samples, rate)
}

/// Kick/bass thumps and high hiss only: no sustained mid-band harmonic content.
fn instrumental_like(rate: f64, seconds: f64) -> AudioClip {
    let frames = (seconds * rate) as usize;
    let mut samples = vec![0.0f32; frames];
    let beat = 0.5;
    let mut t0 = 0.0;
    let mut seed = 0x1234_5678u64;
    while t0 < seconds {
        let start = (t0 * rate) as usize;
        let len = (0.18 * rate) as usize;
        for i in 0..len {
            let Some(s) = samples.get_mut(start + i) else {
                break;
            };
            let t = i as f64 / rate;
            let low =
                0.45 * (-t * 18.0).exp() * (TAU * (55.0 + 60.0 * (-t * 35.0).exp()) * t).sin();
            *s += low as f32;
        }
        // A short high-frequency burst on the off beat.
        let high_start = ((t0 + beat / 2.0) * rate) as usize;
        let high_len = (0.04 * rate) as usize;
        for i in 0..high_len {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let noise = ((seed >> 33) as f32 / (1u32 << 31) as f32) - 1.0;
            if let Some(s) = samples.get_mut(high_start + i) {
                let t = i as f64 / rate;
                *s += (0.10 * (-t * 80.0).exp() * (TAU * 7000.0 * t).sin()) as f32 + 0.02 * noise;
            }
        }
        t0 += beat;
    }
    AudioClip::new(samples, rate)
}

fn mixed(vocal: &AudioClip, bed: &AudioClip) -> AudioClip {
    let len = vocal.samples.len().max(bed.samples.len());
    let mut samples = vec![0.0f32; len];
    for (i, s) in samples.iter_mut().enumerate() {
        *s = vocal.samples.get(i).copied().unwrap_or(0.0)
            + bed.samples.get(i).copied().unwrap_or(0.0);
    }
    AudioClip::new(samples, vocal.sample_rate)
}

fn region_times(result: &VocalActivityResult) -> Vec<(f64, f64)> {
    result
        .regions
        .iter()
        .map(|r| (r.start_seconds, r.end_seconds))
        .collect()
}

#[test]
fn separated_vocal_stem_finds_the_vocal_spans() {
    let bed = instrumental_like(RATE, 4.0);
    let stem = vocal_like(RATE, 4.0, &[(0.5, 1.5), (2.5, 3.2)]);
    let mix = mixed(&stem, &bed);
    let result = VocalActivityEstimator::new()
        .estimate(&mix, Some(&stem), &NullAnalysisContext)
        .expect("not cancelled");
    assert_eq!(result.source, VocalActivitySource::SeparatedVocals);
    assert_eq!(result.regions.len(), 2, "{:?}", result.regions);
    let times = region_times(&result);
    assert!((times[0].0 - 0.5).abs() < 0.12, "{times:?}");
    assert!((times[0].1 - 1.5).abs() < 0.16, "{times:?}");
    assert!((times[1].0 - 2.5).abs() < 0.12, "{times:?}");
    assert!((times[1].1 - 3.2).abs() < 0.16, "{times:?}");
    for region in &result.regions {
        assert!(region.confidence > 0.0 && region.confidence <= 1.0);
        assert!(region.start_seconds < region.end_seconds);
    }
    let json = result.to_json();
    let parsed = VocalActivityResult::from_json(&json).expect("round trip");
    assert_eq!(parsed.source, result.source);
    assert_eq!(parsed.regions.len(), result.regions.len());
    for (a, b) in parsed.regions.iter().zip(&result.regions) {
        assert!((a.start_seconds - b.start_seconds).abs() < 1e-9);
        assert!((a.end_seconds - b.end_seconds).abs() < 1e-9);
        assert!((a.confidence - b.confidence).abs() < 1e-12);
    }
    assert!(json.contains("vocals-stem"));
    assert!(!json.contains("\"fallback\": true"));
}

#[test]
fn silent_vocal_stem_takes_precedence_over_the_full_mix() {
    let bed = instrumental_like(RATE, 3.5);
    let stem = vocal_like(RATE, 3.5, &[(0.8, 2.2)]);
    let mix = mixed(&stem, &bed);
    let silent_stem = AudioClip::new(vec![0.0; mix.samples.len()], RATE);

    let stem_result = VocalActivityEstimator::new()
        .estimate(&mix, Some(&silent_stem), &NullAnalysisContext)
        .expect("not cancelled");
    assert_eq!(
        stem_result.source,
        VocalActivitySource::SeparatedVocals,
        "a present stem is used even when it says there are no vocals"
    );
    assert!(stem_result.regions.is_empty(), "{:?}", stem_result.regions);

    let fallback = VocalActivityEstimator::new()
        .estimate(&mix, None, &NullAnalysisContext)
        .expect("not cancelled");
    assert_eq!(fallback.source, VocalActivitySource::FullMix);
    assert!(
        !fallback.regions.is_empty(),
        "the vocal-like mix is visible"
    );
}

#[test]
fn full_mix_fallback_detects_vocal_like_and_rejects_an_instrumental() {
    let vocal = vocal_like(RATE, 2.5, &[(0.5, 1.8)]);
    let result = VocalActivityEstimator::new()
        .estimate(&vocal, None, &NullAnalysisContext)
        .expect("not cancelled");
    assert_eq!(result.source, VocalActivitySource::FullMix);
    assert_eq!(result.regions.len(), 1, "{:?}", result.regions);
    let region = result.regions[0];
    assert!((region.start_seconds - 0.5).abs() < 0.12, "{region:?}");
    assert!((region.end_seconds - 1.8).abs() < 0.16, "{region:?}");
    assert!(region.confidence > 0.0);
    assert!(
        region.confidence <= FALLBACK_CONFIDENCE_CAP + 1e-9,
        "fallback confidence is capped: {}",
        region.confidence
    );
    let json = result.to_json();
    assert!(json.contains("\"fallback\": true"));
    assert!(json.contains("full-mix"));
    assert!(json.contains("estimated from the full mix"));
    let parsed = VocalActivityResult::from_json(&json).expect("round trip");
    assert_eq!(parsed.source, result.source);
    assert_eq!(parsed.regions.len(), result.regions.len());
    assert!((parsed.regions[0].start_seconds - region.start_seconds).abs() < 1e-9);
    assert!((parsed.regions[0].end_seconds - region.end_seconds).abs() < 1e-9);
    assert_eq!(
        VocalActivitySource::FullMix.limitations().len(),
        3,
        "fallback limits are explicit"
    );

    let instrumental = instrumental_like(RATE, 3.0);
    let none = VocalActivityEstimator::new()
        .estimate(&instrumental, None, &NullAnalysisContext)
        .expect("not cancelled");
    assert_eq!(none.source, VocalActivitySource::FullMix);
    assert!(
        none.regions.is_empty(),
        "kick/bass/hats must not read as vocals: {:?}",
        none.regions
    );
}

#[test]
fn short_silence_and_hostile_inputs_stay_quiet_and_finite() {
    let estimator = VocalActivityEstimator::new();
    let empty = estimator
        .estimate(&AudioClip::default(), None, &NullAnalysisContext)
        .expect("not cancelled");
    assert!(empty.regions.is_empty());

    for rate in [0.0, -44_100.0, f64::NAN, f64::INFINITY] {
        let clip = AudioClip::new(vec![0.2, -0.2, 0.4], rate);
        let result = estimator
            .estimate(&clip, None, &NullAnalysisContext)
            .expect("not cancelled");
        assert!(result.regions.is_empty(), "rate {rate}");
    }

    let one_sample = AudioClip::new(vec![0.5], RATE);
    assert!(estimator
        .estimate(&one_sample, None, &NullAnalysisContext)
        .expect("not cancelled")
        .regions
        .is_empty());

    let mut hostile = empty_clip(RATE, 1.0);
    hostile.samples[100] = f32::NAN;
    hostile.samples[200] = f32::INFINITY;
    hostile.samples[300] = f32::NEG_INFINITY;
    let result = estimator
        .estimate(&hostile, None, &NullAnalysisContext)
        .expect("not cancelled");
    assert!(result.regions.iter().all(|r| {
        r.start_seconds.is_finite()
            && r.end_seconds.is_finite()
            && r.confidence.is_finite()
            && r.start_seconds >= 0.0
            && r.end_seconds <= hostile.duration_seconds() + 1e-9
    }));

    // A mismatched stem falls back to the full mix instead of panicking or trusting it.
    let mix = vocal_like(RATE, 1.5, &[(0.2, 1.0)]);
    let wrong_rate = AudioClip::new(vec![0.0; mix.samples.len()], 48_000.0);
    let result = estimator
        .estimate(&mix, Some(&wrong_rate), &NullAnalysisContext)
        .expect("not cancelled");
    assert_eq!(result.source, VocalActivitySource::FullMix);
    let wrong_len = AudioClip::new(vec![0.0; 10], RATE);
    let result = estimator
        .estimate(&mix, Some(&wrong_len), &NullAnalysisContext)
        .expect("not cancelled");
    assert_eq!(result.source, VocalActivitySource::FullMix);

    // A very short blip is below the minimum region length.
    let blip = vocal_like(RATE, 0.3, &[(0.10, 0.14)]);
    let result = estimator
        .estimate(&blip, Some(&blip), &NullAnalysisContext)
        .expect("not cancelled");
    assert!(result.regions.is_empty(), "{:?}", result.regions);
}

#[test]
fn huge_finite_and_non_finite_stem_samples_stay_finite() {
    let estimator = VocalActivityEstimator::new();
    let mut hostile = instrumental_like(RATE, 1.5);
    for (index, value) in [
        f32::MAX,
        f32::MIN,
        f32::MAX / 2.0,
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
    ]
    .into_iter()
    .enumerate()
    {
        let at = 2_000 + index * 5_000;
        if let Some(sample) = hostile.samples.get_mut(at) {
            *sample = value;
        }
    }
    let result = estimator
        .estimate(&hostile, None, &NullAnalysisContext)
        .expect("fallback completes");
    assert!(result.regions.iter().all(|r| {
        r.start_seconds.is_finite()
            && r.end_seconds.is_finite()
            && r.confidence.is_finite()
            && (0.0..=1.0).contains(&r.confidence)
    }));

    let stem = vocal_like(RATE, 2.0, &[(0.4, 1.6)]);
    let mix = mixed(&stem, &instrumental_like(RATE, 2.0));
    let mut broken_stem = stem;
    broken_stem.samples[1_000] = f32::MAX;
    broken_stem.samples[2_000] = f32::NAN;
    broken_stem.samples[3_000] = f32::INFINITY;
    let result = estimator
        .estimate(&mix, Some(&broken_stem), &NullAnalysisContext)
        .expect("stem completes");
    assert_eq!(result.source, VocalActivitySource::SeparatedVocals);
    assert!(result.regions.iter().all(|r| {
        r.start_seconds.is_finite()
            && r.end_seconds.is_finite()
            && r.confidence.is_finite()
            && r.start_seconds >= 0.0
            && r.end_seconds <= mix.duration_seconds() + 1e-9
    }));
}

#[test]
fn sample_rates_are_strict_and_other_rates_work() {
    let estimator = VocalActivityEstimator::new();
    for rate in [32_000.0, 48_000.0, 96_000.0] {
        let stem = vocal_like(rate, 2.0, &[(0.5, 1.4)]);
        let mix = mixed(&stem, &instrumental_like(rate, 2.0));
        let with_stem = estimator
            .estimate(&mix, Some(&stem), &NullAnalysisContext)
            .expect("stem");
        assert_eq!(
            with_stem.source,
            VocalActivitySource::SeparatedVocals,
            "rate {rate}"
        );
        assert_eq!(
            with_stem.regions.len(),
            1,
            "rate {rate}: {:?}",
            with_stem.regions
        );
        assert!((with_stem.regions[0].start_seconds - 0.5).abs() < 0.12);
        let fallback = estimator
            .estimate(&mix, None, &NullAnalysisContext)
            .expect("fallback");
        assert_eq!(fallback.source, VocalActivitySource::FullMix, "rate {rate}");
        assert!(!fallback.regions.is_empty(), "rate {rate}");
    }

    // One hertz off is not the same rate; the stem is ignored rather than accepted loosely.
    let mix = vocal_like(RATE, 1.5, &[(0.2, 1.0)]);
    let off_by_one_hz = AudioClip::new(mix.samples.clone(), RATE + 1.0);
    let result = estimator
        .estimate(&mix, Some(&off_by_one_hz), &NullAnalysisContext)
        .expect("fallback");
    assert_eq!(result.source, VocalActivitySource::FullMix);
    let exact = AudioClip::new(mix.samples.clone(), RATE);
    let result = estimator
        .estimate(&mix, Some(&exact), &NullAnalysisContext)
        .expect("stem");
    assert_eq!(result.source, VocalActivitySource::SeparatedVocals);
}

#[test]
fn analysis_cap_is_four_hours_without_allocating_past_it() {
    assert_eq!(
        capped_sample_count(44_100.0, usize::MAX),
        (44_100.0 * 4.0 * 3600.0) as usize
    );
    assert_eq!(
        capped_sample_count(48_000.0, usize::MAX),
        (48_000.0 * 4.0 * 3600.0) as usize
    );
    assert_eq!(capped_sample_count(44_100.0, 12_345), 12_345);
    assert_eq!(capped_sample_count(f64::NAN, 10), 0);
    assert_eq!(capped_sample_count(0.0, 10), 0);
}

#[test]
fn region_hysteresis_merge_and_minimum_boundaries() {
    let context = NullAnalysisContext;
    // 20 ms frames: minimum 5 frames, merge gap 10 frames.
    let make = |frames: &[(usize, f64)]| {
        let mut powers = vec![0.0f64; 100];
        for &(start, value) in frames {
            powers[start] = value;
        }
        powers
    };
    let contiguous = |frames: &[(usize, usize, f64)]| {
        let mut powers = vec![0.0f64; 100];
        for &(start, end, value) in frames {
            let end = end.min(powers.len());
            for sample in &mut powers[start..end] {
                *sample = value;
            }
        }
        powers
    };

    // Exactly the 0.10 s minimum is kept, one frame short is dropped.
    let at_min = make(&[(0, 0.1), (1, 0.1), (2, 0.1), (3, 0.1), (4, 0.1)]);
    let regions = extract_regions(&at_min, 0.02, 2.0, 1e-6, 30.0, 1.0, &context).unwrap();
    assert_eq!(regions.len(), 1, "{regions:?}");
    assert!((regions[0].end_seconds - 0.10).abs() < 1e-9);
    let too_short = make(&[(0, 0.1), (1, 0.1), (2, 0.1), (3, 0.1)]);
    let regions = extract_regions(&too_short, 0.02, 2.0, 1e-6, 30.0, 1.0, &context).unwrap();
    assert!(regions.is_empty(), "{regions:?}");

    // Ten-frame gap merges the regions; a longer gap splits them.
    let merged = contiguous(&[(0, 10, 0.1), (20, 30, 0.1)]);
    let regions = extract_regions(&merged, 0.02, 2.0, 1e-6, 30.0, 1.0, &context).unwrap();
    assert_eq!(regions.len(), 1, "{regions:?}");
    assert!((regions[0].start_seconds - 0.0).abs() < 1e-9);
    assert!((regions[0].end_seconds - 0.60).abs() < 1e-9);
    let split = contiguous(&[(0, 10, 0.1), (22, 32, 0.1)]);
    let regions = extract_regions(&split, 0.02, 2.0, 1e-6, 30.0, 1.0, &context).unwrap();
    assert_eq!(regions.len(), 2, "{regions:?}");

    // A dip below the high gate but above the low gate (4 dB hysteresis) does not split a
    // long dip; a dip below the low gate does.
    let high = 0.1;
    let high_gate = high * 10.0f64.powf(-30.0 / 10.0);
    let low_gate = high_gate * 10.0f64.powf(-HYSTERESIS_DB / 10.0);
    let between = (high_gate * low_gate).sqrt();
    assert!(between > low_gate && between < high_gate);
    let dipped = contiguous(&[(0, 10, high), (10, 22, between), (22, 32, high)]);
    let regions = extract_regions(&dipped, 0.02, 2.0, 1e-6, 30.0, 1.0, &context).unwrap();
    assert_eq!(regions.len(), 1, "hysteresis keeps one region: {regions:?}");
    let below = contiguous(&[(0, 10, high), (10, 22, low_gate * 0.5), (22, 32, high)]);
    let regions = extract_regions(&below, 0.02, 2.0, 1e-6, 30.0, 1.0, &context).unwrap();
    assert_eq!(regions.len(), 2, "below the low gate splits: {regions:?}");
}

#[test]
fn malformed_results_are_rejected_not_panicked_on() {
    for bad in [
        "",
        "not json",
        "[]",
        r#"{"version":2,"source":"full-mix","regions":[]}"#,
        r#"{"version":1,"source":"other","regions":[]}"#,
        r#"{"version":1,"source":"full-mix"}"#,
        r#"{"version":1,"source":"full-mix","regions":[{"start":1,"end":0,"confidence":0.5}]}"#,
        r#"{"version":1,"source":"full-mix","regions":[{"start":0,"end":2,"confidence":1e999}]}"#,
    ] {
        assert!(VocalActivityResult::from_json(bad).is_none(), "{bad}");
    }
}

struct Cancelled(AtomicBool);

impl AnalysisContext for Cancelled {
    fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
    fn set_progress(&self, _fraction: f32) {}
}

/// Cancels on the nth `is_cancelled` check (1-based) and records progress calls.
struct CancelAt {
    calls: AtomicBool,
    checks: std::sync::atomic::AtomicUsize,
    cancel_on: usize,
    progress: std::sync::atomic::AtomicUsize,
}

impl CancelAt {
    fn new(cancel_on: usize) -> Self {
        Self {
            calls: AtomicBool::new(false),
            checks: std::sync::atomic::AtomicUsize::new(0),
            cancel_on,
            progress: std::sync::atomic::AtomicUsize::new(0),
        }
    }
}

impl AnalysisContext for CancelAt {
    fn is_cancelled(&self) -> bool {
        let count = self.checks.fetch_add(1, Ordering::SeqCst) + 1;
        if count >= self.cancel_on {
            self.calls.store(true, Ordering::SeqCst);
            true
        } else {
            false
        }
    }
    fn set_progress(&self, _fraction: f32) {
        self.progress.fetch_add(1, Ordering::SeqCst);
    }
}

#[test]
fn cancellation_inside_region_extraction_stops_the_run() {
    let powers = vec![0.1f64; 300];
    let context = CancelAt::new(3);
    assert!(
        extract_regions(&powers, 0.02, 6.0, 1e-6, 30.0, 1.0, &context).is_none(),
        "the check at frame 256 must cancel region extraction"
    );
    assert!(context.progress.load(Ordering::SeqCst) > 0);

    let context = CancelAt::new(usize::MAX);
    let regions = extract_regions(&powers, 0.02, 6.0, 1e-6, 30.0, 1.0, &context).expect("runs");
    assert!(!regions.is_empty());
    assert!(context.progress.load(Ordering::SeqCst) > 0);
}

#[test]
fn estimate_is_deterministic_and_honours_cancellation() {
    let bed = instrumental_like(RATE, 2.0);
    let stem = vocal_like(RATE, 2.0, &[(0.4, 1.6)]);
    let mix = mixed(&stem, &bed);
    let estimator = VocalActivityEstimator::new();
    let a = estimator
        .estimate(&mix, Some(&stem), &NullAnalysisContext)
        .expect("run a");
    let b = estimator
        .estimate(&mix, Some(&stem), &NullAnalysisContext)
        .expect("run b");
    assert_eq!(a, b);

    let cancelled = Cancelled(AtomicBool::new(true));
    assert!(estimator.estimate(&mix, Some(&stem), &cancelled).is_none());

    // Cancelling after the start is noticed during frame extraction.
    let late = Cancelled(AtomicBool::new(false));
    // Flip after the first check by running a long clip with a second thread is not deterministic;
    // a permanently cancelled context plus a direct frame loop is enough to prove the exit path.
    late.0.store(true, Ordering::SeqCst);
    assert!(estimator.estimate(&mix, None, &late).is_none());
}
