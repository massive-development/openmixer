//! Phrase length and phase from where the music changes. Parts enter and leave on phrase lines, so
//! the bar lines that carry most of the change give the phrase away.
//!
//! Method: each change point votes for its nearest bar line, and a phrase is a length and an offset
//! in bars that most votes share. That dance music is written in 8-bar phrases, and that a change
//! more than 0.4 of a bar from a downbeat is no evidence, follow Vande Veire and De Bie, "From raw
//! audio to a seamless mix" (EURASIP JASMP 2018); unlike there the length is tested, not assumed,
//! with a binomial test against changes at random bars.

/// Where the phrases of a track lie on its beat grid.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PhraseEstimate {
    /// Beat on the track's grid where a phrase starts: a downbeat in `0..beats`. Phrases repeat
    /// every `beats` from here, in both directions.
    pub first_beat: f64,
    /// Beats per phrase.
    pub beats: u32,
}

/// Bars per phrase tried first: by far the most common in dance music.
const USUAL_BARS: i64 = 8;
const SHORT_BARS: i64 = 4;
const LONG_BARS: i64 = 16;
/// Changes further than this from a bar line (in bars) say nothing about bars.
const MAX_OFF_BAR: f64 = 0.4;
/// Share of the change (by strength) that must lie on the phrase lines.
const MIN_SUPPORT: f64 = 0.7;
/// Accepted chance that changes at random bars would look like the phrase.
const MAX_CHANCE: f64 = 0.02;
/// Looser for doubling a length that already passed: the shorter one holds either way.
const MAX_DOUBLING_CHANCE: f64 = 0.1;

/// The strongest change near one bar line.
#[derive(Debug, Clone, Copy)]
struct Vote {
    bar: i64,
    weight: f64,
}

/// How well one phrase length explains the votes, at its best offset.
#[derive(Debug, Clone, Copy)]
struct Fit {
    bars: i64,
    offset: i64,
    hits: usize,
    support: f64,
}

/// The phrase that `changes` (beat on the grid, strength) point to; `None` when they do not agree
/// on one or are too few to tell.
pub(crate) fn estimate_phrase(
    changes: &[(f64, f64)],
    beats_per_bar: u32,
) -> Option<PhraseEstimate> {
    let votes = votes_of(changes, f64::from(beats_per_bar.max(1)));
    let fit = pick_length(&votes)?;
    Some(PhraseEstimate {
        first_beat: (fit.offset * i64::from(beats_per_bar)) as f64,
        beats: u32::try_from(fit.bars).ok()?.checked_mul(beats_per_bar)?,
    })
}

fn pick_length(votes: &[Vote]) -> Option<Fit> {
    let usual = best_fit(votes, USUAL_BARS);
    if !is_phrase(&usual, votes.len()) {
        let short = best_fit(votes, SHORT_BARS);
        return is_phrase(&short, votes.len()).then_some(short);
    }
    let long = best_fit(votes, LONG_BARS);
    // Of the changes that fit eight bars, do too many share every second line to be luck?
    let doubles = 2.0 * chance_of(usual.hits, long.hits, 0.5) <= MAX_DOUBLING_CHANCE;
    let long_fits = long.support >= MIN_SUPPORT && doubles;
    Some(if long_fits { long } else { usual })
}

fn votes_of(changes: &[(f64, f64)], beats_per_bar: f64) -> Vec<Vote> {
    let mut votes: Vec<Vote> = Vec::new();
    for &(beat, weight) in changes {
        let position = beat / beats_per_bar;
        let bar = position.round();
        let usable = position.is_finite() && weight > 0.0;
        if !usable || (position - bar).abs() > MAX_OFF_BAR {
            continue;
        }
        let bar = bar as i64;
        // Two changes on one bar line are one event.
        match votes.iter_mut().find(|v| v.bar == bar) {
            Some(vote) => vote.weight = vote.weight.max(weight),
            None => votes.push(Vote { bar, weight }),
        }
    }
    votes
}

fn best_fit(votes: &[Vote], bars: i64) -> Fit {
    let total: f64 = votes.iter().map(|v| v.weight).sum();
    let mut best = Fit {
        bars,
        offset: 0,
        hits: 0,
        support: 0.0,
    };
    for offset in 0..bars {
        let on_line = votes.iter().filter(|v| v.bar.rem_euclid(bars) == offset);
        let (hits, weight) = on_line.fold((0, 0.0), |(n, w), v| (n + 1, w + v.weight));
        if total > 0.0 && weight / total > best.support {
            best = Fit {
                bars,
                offset,
                hits,
                support: weight / total,
            };
        }
    }
    best
}

fn is_phrase(fit: &Fit, votes: usize) -> bool {
    // Any of the offsets could have won, so the chance counts once for each.
    let chance = fit.bars as f64 * chance_of(votes, fit.hits, 1.0 / fit.bars as f64);
    fit.support >= MIN_SUPPORT && chance <= MAX_CHANCE
}

/// Chance of at least `hits` successes in `trials` with probability `p` each (binomial tail).
fn chance_of(trials: usize, hits: usize, p: f64) -> f64 {
    let mut term = (1.0 - p).powi(trials as i32);
    let mut below = 0.0;
    for k in 0..hits {
        below += term;
        term *= (trials.saturating_sub(k)) as f64 / (k + 1) as f64 * p / (1.0 - p);
    }
    // Summed from below, so rounding can go a hair past the ends.
    (1.0 - below).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests;
