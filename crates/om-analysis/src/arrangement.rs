//! Puts a track's sections on its bars and phrases: [`arrange`] is a pure function of the cached
//! structure and the beat grid.
//!
//! Alignment lives here and not in the "structure" analyser because the analyser sees only the
//! audio, while the grid comes from another analyser and can be corrected later. The cache keeps
//! the unaligned sections, and every reader aligns them to the grid it has now, so there is no
//! aligned copy that a corrected grid could leave stale.

use crate::phrase::{estimate_phrase, PhraseEstimate};
use crate::{ChangePoint, Section, StructureResult};
use om_engine::grid::BeatGrid;

/// How far (in bars) a boundary may leave its nearest bar line to reach a phrase line. One bar
/// covers what puts a change next to the phrase line without being elsewhere: a fill, a pickup or a
/// bar of silence before the drop. Further away the music itself says the phrase is broken.
const MAX_PHRASE_PULL_BARS: f64 = 1.0;
/// A section boundary is known to half a second; the change point behind it is known better. This
/// is that half second plus most of a beat.
const CHANGE_REACH_SECONDS: f64 = 1.0;

/// The sections of a track on its current grid.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Arrangement {
    /// Ordered and contiguous. The first start and the last end are the track's, never moved.
    pub sections: Vec<Section>,
    pub mix_in_seconds: f64,
    pub mix_out_seconds: f64,
    /// `None` without a usable grid, or when the music does not show its phrases.
    pub phrase: Option<PhraseEstimate>,
}

/// Aligns `structure` to `grid`, whose frames are at `sample_rate`. Boundaries go to the nearest bar
/// line, or to a phrase line at most one bar further. Without a usable grid the sections come back
/// as analysed.
pub fn arrange(
    structure: &StructureResult,
    grid: Option<&dyn BeatGrid>,
    sample_rate: f64,
) -> Arrangement {
    let bars = grid.and_then(|g| Bars::new(g, sample_rate));
    match bars.filter(|_| is_ordered(&structure.sections)) {
        Some(bars) => arrange_on(structure, &bars),
        None => Arrangement {
            sections: structure.sections.clone(),
            mix_in_seconds: structure.mix_in_seconds,
            mix_out_seconds: structure.mix_out_seconds,
            phrase: None,
        },
    }
}

fn arrange_on(structure: &StructureResult, bars: &Bars) -> Arrangement {
    let phrase = phrase_on(structure, bars);
    let cuts = align_cuts(structure, bars, phrase.as_ref());
    let moved = |seconds: f64| {
        let at = structure
            .sections
            .iter()
            .position(|s| s.start_seconds == seconds);
        at.map_or(seconds, |i| cuts[i])
    };
    Arrangement {
        sections: sections_between(structure, &cuts),
        // The mix points are section boundaries, so they move with them.
        mix_in_seconds: moved(structure.mix_in_seconds),
        mix_out_seconds: moved(structure.mix_out_seconds),
        phrase,
    }
}

/// Times to and from beats on a grid that is known to be usable.
struct Bars<'a> {
    grid: &'a dyn BeatGrid,
    sample_rate: f64,
    beats_per_bar: u32,
}

impl<'a> Bars<'a> {
    fn new(grid: &'a dyn BeatGrid, sample_rate: f64) -> Option<Self> {
        let beats_per_bar = u32::try_from(grid.beats_per_bar()).ok()?;
        let usable = grid.bpm().is_finite()
            && grid.bpm() > 0.0
            && beats_per_bar > 0
            && sample_rate.is_finite()
            && sample_rate > 0.0;
        usable.then_some(Self {
            grid,
            sample_rate,
            beats_per_bar,
        })
    }

    fn beat_at(&self, seconds: f64) -> f64 {
        let frame = (seconds * self.sample_rate).round() as i64;
        self.grid.beat_at_frame(frame)
    }

    fn seconds_at(&self, beat: f64) -> f64 {
        self.grid.frame_at_beat(beat) as f64 / self.sample_rate
    }

    fn nearest_bar(&self, seconds: f64) -> f64 {
        nearest_line(self.beat_at(seconds), 0.0, f64::from(self.beats_per_bar))
    }
}

/// The line nearest `beat` among `first`, `first + every`, and so on in both directions.
fn nearest_line(beat: f64, first: f64, every: f64) -> f64 {
    first + ((beat - first) / every).round() * every
}

/// Every section starts after the one before it and is not empty.
fn is_ordered(sections: &[Section]) -> bool {
    sections.iter().all(|s| s.start_seconds < s.end_seconds)
        && sections
            .windows(2)
            .all(|w| w[0].start_seconds < w[1].start_seconds)
}

fn phrase_on(structure: &StructureResult, bars: &Bars) -> Option<PhraseEstimate> {
    let votes: Vec<(f64, f64)> = evidence(structure)
        .iter()
        .map(|c| (bars.beat_at(c.seconds), c.strength))
        .collect();
    estimate_phrase(&votes, bars.beats_per_bar)
}

/// The change points, or the section boundaries for a payload from before change points were kept.
fn evidence(structure: &StructureResult) -> Vec<ChangePoint> {
    if !structure.changes.is_empty() {
        return structure.changes.clone();
    }
    structure
        .sections
        .windows(2)
        .map(|w| ChangePoint {
            seconds: w[1].start_seconds,
            strength: f64::from((w[1].energy - w[0].energy).abs()),
        })
        .collect()
}

/// The new start of each section. The first one stays where it is.
fn align_cuts(
    structure: &StructureResult,
    bars: &Bars,
    phrase: Option<&PhraseEstimate>,
) -> Vec<f64> {
    let sections = &structure.sections;
    let mut cuts: Vec<f64> = Vec::with_capacity(sections.len());
    for (i, section) in sections.iter().enumerate() {
        let raw = section.start_seconds;
        let Some(&previous) = cuts.last() else {
            cuts.push(raw);
            continue;
        };
        // Below the next unaligned start, so that start always remains a valid fallback.
        let limit = sections
            .get(i + 1)
            .map_or(section.end_seconds, |next| next.start_seconds);
        let aligned = candidates(change_near(raw, &structure.changes), bars, phrase)
            .into_iter()
            .flatten()
            .find(|&t| t > previous && t < limit);
        cuts.push(aligned.unwrap_or(raw));
    }
    cuts
}

/// The change point behind a boundary, or the boundary itself when none is near.
fn change_near(seconds: f64, changes: &[ChangePoint]) -> f64 {
    changes
        .iter()
        .map(|c| c.seconds)
        .filter(|t| (t - seconds).abs() <= CHANGE_REACH_SECONDS)
        .min_by(|a, b| (a - seconds).abs().total_cmp(&(b - seconds).abs()))
        .unwrap_or(seconds)
}

/// Where a boundary at `seconds` may go, best first: a phrase line within reach, then the bar line.
fn candidates(seconds: f64, bars: &Bars, phrase: Option<&PhraseEstimate>) -> [Option<f64>; 2] {
    let bar = bars.nearest_bar(seconds);
    let reach = MAX_PHRASE_PULL_BARS * f64::from(bars.beats_per_bar);
    let line = phrase
        .map(|p| nearest_line(bar, p.first_beat, f64::from(p.beats)))
        .filter(|line| (line - bar).abs() <= reach);
    [line.map(|b| bars.seconds_at(b)), Some(bars.seconds_at(bar))]
}

/// The sections cut at `cuts`, with their energy read again over their new extent.
fn sections_between(structure: &StructureResult, cuts: &[f64]) -> Vec<Section> {
    let ends = cuts.iter().skip(1).copied().map(Some).chain([None]);
    structure
        .sections
        .iter()
        .zip(cuts)
        .zip(ends)
        .map(|((section, &start), end)| {
            let mut moved = Section {
                start_seconds: start,
                end_seconds: end.unwrap_or(section.end_seconds),
                ..section.clone()
            };
            if let Some(energy) = structure.energy.mean_over(&moved) {
                moved.energy = energy;
            }
            moved
        })
        .collect()
}

#[cfg(test)]
mod tests;
