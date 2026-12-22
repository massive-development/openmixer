//! Loudness and bass curves and section boundaries for structure analysis (feeds Automix). Sections
//! are cut where the smoothed level before and after a point differs most; `section_labels` names
//! them.

use crate::band_level::{block_power, hop_samples, level, level_power, low_block_power, top_db};
use crate::AudioClip;

/// The bass counts half: it swings over the whole range when a kick stops, which is a smaller change
/// than the whole mix doing so.
pub(crate) const LOW_BAND_WEIGHT: f64 = 0.5;

#[derive(Debug, Clone, PartialEq)]
pub struct EnergyCurve {
    pub hop_seconds: f64,
    /// 0..1: RMS in dB mapped over the 40 dB below the clip's loudest window.
    pub values: Vec<f32>,
}

impl Default for EnergyCurve {
    fn default() -> Self {
        Self {
            hop_seconds: 0.5,
            values: Vec::new(),
        }
    }
}

impl EnergyCurve {
    /// The blocks that `section` covers, to the nearest block.
    pub(crate) fn blocks(&self, section: &Section) -> &[f32] {
        let index = |seconds: f64| {
            let block = (seconds / self.hop_seconds).round().max(0.0) as usize;
            block.min(self.values.len())
        };
        self.values
            .get(index(section.start_seconds)..index(section.end_seconds))
            .unwrap_or_default()
    }

    /// Mean level over `section`; `None` when it covers no block.
    pub(crate) fn mean_over(&self, section: &Section) -> Option<f32> {
        let blocks = self.blocks(section);
        let sum: f64 = blocks.iter().map(|&v| f64::from(v)).sum();
        (!blocks.is_empty()).then(|| (sum / blocks.len() as f64) as f32)
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Section {
    pub start_seconds: f64,
    pub end_seconds: f64,
    /// Mean of the curve over the section.
    pub energy: f32,
    /// "intro", "build", "drop", "main", "breakdown" or "outro".
    pub label: String,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SegmentOptions {
    /// Energy is compared over this span either side of a boundary.
    pub window_seconds: f64,
    pub min_section_seconds: f64,
    /// Energy step needed for a boundary.
    pub min_change: f32,
    /// Sections this close to the loud level count as loud (main or drop, when the bass plays).
    pub main_within_db: f64,
}

impl Default for SegmentOptions {
    fn default() -> Self {
        Self {
            window_seconds: 8.0,
            min_section_seconds: 8.0,
            min_change: 0.15,
            main_within_db: 6.0,
        }
    }
}

/// Prefix sums for O(1) range means over `[from, to)`.
pub(crate) struct PrefixMean {
    sums: Vec<f64>,
}

impl PrefixMean {
    pub(crate) fn new<T: Copy + Into<f64>>(values: &[T]) -> Self {
        let mut sums = Vec::with_capacity(values.len() + 1);
        sums.push(0.0);
        for &v in values {
            let last = *sums.last().unwrap_or(&0.0);
            sums.push(last + v.into());
        }
        Self { sums }
    }

    pub(crate) fn len(&self) -> usize {
        self.sums.len() - 1
    }

    pub(crate) fn mean(&self, from: usize, to: usize) -> f64 {
        if to > from {
            (self.sums[to] - self.sums[from]) / (to - from) as f64
        } else {
            0.0
        }
    }
}

/// Novelty of the mix, raised towards that of the bass where the bass changes more: a build smears
/// the change of the mix over many bars while the bass still marks the bar of the drop.
fn combined_novelty(curve: &EnergyCurve, low: &EnergyCurve, span: usize) -> Vec<f64> {
    let share = LOW_BAND_WEIGHT / (1.0 + LOW_BAND_WEIGHT);
    let mut novelty = novelty_curve(curve, span);
    for (full, low) in novelty.iter_mut().zip(bass_novelty(low, span)) {
        *full += share * (low - *full).max(0.0);
    }
    novelty
}

fn novelty_curve(curve: &EnergyCurve, span: usize) -> Vec<f64> {
    step_curve(&PrefixMean::new(&curve.values), span, |mean| mean)
}

/// Taken from the mean power, not the mean level: between sparse kicks the bass is silent, and a
/// mean of levels swings with how many silent blocks the window catches.
fn bass_novelty(low: &EnergyCurve, span: usize) -> Vec<f64> {
    let power: Vec<f64> = low.values.iter().map(|&v| level_power(v)).collect();
    step_curve(&PrefixMean::new(&power), span, |mean| level(mean, 0.0))
}

/// Difference of the means of `span` blocks after and before each block, read through `scale`.
fn step_curve(means: &PrefixMean, span: usize, scale: impl Fn(f64) -> f64) -> Vec<f64> {
    let n = means.len();
    let mut steps = vec![0.0f64; n];
    for (i, slot) in steps.iter_mut().enumerate().skip(1) {
        let ahead = scale(means.mean(i, n.min(i + span)));
        let behind = scale(means.mean(i.saturating_sub(span), i));
        *slot = (ahead - behind).abs();
    }
    steps
}

/// Strongest change points first, each at least `min_gap` from the others and from both ends.
pub(crate) fn pick_boundaries(novelty: &[f64], min_gap: usize, min_change: f64) -> Vec<usize> {
    let mut order: Vec<usize> = (0..novelty.len()).collect();
    order.sort_by(|&a, &b| novelty[b].total_cmp(&novelty[a]));

    let mut picked: Vec<usize> = Vec::new();
    for i in order {
        if novelty[i] < min_change {
            break;
        }
        let far_from = |j: usize| i.abs_diff(j) >= min_gap;
        if far_from(0) && far_from(novelty.len()) && picked.iter().all(|&p| far_from(p)) {
            picked.push(i);
        }
    }
    picked.sort_unstable();
    picked
}

/// Loudness curve of `clip`, one value per `hop_seconds`.
pub fn compute_energy_curve(clip: &AudioClip, hop_seconds: f64) -> EnergyCurve {
    let power = block_power(&clip.samples, hop_samples(clip, hop_seconds));
    curve_of(&power, &power, hop_seconds)
}

/// The same for the bass, on the scale of [`compute_energy_curve`] so the two compare.
pub(crate) fn compute_low_curve(clip: &AudioClip, hop_seconds: f64) -> EnergyCurve {
    let hop = hop_samples(clip, hop_seconds);
    let full = block_power(&clip.samples, hop);
    curve_of(&low_block_power(clip, hop), &full, hop_seconds)
}

/// `power` over the range below the loudest block of `reference`.
fn curve_of(power: &[f64], reference: &[f64], hop_seconds: f64) -> EnergyCurve {
    let top = top_db(reference).unwrap_or_default();
    EnergyCurve {
        hop_seconds,
        values: power.iter().map(|&p| level(p, top) as f32).collect(),
    }
}

/// Sections of `curve` and its bass `low`, not yet labelled. Empty for an empty curve.
pub(crate) fn segment_sections(
    curve: &EnergyCurve,
    low: &EnergyCurve,
    options: &SegmentOptions,
) -> Vec<Section> {
    if curve.values.is_empty() || curve.hop_seconds <= 0.0 {
        return Vec::new();
    }

    let span = (options.window_seconds / curve.hop_seconds)
        .round()
        .max(1.0) as usize;
    let min_gap = (options.min_section_seconds / curve.hop_seconds)
        .round()
        .max(1.0) as usize;
    let mut cuts = pick_boundaries(
        &combined_novelty(curve, low, span),
        min_gap,
        f64::from(options.min_change),
    );
    cuts.insert(0, 0);
    cuts.push(curve.values.len());

    let prefix = PrefixMean::new(&curve.values);
    cuts.windows(2)
        .map(|w| Section {
            start_seconds: w[0] as f64 * curve.hop_seconds,
            end_seconds: w[1] as f64 * curve.hop_seconds,
            energy: prefix.mean(w[0], w[1]) as f32,
            label: String::new(),
        })
        .collect()
}
