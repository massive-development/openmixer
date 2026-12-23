//! Vocal-activity regions for automatic cues, Automix and a waveform overlay.
//!
//! Clean-room, first-principles design: adaptive vocal-band energy envelopes with hysteresis and
//! region merging. It prefers a separated vocal stem when one is available, where the stem's own
//! short-time energy (gated by a small share of the full mix so leakage and digital silence do not
//! count) is enough. Without a stem it falls back to mid-band energy of the full mix (roughly
//! 250 Hz to 3.5 kHz from fourth-order Butterworth high- and low-pass filters), which is
//! explicitly marked as a lower-confidence approximation because instruments share that band.
//!
//! Stateless and deterministic; runs on analysis worker threads, never on the audio thread. Input
//! longer than four hours is analysed up to the same cap as the clip decoder. The estimator's own
//! memory is linear in the number of 20 ms frames of that capped prefix (about 29 MB of `f64`
//! vectors at four hours); decoded mono `f32` mix and stem clips are the larger cost (about 2.54 GB
//! each at four hours and 44.1 kHz, more at higher rates). [`VocalActivityAnalyzer`] is the
//! job-service wrapper (id `"vocal-activity"`).

use crate::{stem_is_aligned, AnalysisContext, AnalysisInput, Analyzer, AudioClip};
use om_dsp::{design_high_pass, design_low_pass, Biquad};
use serde_json::{json, Value};

/// Analyzer id in the registry and result cache.
pub const VOCAL_ACTIVITY_ANALYZER_ID: &str = "vocal-activity";
/// Payload format and analyser version.
pub const VOCAL_ACTIVITY_FORMAT_VERSION: i32 = 1;

/// Frame step of the energy envelope: 20 ms at any sample rate.
const HOP_SECONDS: f64 = 0.02;
/// Short regions are dropped, and nearby ones are joined, at these times.
const MIN_REGION_SECONDS: f64 = 0.10;
const MERGE_GAP_SECONDS: f64 = 0.20;
/// Quietest frame that counts, mean square relative to full scale (-50 dBFS).
const ABS_FLOOR_POWER: f64 = 1.0e-5;
/// A mix quieter than this (mean square, -80 dBFS) cannot support a vocal region.
const MIX_PRESENCE_FLOOR: f64 = 1.0e-8;
/// Levels below the loudest frame are ignored; four-decibel hysteresis separates on/off.
const STEM_RANGE_DB: f64 = 30.0;
const FALLBACK_RANGE_DB: f64 = 24.0;
const HYSTERESIS_DB: f64 = 4.0;
/// The vocal stem must carry at least ~-30 dB of the mix's energy to count (bleed filter).
const STEM_MIN_MIX_SHARE: f64 = 1.0e-3;
/// In the full-mix fallback the vocal band must hold at least this share of the frame energy.
const FALLBACK_MIN_MIX_SHARE: f64 = 0.20;
/// Frequencies carrying most voice energy; instruments share the band, hence the fallback caveat.
const FALLBACK_BAND_LOW_HZ: f32 = 250.0;
const FALLBACK_BAND_HIGH_HZ: f32 = 3500.0;
/// Secondary full-mix floor after filtering, mean square (-60 dBFS).
const FALLBACK_ABS_FLOOR_POWER: f64 = 1.0e-6;
/// Fallback confidence is capped to show it is an estimate, not a stem reading.
const FALLBACK_CONFIDENCE_CAP: f64 = 0.65;
const STEM_CONFIDENCE_CAP: f64 = 1.0;
/// Same cap as the clip decoder (`MAX_LOAD_SECONDS`): beyond four hours is not analysed.
const MAX_ANALYSIS_SECONDS: f64 = 4.0 * 3600.0;
/// Supported sample-rate range, guarding the filter design and hop arithmetic.
const MIN_RATE: f64 = 1_000.0;
const MAX_RATE: f64 = 768_000.0;
/// Frames between cancellation checks.
const CHECK_EVERY: usize = 256;

/// Where the regions came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VocalActivitySource {
    /// Detected on a separated vocal stem from the stem cache.
    SeparatedVocals,
    /// Estimated from the full mix because no usable vocal stem was available.
    #[default]
    FullMix,
}

impl VocalActivitySource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SeparatedVocals => "vocals-stem",
            Self::FullMix => "full-mix",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text {
            "vocals-stem" => Some(Self::SeparatedVocals),
            "full-mix" => Some(Self::FullMix),
            _ => None,
        }
    }

    /// True when this result is an approximation from the full mix.
    pub fn is_fallback(self) -> bool {
        self == Self::FullMix
    }

    /// What this source cannot tell you, in words for the API and user documentation.
    pub fn limitations(self) -> &'static [&'static str] {
        match self {
            Self::SeparatedVocals => &[
                "Stem separation can leak instruments into or miss quiet or reverberant vocals.",
            ],
            Self::FullMix => &[
                "No separated vocal stem was available: estimated from the full mix.",
                "Mid-band instruments (leads, pads, plucked synths) can be marked as vocals.",
                "Quiet, processed or heavily mixed vocals can be missed.",
            ],
        }
    }
}

/// One span where vocals are present. Times are seconds from the start of the clip.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VocalRegion {
    pub start_seconds: f64,
    pub end_seconds: f64,
    /// 0..1; lower for the full-mix fallback and near the detection threshold.
    pub confidence: f64,
}

/// Result of the vocal-activity analyser, stored as its JSON payload.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct VocalActivityResult {
    pub source: VocalActivitySource,
    /// Sorted, non-overlapping regions above the minimum length.
    pub regions: Vec<VocalRegion>,
    /// Identity of the stem used or attempted, for cache invalidation; `None` when no stem was
    /// offered or the payload predates stem ids.
    pub stem_id: Option<String>,
}

impl VocalActivityResult {
    fn empty(source: VocalActivitySource) -> Self {
        Self {
            source,
            regions: Vec::new(),
            stem_id: None,
        }
    }

    /// Pretty-printed JSON payload (format version 1).
    pub fn to_json(&self) -> String {
        let regions: Vec<Value> = self
            .regions
            .iter()
            .map(|r| {
                json!({
                    "start": r.start_seconds,
                    "end": r.end_seconds,
                    "confidence": r.confidence,
                })
            })
            .collect();
        let value = json!({
            "version": VOCAL_ACTIVITY_FORMAT_VERSION,
            "source": self.source.as_str(),
            "fallback": self.source.is_fallback(),
            "limitations": self.source.limitations(),
            "stemId": self.stem_id,
            "regions": regions,
        });
        serde_json::to_string_pretty(&value).unwrap_or_default()
    }

    /// Reads format version 1. `None` for malformed JSON, another version, an unknown source, or
    /// a region with non-finite or inverted times.
    pub fn from_json(json: &str) -> Option<Self> {
        let v: Value = serde_json::from_str(json).ok()?;
        if !v.is_object() {
            return None;
        }
        let version = v.get("version").and_then(Value::as_i64)?;
        if version != i64::from(VOCAL_ACTIVITY_FORMAT_VERSION) {
            return None;
        }
        let source = VocalActivitySource::parse(v.get("source").and_then(Value::as_str)?)?;
        let stem_id = v.get("stemId").and_then(Value::as_str).map(str::to_owned);
        let list = v.get("regions")?.as_array()?;
        let mut regions = Vec::with_capacity(list.len());
        for item in list {
            let start = item.get("start").and_then(Value::as_f64)?;
            let end = item.get("end").and_then(Value::as_f64)?;
            let confidence = item
                .get("confidence")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            if !start.is_finite()
                || !end.is_finite()
                || !confidence.is_finite()
                || start < 0.0
                || end <= start
            {
                return None;
            }
            regions.push(VocalRegion {
                start_seconds: start,
                end_seconds: end,
                confidence: confidence.clamp(0.0, 1.0),
            });
        }
        Some(Self {
            source,
            regions,
            stem_id,
        })
    }
}

/// `None` when `stem` is absent, at another rate, or not within a few frames of the mix length.
fn usable_stem<'a>(mix: &AudioClip, stem: Option<&'a AudioClip>) -> Option<&'a AudioClip> {
    let stem = stem?;
    stem_is_aligned(mix, stem).then_some(stem)
}

fn to_db(power: f64) -> f64 {
    if power.is_finite() && power > 0.0 {
        10.0 * power.log10()
    } else {
        -150.0
    }
}

fn hop_samples(rate: f64) -> usize {
    ((rate * HOP_SECONDS).round().max(1.0)) as usize
}

/// Prefix length analysed: the four-hour cap or the available samples, whichever is smaller.
fn capped_sample_count(rate: f64, available: usize) -> usize {
    let cap = rate * MAX_ANALYSIS_SECONDS;
    if !cap.is_finite() || cap <= 0.0 {
        return 0;
    }
    cap.min(available as f64) as usize
}

/// Clamp to the documented audio range and silence non-finite input so huge finite samples cannot
/// overflow a filter or poison later frames.
fn sanitised_sample(sample: f32) -> f32 {
    if sample.is_finite() {
        sample.clamp(-1.0, 1.0)
    } else {
        0.0
    }
}

/// Mean square of one frame, treating non-finite samples as zero and clamping to [-1, 1].
fn block_power(samples: &[f32], start: usize, end: usize) -> f64 {
    let Some(slice) = samples.get(start..end.min(samples.len())) else {
        return 0.0;
    };
    if slice.is_empty() {
        return 0.0;
    }
    let sum: f64 = slice
        .iter()
        .map(|&s| {
            let x = sanitised_sample(s);
            f64::from(x) * f64::from(x)
        })
        .sum();
    let power = sum / slice.len() as f64;
    if power.is_finite() {
        power
    } else {
        0.0
    }
}

/// Three-frame smoothing with edges held to the nearest frame.
fn smooth(powers: &[f64]) -> Vec<f64> {
    powers
        .iter()
        .enumerate()
        .map(|(i, &p)| {
            let prev = if i > 0 { powers[i - 1] } else { p };
            let next = if i + 1 < powers.len() {
                powers[i + 1]
            } else {
                p
            };
            ((prev + 2.0 * p + next) / 4.0).max(0.0)
        })
        .collect()
}

fn stem_evidence(
    mix: &AudioClip,
    stem: &AudioClip,
    hop: usize,
    frames: usize,
    context: &dyn AnalysisContext,
) -> Option<Vec<f64>> {
    let mut stem_powers = Vec::with_capacity(frames);
    let mut mix_powers = Vec::with_capacity(frames);
    for i in 0..frames {
        if i % CHECK_EVERY == 0 {
            if context.is_cancelled() {
                return None;
            }
            context.set_progress(0.85 * i as f32 / frames.max(1) as f32);
        }
        let start = i * hop;
        let end = start.saturating_add(hop);
        stem_powers.push(block_power(&stem.samples, start, end));
        mix_powers.push(block_power(&mix.samples, start, end));
    }
    let stem_smoothed = smooth(&stem_powers);
    let mix_smoothed = smooth(&mix_powers);
    Some(
        stem_smoothed
            .iter()
            .zip(&mix_smoothed)
            .map(|(&s, &m)| {
                let present = m > MIX_PRESENCE_FLOOR;
                if present && s >= m * STEM_MIN_MIX_SHARE {
                    s
                } else {
                    0.0
                }
            })
            .collect(),
    )
}

fn band_filters(sample_rate: f64) -> [Biquad; 4] {
    let sr = sample_rate as f32;
    let high_hz = FALLBACK_BAND_HIGH_HZ.min(sr * 0.45).max(100.0);
    let low_hz = FALLBACK_BAND_LOW_HZ.min(high_hz * 0.5).max(20.0);
    let qs = [0.541_196_1f32, 1.306_563];
    let section = |coeffs: om_dsp::BiquadCoeffs| {
        let mut filter = Biquad::new();
        filter.set_coeffs(coeffs);
        filter
    };
    [
        section(design_high_pass(sr, low_hz, qs[0])),
        section(design_high_pass(sr, low_hz, qs[1])),
        section(design_low_pass(sr, high_hz, qs[0])),
        section(design_low_pass(sr, high_hz, qs[1])),
    ]
}

fn fallback_evidence(
    mix: &AudioClip,
    hop: usize,
    frames: usize,
    context: &dyn AnalysisContext,
) -> Option<Vec<f64>> {
    let mut filters = band_filters(mix.sample_rate);
    let mut band_powers = Vec::with_capacity(frames);
    let mut full_powers = Vec::with_capacity(frames);
    for i in 0..frames {
        if i % CHECK_EVERY == 0 {
            if context.is_cancelled() {
                return None;
            }
            context.set_progress(0.85 * i as f32 / frames.max(1) as f32);
        }
        let start = i * hop;
        let end = start.saturating_add(hop).min(mix.samples.len());
        let Some(slice) = mix.samples.get(start..end) else {
            band_powers.push(0.0);
            full_powers.push(0.0);
            continue;
        };
        let mut band_sum = 0.0f64;
        let mut full_sum = 0.0f64;
        for &sample in slice {
            let x = sanitised_sample(sample);
            let filtered = filters
                .iter_mut()
                .fold(x, |value, filter| filter.process_sample(0, value));
            let filtered = if filtered.is_finite() {
                filtered
            } else {
                for filter in &mut filters {
                    filter.reset();
                }
                0.0
            };
            band_sum += f64::from(filtered) * f64::from(filtered);
            full_sum += f64::from(x) * f64::from(x);
        }
        let n = slice.len().max(1) as f64;
        let band = band_sum / n;
        let full = full_sum / n;
        band_powers.push(if band.is_finite() { band } else { 0.0 });
        full_powers.push(if full.is_finite() { full } else { 0.0 });
    }
    let band_smoothed = smooth(&band_powers);
    let full_smoothed = smooth(&full_powers);
    Some(
        band_smoothed
            .iter()
            .zip(&full_smoothed)
            .map(|(&band, &full)| {
                let present = full > MIX_PRESENCE_FLOOR;
                if present && band >= full * FALLBACK_MIN_MIX_SHARE {
                    band
                } else {
                    0.0
                }
            })
            .collect(),
    )
}

struct RawRegion {
    start: usize,
    end: usize,
    power_sum: f64,
}

fn extract_regions(
    powers: &[f64],
    hop_seconds: f64,
    duration: f64,
    abs_floor: f64,
    range_db: f64,
    confidence_cap: f64,
    context: &dyn AnalysisContext,
) -> Option<Vec<VocalRegion>> {
    if context.is_cancelled() {
        return None;
    }
    let max_power = powers
        .iter()
        .copied()
        .filter(|p| p.is_finite() && *p > 0.0)
        .fold(0.0f64, f64::max);
    if powers.is_empty() || max_power < abs_floor || hop_seconds <= 0.0 || duration <= 0.0 {
        return Some(Vec::new());
    }
    let high_db = (to_db(max_power) - range_db).max(to_db(abs_floor));
    let high = 10.0f64.powf(high_db / 10.0);
    let low = high * 10.0f64.powf(-HYSTERESIS_DB / 10.0);

    let mut raw: Vec<RawRegion> = Vec::new();
    let mut open: Option<RawRegion> = None;
    for (i, &raw_power) in powers.iter().enumerate() {
        if i % CHECK_EVERY == 0 {
            if context.is_cancelled() {
                return None;
            }
            context.set_progress(0.85 + 0.10 * i as f32 / powers.len().max(1) as f32);
        }
        let power = if raw_power.is_finite() {
            raw_power.max(0.0)
        } else {
            0.0
        };
        if let Some(region) = open.as_mut() {
            if power >= low {
                region.end = i + 1;
                region.power_sum += power;
                continue;
            }
            if let Some(done) = open.take() {
                raw.push(done);
            }
        }
        if power >= high {
            open = Some(RawRegion {
                start: i,
                end: i + 1,
                power_sum: power,
            });
        }
    }
    if let Some(done) = open {
        raw.push(done);
    }

    let max_gap_frames = (MERGE_GAP_SECONDS / hop_seconds).ceil() as usize;
    let mut merged: Vec<RawRegion> = Vec::with_capacity(raw.len());
    for (i, region) in raw.into_iter().enumerate() {
        if i % CHECK_EVERY == 0 && context.is_cancelled() {
            return None;
        }
        if let Some(last) = merged.last_mut() {
            if region.start.saturating_sub(last.end) <= max_gap_frames {
                last.end = region.end;
                last.power_sum += region.power_sum;
                continue;
            }
        }
        merged.push(region);
    }

    let min_frames = ((MIN_REGION_SECONDS / hop_seconds).ceil() as usize).max(1);
    let span_db = (to_db(max_power).max(high_db) - high_db).max(1.0);
    let total = merged.len().max(1) as f32;
    let mut out = Vec::with_capacity(merged.len());
    for (index, r) in merged.into_iter().enumerate() {
        if index % CHECK_EVERY == 0 {
            if context.is_cancelled() {
                return None;
            }
            context.set_progress(0.95 + 0.05 * index as f32 / total);
        }
        if r.end.saturating_sub(r.start) < min_frames {
            continue;
        }
        let start_seconds = (r.start as f64 * hop_seconds).clamp(0.0, duration);
        let end_seconds = (r.end as f64 * hop_seconds).min(duration);
        if end_seconds <= start_seconds {
            continue;
        }
        let frames = r.end.saturating_sub(r.start).max(1) as f64;
        let mean_power = (r.power_sum / frames).max(0.0);
        let ratio = ((to_db(mean_power) - high_db) / span_db).clamp(0.0, 1.0);
        let confidence = ((0.35 + 0.65 * ratio) * confidence_cap).clamp(0.0, 1.0);
        out.push(VocalRegion {
            start_seconds,
            end_seconds,
            confidence,
        });
    }
    Some(out)
}

/// Vocal-activity estimator over a mix and an optional aligned vocal stem. Stateless.
#[derive(Debug, Clone, Copy, Default)]
pub struct VocalActivityEstimator;

impl VocalActivityEstimator {
    pub fn new() -> Self {
        Self
    }

    /// Returns `None` when cancelled. Empty, silent or unsupported-rate input gives an empty
    /// result with the source that applied; no input is assumed valid.
    pub fn estimate(
        &self,
        mix: &AudioClip,
        vocals: Option<&AudioClip>,
        context: &dyn AnalysisContext,
    ) -> Option<VocalActivityResult> {
        if context.is_cancelled() {
            return None;
        }
        let stem = usable_stem(mix, vocals);
        let source = if stem.is_some() {
            VocalActivitySource::SeparatedVocals
        } else {
            VocalActivitySource::FullMix
        };
        let rate = mix.sample_rate;
        if !rate.is_finite() || !(MIN_RATE..=MAX_RATE).contains(&rate) {
            context.set_progress(1.0);
            return Some(VocalActivityResult::empty(source));
        }
        let max_samples = capped_sample_count(rate, mix.samples.len());
        if max_samples == 0 {
            context.set_progress(1.0);
            return Some(VocalActivityResult::empty(source));
        }
        let hop = hop_samples(rate);
        let frames = max_samples.div_ceil(hop).max(1);
        let hop_seconds = hop as f64 / rate;
        let duration = max_samples as f64 / rate;
        let (evidence, abs_floor, range_db, confidence_cap) = match stem {
            Some(stem) => (
                stem_evidence(mix, stem, hop, frames, context)?,
                ABS_FLOOR_POWER,
                STEM_RANGE_DB,
                STEM_CONFIDENCE_CAP,
            ),
            None => (
                fallback_evidence(mix, hop, frames, context)?,
                FALLBACK_ABS_FLOOR_POWER,
                FALLBACK_RANGE_DB,
                FALLBACK_CONFIDENCE_CAP,
            ),
        };
        if context.is_cancelled() {
            return None;
        }
        let regions = extract_regions(
            &evidence,
            hop_seconds,
            duration,
            abs_floor,
            range_db,
            confidence_cap,
            context,
        )?;
        if context.is_cancelled() {
            return None;
        }
        context.set_progress(1.0);
        Some(VocalActivityResult {
            source,
            regions,
            stem_id: None,
        })
    }
}

/// [`Analyzer`] wrapper for the job service (id "vocal-activity").
#[derive(Debug, Clone, Copy, Default)]
pub struct VocalActivityAnalyzer {
    estimator: VocalActivityEstimator,
}

impl Analyzer for VocalActivityAnalyzer {
    fn id(&self) -> &str {
        VOCAL_ACTIVITY_ANALYZER_ID
    }

    fn version(&self) -> i32 {
        VOCAL_ACTIVITY_FORMAT_VERSION
    }

    fn analyze(&self, clip: &AudioClip, context: &dyn AnalysisContext) -> Option<String> {
        self.analyze_with_input(
            &AnalysisInput {
                mix: clip,
                vocal_stem: None,
                vocal_stem_id: None,
            },
            context,
        )
    }

    fn uses_vocal_stem(&self) -> bool {
        true
    }

    fn analyze_with_input(
        &self,
        input: &AnalysisInput<'_>,
        context: &dyn AnalysisContext,
    ) -> Option<String> {
        let mut result = self
            .estimator
            .estimate(input.mix, input.vocal_stem, context)?;
        if context.is_cancelled() {
            return None;
        }
        // Record the stem identity used, or the one attempted when the stem was unusable, so the
        // cache can upgrade on a new stem and stop retrying a stem that already fell back.
        result.stem_id = input.vocal_stem_id.map(str::to_owned);
        Some(result.to_json())
    }

    /// A cached result is reusable when no stem is on hand (never downgrade) or when it already
    /// records the same stem identity, whether that stem produced regions or fell back. A newer
    /// stem identity makes the cached result stale so it can replace an older separator's output.
    fn cached_result_usable(&self, payload: &str, vocal_stem_id: Option<&str>) -> bool {
        let Some(result) = VocalActivityResult::from_json(payload) else {
            return false;
        };
        match vocal_stem_id {
            None => true,
            Some(current) => result.stem_id.as_deref() == Some(current),
        }
    }
}

#[cfg(test)]
mod tests;
