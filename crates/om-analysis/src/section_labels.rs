//! Names sections from what a listener hears: how loud they are, whether the bass plays, whether
//! they build up, and what stands next to them.
//!
//! The rules follow the usual description of dance-music form: a drop is where the bass line comes
//! back after a build-up or a breakdown (Yadati, Larson, Liem and Hanjalic, "Detecting drops in
//! electronic dance music", ISMIR 2014), and level, bass and onset density are common features of
//! the structure-analysis literature (surveyed by Paulus, Mueller and Klapuri, "Audio-based music
//! structure analysis", ISMIR 2010). They are rules, not a trained model.
//!
//! The "core" is the loud part with its bass. Before the first core section is the intro, after the
//! last one the outro, and quieter or bassless material between is a breakdown, or a build when it
//! rises into the next core section.

use crate::band_level::{mean_level, RANGE_DB};
use crate::segmenter::{EnergyCurve, Section};

pub(crate) const INTRO: &str = "intro";
pub(crate) const BUILD: &str = "build";
pub(crate) const DROP: &str = "drop";
pub(crate) const MAIN: &str = "main";
pub(crate) const BREAKDOWN: &str = "breakdown";
pub(crate) const OUTRO: &str = "outro";

/// Bass this far under the track's usual bass counts as gone: 10 dB, more than a mix balances away.
const BASS_GONE: f64 = 10.0 / RANGE_DB;
/// A rise of 5 dB from start to end; a held pad or a steady beat moves less.
const BUILD_RISE: f64 = 5.0 / RANGE_DB;
/// A drum roll at least gains half again as many onsets in its second half...
const ROLL_RATIO: f64 = 1.5;
/// ...and this many per second, so that two stray hits against one are no roll.
const ROLL_GAIN_PER_SECOND: f64 = 2.0;
/// A drop is a step of at least 8 dB in level or in bass; less is the same music going on.
const DROP_STEP: f64 = 8.0 / RANGE_DB;
/// Under 3 dB in level and in bass, two loud sections are the same music.
const SAME_STEP: f64 = 3.0 / RANGE_DB;
/// Blocks left out at each end of a section, where a neighbour may leak in.
const EDGE_BLOCKS: usize = 1;

/// What the labels are read from. `low` has the hop and the scale of `energy`.
pub(crate) struct LabelInputs<'a> {
    pub energy: &'a EnergyCurve,
    pub low: &'a EnergyCurve,
    pub onset_seconds: &'a [f64],
    /// Sections this close to the loudest one are loud.
    pub main_within_db: f64,
}

#[derive(Debug, Clone, Copy)]
struct Features {
    energy: f64,
    low: f64,
    core: bool,
    rising: bool,
}

/// Joins neighbours that are one section to a listener: the halves of a long ramp, and loud
/// sections with no real step between them.
pub(crate) fn merge_alike(sections: &mut Vec<Section>, energy: &EnergyCurve, low: &EnergyCurve) {
    sections.dedup_by(|next, kept| {
        let ramp = next.label == BUILD && kept.label == BUILD;
        let same_music = next.label == MAIN
            && (kept.label == MAIN || kept.label == DROP)
            && [energy, low]
                .iter()
                .all(|c| step_between(kept, next, c) < SAME_STEP);
        if ramp || same_music {
            kept.end_seconds = next.end_seconds;
            kept.energy = energy.mean_over(kept).unwrap_or(kept.energy);
        }
        ramp || same_music
    });
}

/// Step in the level of the mean power, which sparse kicks do not sway as they do a mean of levels.
fn step_between(a: &Section, b: &Section, curve: &EnergyCurve) -> f64 {
    (mean_level(curve.blocks(a)) - mean_level(curve.blocks(b))).abs()
}

/// Fills in the label of every section. One section alone is always `main`.
pub(crate) fn label_sections(sections: &mut [Section], inputs: &LabelInputs) {
    let features = describe(sections, inputs);
    for (i, section) in sections.iter_mut().enumerate() {
        section.label = label_at(&features, i).to_owned();
    }
}

fn describe(sections: &[Section], inputs: &LabelInputs) -> Vec<Features> {
    let loudest = sections.iter().fold(0.0f32, |acc, s| acc.max(s.energy));
    let loud_from = f64::from(loudest) - inputs.main_within_db / RANGE_DB;
    let is_loud = |s: &Section| f64::from(s.energy) >= loud_from;
    let bass_from = usual_bass(sections.iter().filter(|s| is_loud(s)), inputs.low) - BASS_GONE;
    sections
        .iter()
        .map(|s| {
            let low = mean_level(inputs.low.blocks(s));
            Features {
                energy: f64::from(s.energy),
                low,
                core: is_loud(s) && low >= bass_from,
                rising: level_rise(inputs.energy.blocks(s)) >= BUILD_RISE
                    || is_roll(s, inputs.onset_seconds),
            }
        })
        .collect()
}

/// Median bass over the loud sections, each counted for its length. The median, so one short heavy
/// part does not turn the rest of the track into breakdowns; a track with no bass at all then has
/// all of its "usual" bass.
fn usual_bass<'a>(loud: impl Iterator<Item = &'a Section>, low: &EnergyCurve) -> f64 {
    let mut values: Vec<f64> = loud
        .map(|s| low.blocks(s))
        .flat_map(|blocks| std::iter::repeat_n(mean_level(blocks), blocks.len()))
        .collect();
    values.sort_unstable_by(f64::total_cmp);
    values.get(values.len() / 2).copied().unwrap_or(0.0)
}

fn mean_of(values: &[f32]) -> f64 {
    values.iter().map(|&v| f64::from(v)).sum::<f64>() / values.len().max(1) as f64
}

/// Rise of the least-squares line through the section, from its first to its last block.
fn level_rise(blocks: &[f32]) -> f64 {
    let inner = blocks
        .get(EDGE_BLOCKS..blocks.len().saturating_sub(EDGE_BLOCKS))
        .unwrap_or_default();
    if inner.len() < 2 {
        return 0.0;
    }
    let (middle, mean) = ((inner.len() - 1) as f64 / 2.0, mean_of(inner));
    let (mut xy, mut xx) = (0.0, 0.0);
    for (i, &v) in inner.iter().enumerate() {
        let x = i as f64 - middle;
        xy += x * (f64::from(v) - mean);
        xx += x * x;
    }
    xy / xx * (inner.len() - 1) as f64
}

/// Whether onsets get clearly denser in the second half of the section.
fn is_roll(section: &Section, onsets: &[f64]) -> bool {
    let half = (section.end_seconds - section.start_seconds) / 2.0;
    if half <= 0.0 {
        return false;
    }
    let middle = section.start_seconds + half;
    let density = |from: f64, to: f64| {
        let count = onsets.partition_point(|&t| t < to) - onsets.partition_point(|&t| t < from);
        count as f64 / half
    };
    let first = density(section.start_seconds, middle);
    let second = density(middle, section.end_seconds);
    second >= first * ROLL_RATIO && second - first >= ROLL_GAIN_PER_SECOND
}

fn label_at(all: &[Features], i: usize) -> &'static str {
    let (Some(first), Some(last)) = (
        all.iter().position(|f| f.core),
        all.iter().rposition(|f| f.core),
    ) else {
        return MAIN;
    };
    if all[i].core {
        return core_label(all, i);
    }
    match () {
        () if is_build(all, i) => BUILD,
        () if i < first => INTRO,
        () if i > last => OUTRO,
        () => BREAKDOWN,
    }
}

/// Rising without a break until a core section starts. The first section is an intro even so.
fn is_build(all: &[Features], i: usize) -> bool {
    let rises = all[i..].iter().take_while(|f| f.rising && !f.core).count();
    i > 0 && rises > 0 && all.get(i + rises).is_some_and(|next| next.core)
}

/// A core section is a drop when the music steps up into it from a build or a breakdown. Coming
/// straight out of the intro, or following another core section, it is `main`.
fn core_label(all: &[Features], i: usize) -> &'static str {
    let Some(before) = i.checked_sub(1).filter(|&b| !all[b].core) else {
        return MAIN;
    };
    let step = (all[i].energy - all[before].energy).max(all[i].low - all[before].low);
    if matches!(label_at(all, before), BUILD | BREAKDOWN) && step >= DROP_STEP {
        DROP
    } else {
        MAIN
    }
}

#[cfg(test)]
mod tests;
