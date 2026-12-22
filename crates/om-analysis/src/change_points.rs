//! Moments where the music changes: a part comes in or goes away. They are finer and more numerous
//! than section boundaries, and they are what phrase estimation counts.
//!
//! Method: novelty from the contrast between the audio just before and just after each point, with
//! its peaks as the change points (after Foote, "Automatic audio segmentation using a measure of
//! audio novelty", ICME 2000, here on loudness and bass level instead of a similarity matrix).

use crate::band_level::{block_power, hop_samples, level, low_block_power, to_db};
use crate::segmenter::{pick_boundaries, PrefixMean, LOW_BAND_WEIGHT};
use crate::AudioClip;

/// Fine enough that a change lands on the right beat at any dance tempo.
const HOP_SECONDS: f64 = 0.1;
/// Audio compared on each side: about two bars, so one bar's pattern does not read as a change.
const WINDOW_SECONDS: f64 = 4.0;
/// Short enough that a steep build cannot outrun the drop it leads to.
const FINE_WINDOW_SECONDS: f64 = 1.0;
/// 3 dB of the 40 dB range. Smaller steps are what a steady beat gives when a window catches one
/// kick more or less.
const MIN_STRENGTH: f64 = 0.075;

/// A change in the music at `seconds`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChangePoint {
    pub seconds: f64,
    /// 0..1: the level step, as a part of the 40 dB range.
    pub strength: f64,
}

/// Change points of `clip` in time order.
pub(crate) fn find_changes(clip: &AudioClip) -> Vec<ChangePoint> {
    if clip.samples.is_empty() || clip.sample_rate <= 0.0 {
        return Vec::new();
    }
    let hop = hop_samples(clip, HOP_SECONDS);
    let bands = Bands::new(clip, hop);
    let span = blocks_in(WINDOW_SECONDS);
    let novelty = bands.novelty(span);
    let fine = bands.novelty(blocks_in(FINE_WINDOW_SECONDS));
    pick_boundaries(&novelty, span, MIN_STRENGTH)
        .into_iter()
        .map(|i| ChangePoint {
            seconds: (sharpen(i, &novelty, &fine, span / 2) * hop) as f64 / clip.sample_rate,
            strength: novelty[i],
        })
        .collect()
}

fn blocks_in(seconds: f64) -> usize {
    (seconds / HOP_SECONDS).round() as usize
}

/// The block less than `reach` from peak `i` where both windows together see the largest step. A
/// build pulls the wide window's peak ahead of the drop; the narrow one sees the drop itself.
fn sharpen(i: usize, wide: &[f64], fine: &[f64], reach: usize) -> usize {
    let score = |j: &usize| wide[*j] + fine[*j];
    let around = (i + 1).saturating_sub(reach)..wide.len().min(i + reach);
    around
        .max_by(|a, b| score(a).total_cmp(&score(b)))
        .unwrap_or(i)
}

/// Mean power of the mix and of its bass over any range of blocks.
struct Bands {
    full: PrefixMean,
    low: PrefixMean,
}

impl Bands {
    fn new(clip: &AudioClip, hop: usize) -> Self {
        Self {
            full: PrefixMean::new(&block_power(&clip.samples, hop)),
            low: PrefixMean::new(&low_block_power(clip, hop)),
        }
    }

    /// Level step at each block, the weighted mean of the mix's and the bass's: the bass marks the
    /// bar of a drop even when a build has smeared the step of the mix.
    fn novelty(&self, span: usize) -> Vec<f64> {
        let n = self.full.len();
        // Mean power (not mean dB) over a window keeps a peak within a beat of the real change.
        let loudest = (0..n).fold(0.0f64, |acc, i| acc.max(self.full.mean(i, n.min(i + span))));
        let top = to_db(loudest);
        let step = |band: &PrefixMean, i: usize| {
            let ahead = level(band.mean(i, n.min(i + span)), top);
            let behind = level(band.mean(i.saturating_sub(span), i), top);
            (ahead - behind).abs()
        };
        let both = |i| {
            let weighted = step(&self.full, i) + LOW_BAND_WEIGHT * step(&self.low, i);
            weighted / (1.0 + LOW_BAND_WEIGHT)
        };
        (0..n).map(|i| if i == 0 { 0.0 } else { both(i) }).collect()
    }
}

#[cfg(test)]
mod tests;
