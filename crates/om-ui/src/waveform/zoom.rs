//! Discrete zoom for the zoomed strip. Levels follow the track's phrase when the analysis found
//! one, else its bars when it has a grid, and fall back to fixed seconds otherwise. Pure.

//! Plans are deck-local: each deck has its own source, spans and labels. The Tauri window shares
//! one time scale across its lanes by choosing one shared plan (phrase over bars over fixed
//! seconds, first loaded deck on ties), so it never labels one deck's span with another deck's
//! phrase or bar count.

use om_engine::grid::{BeatGrid, PhraseGrid};

/// Seconds across the strip at each fallback zoom step, widest last.
pub const ZOOM_SECONDS: [f64; 4] = [4.0, 8.0, 16.0, 32.0];
/// Fallback step a deck starts at (8 s).
pub const DEFAULT_ZOOM_STEP: usize = 1;
/// Phrase counts per step: half a phrase up to eight phrases, held in step 1 by default.
const PHRASE_STEPS: [(f64, &str); 5] = [
    (0.5, "1/2 phrase"),
    (1.0, "1 phrase"),
    (2.0, "2 phrases"),
    (4.0, "4 phrases"),
    (8.0, "8 phrases"),
];
/// Bars per step when only the grid is known: 1, 2, 4, 8 and 16 bars.
const BAR_STEPS: [(f64, &str); 5] = [
    (1.0, "1 bar"),
    (2.0, "2 bars"),
    (4.0, "4 bars"),
    (8.0, "8 bars"),
    (16.0, "16 bars"),
];
/// Four bars is the default bar zoom: about 8 s around 120 BPM.
const DEFAULT_BAR_STEP: usize = 2;

/// What the zoom steps are measured in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZoomSource {
    Phrase,
    Bar,
    Seconds,
}

/// One zoom step: its span and the words that name it.
#[derive(Debug, Clone, PartialEq)]
pub struct ZoomLevel {
    pub seconds: f64,
    pub label: String,
}

/// A track's zoom steps, widest last, and the step it starts at.
#[derive(Debug, Clone, PartialEq)]
pub struct ZoomPlan {
    pub levels: Vec<ZoomLevel>,
    pub default_step: usize,
    pub source: ZoomSource,
}

impl ZoomPlan {
    /// Fixed seconds for a track with no grid or phrase.
    pub fn fallback() -> Self {
        Self {
            levels: ZOOM_SECONDS
                .iter()
                .map(|&seconds| ZoomLevel {
                    seconds,
                    label: format!("{} s", seconds as i64),
                })
                .collect(),
            default_step: DEFAULT_ZOOM_STEP,
            source: ZoomSource::Seconds,
        }
    }

    /// Phrase, bar or fixed levels from the track's grid and phrase estimate.
    pub fn for_track(
        grid: Option<&dyn BeatGrid>,
        phrase: Option<PhraseGrid>,
        sample_rate: f64,
    ) -> Self {
        if let Some(grid) = grid.filter(|_| sample_rate.is_finite() && sample_rate > 0.0) {
            if let Some(phrase) = phrase.filter(PhraseGrid::is_usable) {
                let every = f64::from(phrase.beats);
                if let Some(seconds) = span_seconds(grid, phrase.first_beat, every, sample_rate) {
                    return Self::scaled(ZoomSource::Phrase, &PHRASE_STEPS, seconds, 1);
                }
            }
            let per_bar = f64::from(grid.beats_per_bar().max(1));
            if let Some(seconds) = span_seconds(grid, 0.0, per_bar, sample_rate) {
                return Self::scaled(ZoomSource::Bar, &BAR_STEPS, seconds, DEFAULT_BAR_STEP);
            }
        }
        Self::fallback()
    }

    fn scaled(
        source: ZoomSource,
        steps: &[(f64, &'static str)],
        unit_seconds: f64,
        default_step: usize,
    ) -> Self {
        Self {
            levels: steps
                .iter()
                .map(|&(factor, label)| ZoomLevel {
                    seconds: unit_seconds * factor,
                    label: label.to_owned(),
                })
                .collect(),
            default_step,
            source,
        }
    }

    /// Clamps a step index into the plan's levels.
    pub fn clamp_step(&self, step: usize) -> usize {
        step.min(self.levels.len().saturating_sub(1))
    }

    /// The step one wheel notch away: down (`delta_y > 0`) zooms in, up zooms out.
    pub fn step_after_wheel(&self, step: usize, delta_y: f32) -> usize {
        let step = self.clamp_step(step);
        if delta_y > 0.0 {
            step.saturating_sub(1)
        } else if delta_y < 0.0 {
            self.clamp_step(step + 1)
        } else {
            step
        }
    }

    /// Seconds of track across the strip at `step`.
    pub fn seconds_at(&self, step: usize) -> f64 {
        self.levels[self.clamp_step(step)].seconds
    }

    /// The words for `step`'s width.
    pub fn label_at(&self, step: usize) -> &str {
        &self.levels[self.clamp_step(step)].label
    }

    /// The step whose span is closest to `seconds`.
    pub fn nearest_step(&self, seconds: f64) -> usize {
        self.levels
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| {
                (a.seconds - seconds)
                    .abs()
                    .total_cmp(&(b.seconds - seconds).abs())
            })
            .map_or(0, |(step, _)| step)
    }
}

/// Seconds spanned by `beats` beats from `first_beat`, when the grid and rate are usable.
fn span_seconds(grid: &dyn BeatGrid, first_beat: f64, beats: f64, sample_rate: f64) -> Option<f64> {
    let frames = grid.frame_at_beat(first_beat + beats) - grid.frame_at_beat(first_beat);
    let seconds = frames as f64 / sample_rate;
    (frames > 0 && seconds.is_finite() && seconds > 0.0).then_some(seconds)
}

/// Clamps a step index into [`ZOOM_SECONDS`].
pub fn clamp_step(step: usize) -> usize {
    ZoomPlan::fallback().clamp_step(step)
}

/// The fallback step one wheel notch away: scrolling down (`delta_y > 0`) zooms in (fewer
/// seconds), up zooms out. Stays put at either end.
pub fn step_after_wheel(step: usize, delta_y: f32) -> usize {
    ZoomPlan::fallback().step_after_wheel(step, delta_y)
}

/// Seconds of track across the strip at `step` on the fallback scale.
pub fn seconds_at(step: usize) -> f64 {
    ZoomPlan::fallback().seconds_at(step)
}

/// Frames per pixel that fit `seconds` of audio at `sample_rate` into `width_px`. Zero width or
/// rate gives 1 so a caller never divides by zero.
pub fn frames_per_pixel(seconds: f64, sample_rate: f64, width_px: f64) -> f64 {
    if width_px > 0.0 && sample_rate > 0.0 {
        seconds * sample_rate / width_px
    } else {
        1.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use om_engine::grid::FixedTempoGrid;

    fn grid(bpm: f64) -> FixedTempoGrid {
        FixedTempoGrid::new(bpm, 44_100.0, 0)
    }

    #[test]
    fn four_steps_double_each_time() {
        assert_eq!(ZOOM_SECONDS, [4.0, 8.0, 16.0, 32.0]);
        assert_eq!(seconds_at(DEFAULT_ZOOM_STEP), 8.0);
        assert_eq!(seconds_at(99), 32.0, "out of range clamps");
        let plan = ZoomPlan::fallback();
        assert_eq!(plan.source, ZoomSource::Seconds);
        assert_eq!(plan.label_at(1), "8 s");
    }

    #[test]
    fn phrase_levels_follow_the_phrase_length() {
        // 128 BPM and an 8-bar phrase (32 beats): one phrase is 15 s.
        let plan = ZoomPlan::for_track(
            Some(&grid(128.0)),
            Some(PhraseGrid {
                first_beat: 0.0,
                beats: 32,
            }),
            44_100.0,
        );
        assert_eq!(plan.source, ZoomSource::Phrase);
        assert_eq!(plan.default_step, 1);
        let seconds: Vec<f64> = plan.levels.iter().map(|l| l.seconds).collect();
        assert_eq!(seconds, [7.5, 15.0, 30.0, 60.0, 120.0]);
        assert_eq!(plan.label_at(0), "1/2 phrase");
        assert_eq!(plan.label_at(1), "1 phrase");
        assert_eq!(plan.label_at(4), "8 phrases");
        assert_eq!(plan.seconds_at(99), 120.0);
    }

    #[test]
    fn a_four_bar_phrase_uses_its_own_length() {
        let plan = ZoomPlan::for_track(
            Some(&grid(120.0)),
            Some(PhraseGrid {
                first_beat: 4.0,
                beats: 16,
            }),
            44_100.0,
        );
        // 120 BPM: 16 beats = 8 s; the levels are 0.5, 1, 2, 4 and 8 phrases.
        assert_eq!(plan.seconds_at(1), 8.0);
        assert_eq!(plan.nearest_step(31.0), 3, "4 phrases = 32 s");
    }

    #[test]
    fn without_a_phrase_the_bars_set_the_levels() {
        // 128 BPM: one bar is 1.875 s; the default is four bars, close to the old 8 s.
        let plan = ZoomPlan::for_track(Some(&grid(128.0)), None, 44_100.0);
        assert_eq!(plan.source, ZoomSource::Bar);
        assert_eq!(plan.default_step, 2);
        assert!((plan.seconds_at(0) - 1.875).abs() < 1e-3);
        assert!((plan.seconds_at(2) - 7.5).abs() < 1e-3);
        assert_eq!(plan.label_at(2), "4 bars");
    }

    #[test]
    fn an_unknown_or_zero_grid_falls_back_to_fixed_seconds() {
        let grid = grid(128.0);
        for plan in [
            ZoomPlan::for_track(None, None, 44_100.0),
            ZoomPlan::for_track(Some(&grid), None, 0.0),
        ] {
            assert_eq!(plan.source, ZoomSource::Seconds);
            assert_eq!(plan.seconds_at(plan.default_step), 8.0);
        }
        let unused = ZoomPlan::for_track(
            Some(&grid),
            Some(PhraseGrid {
                first_beat: 0.0,
                beats: 0,
            }),
            44_100.0,
        );
        assert_eq!(
            unused.source,
            ZoomSource::Bar,
            "an unusable phrase falls to bars"
        );
    }

    #[test]
    fn wheel_steps_one_notch_and_stops_at_the_ends() {
        assert_eq!(step_after_wheel(1, 1.0), 0, "down zooms in");
        assert_eq!(step_after_wheel(0, 1.0), 0);
        assert_eq!(step_after_wheel(1, -1.0), 2, "up zooms out");
        assert_eq!(step_after_wheel(3, -1.0), 3);
        assert_eq!(step_after_wheel(2, 0.0), 2);
        let plan = ZoomPlan::for_track(
            Some(&grid(128.0)),
            Some(PhraseGrid {
                first_beat: 0.0,
                beats: 32,
            }),
            44_100.0,
        );
        assert_eq!(plan.step_after_wheel(0, -1.0), 1);
        assert_eq!(plan.step_after_wheel(4, -1.0), 4, "already widest");
    }

    #[test]
    fn the_same_step_spans_the_same_time_at_any_width() {
        // 8 s at 44.1 kHz over 1000 px is 352.8 frames per pixel.
        assert!((frames_per_pixel(8.0, 44_100.0, 1000.0) - 352.8).abs() < 1e-9);
        let wide = frames_per_pixel(8.0, 44_100.0, 2000.0);
        assert!((wide * 2000.0 - 8.0 * 44_100.0).abs() < 1e-6);
        assert_eq!(frames_per_pixel(8.0, 44_100.0, 0.0), 1.0);
        assert_eq!(frames_per_pixel(8.0, 0.0, 100.0), 1.0);
    }
}
