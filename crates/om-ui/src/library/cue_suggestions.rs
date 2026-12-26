//! Suggested cues at vocal entries (#316): derived from the vocal-activity result, never stored
//! until the user accepts one. Pure; [`super::TrackLoader`] applies the answers.

use om_analysis::{VocalActivityResult, VocalActivitySource};
use om_engine::grid::BeatGrid;

/// Regions below this are not trusted; the same bar Automix uses for vocal overlap.
const MIN_CONFIDENCE: f64 = 0.5;
/// A vocal that returns sooner than this is the same phrase, not a new entry.
const MIN_GAP_SECONDS: f64 = 4.0;
/// Shorter phrases (shouts, separation blips) are not worth a pad.
const MIN_PHRASE_SECONDS: f64 = 2.0;
/// The first entries of a track; more would crowd out the DJ's own pads.
pub const MAX_SUGGESTIONS: usize = 4;
/// An entry this close before a beat (in beats) belongs to that beat.
const EARLY_BEATS: f64 = 0.25;
/// Without a grid, a cue this close to an existing one covers the same spot.
const SAME_SPOT_SECONDS: f64 = 1.0;

/// The label an accepted suggestion is saved with.
pub const SUGGESTED_CUE_LABEL: &str = "Vocal";

/// What the suggestions of one loaded track are made from.
pub struct SuggestionInput<'a> {
    pub vocal: &'a VocalActivityResult,
    pub sample_rate: f64,
    pub num_frames: i64,
    pub grid: Option<&'a dyn BeatGrid>,
    /// Positions already covered: cues the track has, and suggestions turned down.
    pub taken: &'a [i64],
}

/// Cue positions (source frames, ascending) at the track's vocal entries. Only separated-stem
/// results count: a full-mix estimate mistakes instruments for singing.
pub fn suggest_vocal_cues(input: &SuggestionInput<'_>) -> Vec<i64> {
    let rate = input.sample_rate;
    if input.vocal.source != VocalActivitySource::SeparatedVocals
        || !rate.is_finite()
        || rate <= 0.0
    {
        return Vec::new();
    }
    let near = same_spot_frames(input.grid, rate);
    entries(input.vocal)
        .into_iter()
        .take(MAX_SUGGESTIONS)
        .map(|seconds| snap(input.grid, (seconds * rate).round() as i64))
        .filter(|&frame| (0..input.num_frames).contains(&frame))
        .filter(|&frame| !input.taken.iter().any(|&t| t.abs_diff(frame) <= near))
        .collect()
}

/// Start times of the vocal phrases: confident regions joined across short gaps.
fn entries(vocal: &VocalActivityResult) -> Vec<f64> {
    let mut phrases: Vec<(f64, f64)> = Vec::new();
    for region in vocal
        .regions
        .iter()
        .filter(|r| r.confidence >= MIN_CONFIDENCE)
    {
        match phrases.last_mut() {
            Some((_, end)) if region.start_seconds - *end < MIN_GAP_SECONDS => {
                *end = end.max(region.end_seconds);
            }
            _ => phrases.push((region.start_seconds, region.end_seconds)),
        }
    }
    phrases
        .into_iter()
        .filter(|(start, end)| end - start >= MIN_PHRASE_SECONDS)
        .map(|(start, _)| start)
        .collect()
}

/// The beat at or before the entry, so the cue never starts inside the first word.
fn snap(grid: Option<&dyn BeatGrid>, frame: i64) -> i64 {
    grid.map_or(frame, |g| {
        let beat = (g.beat_at_frame(frame) + EARLY_BEATS).floor();
        g.frame_at_beat(beat).max(0)
    })
}

/// How close two positions are to count as one: a beat, else a fixed time.
fn same_spot_frames(grid: Option<&dyn BeatGrid>, rate: f64) -> u64 {
    let seconds = grid
        .map(|g| 60.0 / g.bpm())
        .filter(|s| s.is_finite() && *s > 0.0)
        .unwrap_or(SAME_SPOT_SECONDS);
    (seconds * rate) as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use om_analysis::VocalRegion;
    use om_engine::grid::FixedTempoGrid;

    const RATE: f64 = 1_000.0;

    fn vocal(source: VocalActivitySource, regions: &[(f64, f64, f64)]) -> VocalActivityResult {
        VocalActivityResult {
            source,
            regions: regions
                .iter()
                .map(|&(start_seconds, end_seconds, confidence)| VocalRegion {
                    start_seconds,
                    end_seconds,
                    confidence,
                })
                .collect(),
            stem_id: None,
        }
    }

    fn suggest(
        vocal: &VocalActivityResult,
        grid: Option<&dyn BeatGrid>,
        taken: &[i64],
    ) -> Vec<i64> {
        suggest_vocal_cues(&SuggestionInput {
            vocal,
            sample_rate: RATE,
            num_frames: 600_000,
            grid,
            taken,
        })
    }

    fn stem(regions: &[(f64, f64, f64)]) -> VocalActivityResult {
        vocal(VocalActivitySource::SeparatedVocals, regions)
    }

    #[test]
    fn entries_join_short_gaps_and_skip_blips_and_weak_regions() {
        let v = stem(&[
            (10.0, 14.0, 0.9),
            (15.0, 20.0, 0.9), // same phrase
            (40.0, 40.5, 0.9), // blip
            (60.0, 70.0, 0.4), // not trusted
            (80.0, 90.0, 0.8),
        ]);
        assert_eq!(suggest(&v, None, &[]), vec![10_000, 80_000]);
    }

    #[test]
    fn a_full_mix_estimate_suggests_nothing() {
        let v = vocal(VocalActivitySource::FullMix, &[(10.0, 20.0, 0.65)]);
        assert!(suggest(&v, None, &[]).is_empty());
    }

    #[test]
    fn entries_snap_to_the_beat_at_or_just_after_them() {
        // 120 bpm: a beat every 500 frames from 0.
        let grid = FixedTempoGrid::new(120.0, RATE, 0);
        let early = stem(&[(10.45, 20.0, 0.9)]);
        assert_eq!(suggest(&early, Some(&grid), &[]), vec![10_500]);
        let late = stem(&[(10.3, 20.0, 0.9)]);
        assert_eq!(suggest(&late, Some(&grid), &[]), vec![10_000]);
    }

    #[test]
    fn taken_positions_hide_their_suggestion_without_promoting_a_later_one() {
        let regions: Vec<_> = (0..6)
            .map(|i| (f64::from(i) * 30.0, f64::from(i) * 30.0 + 8.0, 0.9))
            .collect();
        let v = stem(&regions);
        assert_eq!(suggest(&v, None, &[]), vec![0, 30_000, 60_000, 90_000]);
        assert_eq!(suggest(&v, None, &[30_900]), vec![0, 60_000, 90_000]);
    }

    #[test]
    fn bad_rates_and_positions_past_the_end_give_nothing() {
        let v = stem(&[(700.0, 720.0, 0.9)]);
        assert!(suggest(&v, None, &[]).is_empty());
        let input = SuggestionInput {
            vocal: &v,
            sample_rate: f64::NAN,
            num_frames: 1_000_000,
            grid: None,
            taken: &[],
        };
        assert!(suggest_vocal_cues(&input).is_empty());
    }
}
