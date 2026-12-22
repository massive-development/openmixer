//! Phrase length and offset from beat positions alone.

use super::*;

/// Equal changes at `bars` of four beats.
fn at_bars(bars: &[i64]) -> Vec<(f64, f64)> {
    bars.iter().map(|&b| (b as f64 * 4.0, 0.5)).collect()
}

fn phrase(changes: &[(f64, f64)]) -> Option<(f64, u32)> {
    estimate_phrase(changes, 4).map(|p| (p.first_beat, p.beats))
}

#[test]
fn finds_eight_bar_phrases_at_any_offset() {
    for offset in 0..8 {
        let bars = [8, 16, 32, 40, 56].map(|b| b + offset);
        assert_eq!(
            phrase(&at_bars(&bars)),
            Some((offset as f64 * 4.0, 32)),
            "offset {offset}"
        );
    }
}

#[test]
fn tells_four_and_sixteen_bars_from_eight() {
    assert_eq!(phrase(&at_bars(&[4, 12, 16, 28, 32, 44])), Some((0.0, 16)));
    assert_eq!(phrase(&at_bars(&[4, 20, 36, 52, 68, 84])), Some((16.0, 64)));
}

#[test]
fn small_changes_inside_the_phrase_do_not_hide_it() {
    let mut changes = at_bars(&[8, 16, 24, 32, 40]);
    changes.extend([(12.0 * 4.0, 0.1), (20.0 * 4.0, 0.1), (27.0 * 4.0, 0.1)]);
    assert_eq!(phrase(&changes), Some((0.0, 32)));
}

#[test]
fn a_change_a_beat_early_still_counts_for_its_bar() {
    let early: Vec<_> = at_bars(&[8, 16, 32, 40])
        .iter()
        .map(|&(beat, w)| (beat - 1.0, w))
        .collect();
    assert_eq!(phrase(&early), Some((0.0, 32)));
}

#[test]
fn counts_bars_of_three_beats() {
    let changes: Vec<_> = [10.0, 18.0, 34.0, 42.0].map(|b| (b * 3.0, 0.5)).to_vec();
    let found = estimate_phrase(&changes, 3);
    assert_eq!(found.map(|p| (p.first_beat, p.beats)), Some((6.0, 24)));
}

#[test]
fn phrases_before_the_first_downbeat_wrap_into_range() {
    assert_eq!(phrase(&at_bars(&[-5, 3, 11, 27])), Some((12.0, 32)));
}

#[test]
fn too_little_or_contradicting_evidence_is_no_phrase() {
    assert_eq!(phrase(&[]), None);
    assert_eq!(phrase(&at_bars(&[8, 16])), None, "two changes prove little");
    assert_eq!(phrase(&at_bars(&[3, 9, 14, 20, 26, 31, 37])), None);
    assert_eq!(phrase(&[(f64::NAN, 0.5), (f64::INFINITY, 0.5)]), None);
    // Halfway between bar lines says nothing about bars, however regular it is.
    assert_eq!(phrase(&at_bars(&[8, 16, 24, 32]).map_beats(2.0)), None);
}

trait MapBeats {
    fn map_beats(self, by: f64) -> Vec<(f64, f64)>;
}

impl MapBeats for Vec<(f64, f64)> {
    fn map_beats(self, by: f64) -> Vec<(f64, f64)> {
        self.into_iter().map(|(b, w)| (b + by, w)).collect()
    }
}

#[test]
fn random_bars_rarely_look_like_a_phrase() {
    let mut random = crate::test_signals::TestRandom::new(3);
    let runs = 500;
    let found = (0..runs)
        .filter(|_| {
            let bars: Vec<i64> = (0..8).map(|_| (random.next_f32() * 100.0) as i64).collect();
            phrase(&at_bars(&bars)).is_some()
        })
        .count();
    assert!(found * 20 <= runs, "{found} of {runs}");
}

#[test]
fn binomial_tail_matches_hand_values() {
    assert_eq!(chance_of(4, 0, 0.5), 1.0);
    assert!((chance_of(4, 4, 0.5) - 0.0625).abs() < 1e-12);
    assert!((chance_of(3, 2, 0.25) - 0.156_25).abs() < 1e-12);
}

#[test]
fn a_phrase_must_explain_most_of_the_change() {
    // Six of ten on one line is no accident, but four strong changes contradict it.
    let bars = [8, 16, 24, 32, 40, 48, 11, 21, 30, 45];
    assert_eq!(phrase(&at_bars(&bars)), None);
}
