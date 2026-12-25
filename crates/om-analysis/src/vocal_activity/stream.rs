//! Incremental frame energies: mix and stem arrive in blocks of any size, and only one number per
//! 20 ms frame is kept for each.

use super::*;

/// Mean of two energies over consecutive hop-sized frames, up to the analysis cap.
struct Frames {
    hop: usize,
    limit: usize,
    count: usize,
    sums: [f64; 2],
    powers: [Vec<f64>; 2],
}

impl Frames {
    fn new(hop: usize, limit: usize) -> Self {
        Self {
            hop,
            limit,
            count: 0,
            sums: [0.0; 2],
            powers: [Vec::new(), Vec::new()],
        }
    }

    fn push(&mut self, energies: [f64; 2]) {
        if self.powers[0].len() >= self.limit {
            return;
        }
        self.sums[0] += energies[0];
        self.sums[1] += energies[1];
        self.count += 1;
        if self.count == self.hop {
            self.close();
        }
    }

    fn close(&mut self) {
        let n = self.count.max(1) as f64;
        for (powers, sum) in self.powers.iter_mut().zip(&mut self.sums) {
            let mean = *sum / n;
            powers.push(if mean.is_finite() { mean } else { 0.0 });
            *sum = 0.0;
        }
        self.count = 0;
    }

    /// Exactly `frames` entries: the last partial frame is averaged, missing ones are silent.
    fn finish(mut self, frames: usize) -> [Vec<f64>; 2] {
        if self.count > 0 {
            self.close();
        }
        for powers in &mut self.powers {
            powers.resize(frames, 0.0);
        }
        self.powers
    }
}

/// Full-band and vocal-band energy of the mix, and the energy of the stem.
pub(super) struct VocalStream {
    rate: f64,
    /// `None` when the rate is unsupported: the result is then empty.
    filters: Option<[Biquad; 4]>,
    mix: Frames,
    stem: Frames,
    mix_samples: usize,
}

impl VocalStream {
    pub(super) fn new(rate: f64) -> Self {
        let supported = rate.is_finite() && (MIN_RATE..=MAX_RATE).contains(&rate);
        let hop = if supported { hop_samples(rate) } else { 1 };
        let limit = if supported {
            capped_sample_count(rate, usize::MAX).div_ceil(hop)
        } else {
            0
        };
        Self {
            rate,
            filters: supported.then(|| band_filters(rate)),
            mix: Frames::new(hop, limit),
            stem: Frames::new(hop, limit),
            mix_samples: 0,
        }
    }

    pub(super) fn push_mix(&mut self, block: &[f32]) {
        self.mix_samples = self.mix_samples.saturating_add(block.len());
        let Some(filters) = self.filters.as_mut() else {
            return;
        };
        for &sample in block {
            let x = sanitised_sample(sample);
            let mut band = filters
                .iter_mut()
                .fold(x, |value, filter| filter.process_sample(0, value));
            if !band.is_finite() {
                filters.iter_mut().for_each(Biquad::reset);
                band = 0.0;
            }
            self.mix.push([
                f64::from(x) * f64::from(x),
                f64::from(band) * f64::from(band),
            ]);
        }
    }

    pub(super) fn push_stem(&mut self, block: &[f32]) {
        for &sample in block {
            let x = f64::from(sanitised_sample(sample));
            self.stem.push([x * x, 0.0]);
        }
    }

    /// Regions from the stem when `stem_aligned`, else from the mix band. `None` when cancelled.
    pub(super) fn finish(
        self,
        stem_aligned: bool,
        context: &dyn AnalysisContext,
    ) -> Option<VocalActivityResult> {
        if context.is_cancelled() {
            return None;
        }
        let source = if stem_aligned {
            VocalActivitySource::SeparatedVocals
        } else {
            VocalActivitySource::FullMix
        };
        let max_samples = match self.filters {
            Some(_) => capped_sample_count(self.rate, self.mix_samples),
            None => 0,
        };
        if max_samples == 0 {
            context.set_progress(1.0);
            return Some(VocalActivityResult::empty(source));
        }
        let hop = self.mix.hop;
        let frames = max_samples.div_ceil(hop);
        let [full, band] = self.mix.finish(frames);
        let (evidence, abs_floor, range_db, confidence_cap) = if stem_aligned {
            let [stem, _] = self.stem.finish(frames);
            (
                gated(&stem, &full, STEM_MIN_MIX_SHARE),
                ABS_FLOOR_POWER,
                STEM_RANGE_DB,
                STEM_CONFIDENCE_CAP,
            )
        } else {
            (
                gated(&band, &full, FALLBACK_MIN_MIX_SHARE),
                FALLBACK_ABS_FLOOR_POWER,
                FALLBACK_RANGE_DB,
                FALLBACK_CONFIDENCE_CAP,
            )
        };
        let regions = extract_regions(
            &evidence,
            hop as f64 / self.rate,
            max_samples as f64 / self.rate,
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

/// Smoothed `signal` power where the mix is present and `signal` holds at least `share` of it.
fn gated(signal: &[f64], mix: &[f64], share: f64) -> Vec<f64> {
    smooth(signal)
        .into_iter()
        .zip(smooth(mix))
        .map(|(s, m)| {
            if m > MIX_PRESENCE_FLOOR && s >= m * share {
                s
            } else {
                0.0
            }
        })
        .collect()
}
