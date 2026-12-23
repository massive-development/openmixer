//! Where two decks line up. Everything is counted in follower beats: with a half or double tempo
//! match one follower beat spans two leader beats, or half of one, so the leader's position and its
//! units are scaled by the match first and only then compared.

use super::settings::SyncMode;
use crate::grid::{BeatGrid, PhraseGrid};
use om_core::TempoMatch;

/// The lengths of one deck's units, in its own beats.
#[derive(Debug, Clone, Copy)]
pub(super) struct Units {
    beats_per_bar: f64,
    phrase: Option<PhraseGrid>,
}

impl Units {
    pub fn new(grid: &dyn BeatGrid, phrase: Option<PhraseGrid>) -> Self {
        Self {
            beats_per_bar: f64::from(grid.beats_per_bar().max(1)),
            phrase: phrase.filter(PhraseGrid::is_usable),
        }
    }
}

/// The lock a follower is steered to.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PhaseLock {
    /// What the lock compares: the asked mode, or the nearest one the decks can do.
    pub mode: SyncMode,
    /// The two decks line up every `unit` follower beats.
    pub unit: f64,
    /// What a playing deck is steered by: the unit, but the bar under a phrase lock.
    steer_unit: f64,
    /// The beat each deck counts its units from, on its own grid.
    leader_origin: f64,
    follower_origin: f64,
    factor: f64,
}

impl PhaseLock {
    /// How far the follower is behind (positive) or ahead of the leader, in follower beats.
    pub fn error(&self, leader_beat: f64, follower_beat: f64) -> f64 {
        let leader = (leader_beat - self.leader_origin) * self.factor;
        let follower = follower_beat - self.follower_origin;
        wrap_half((leader - follower) / self.unit) * self.unit
    }

    /// The part of `error` closed by the temporary rate correction. In phrase lock a whole-bar
    /// difference is closed by a one-step playhead move, so only the part inside the bar is steered.
    pub fn steerable(&self, error: f64) -> f64 {
        wrap_half(error / self.steer_unit) * self.steer_unit
    }
}

/// The lock for `mode`; `None` when only the tempo is matched. A phrase needs one on both decks and
/// falls back to the bar; units that never line up (3/4 against 4/4) fall back to the beat.
pub(super) fn lock(
    mode: SyncMode,
    tempo: TempoMatch,
    leader: Units,
    follower: Units,
) -> Option<PhaseLock> {
    match mode {
        SyncMode::Tempo => None,
        SyncMode::Beat => Some(beat_lock(tempo)),
        SyncMode::Bar => bar_lock(tempo, leader, follower),
        SyncMode::Phrase => {
            phrase_lock(tempo, leader, follower).or_else(|| bar_lock(tempo, leader, follower))
        }
    }
}

fn beat_lock(tempo: TempoMatch) -> PhaseLock {
    // Every beat of the slower deck is on one of the faster deck's.
    let unit = tempo.factor().min(1.0);
    PhaseLock {
        mode: SyncMode::Beat,
        unit,
        steer_unit: unit,
        leader_origin: 0.0,
        follower_origin: 0.0,
        factor: tempo.factor(),
    }
}

fn bar_lock(tempo: TempoMatch, leader: Units, follower: Units) -> Option<PhaseLock> {
    let beat = beat_lock(tempo);
    let unit = common_unit(leader.beats_per_bar * beat.factor, follower.beats_per_bar);
    Some(unit.map_or(beat, |unit| PhaseLock {
        mode: SyncMode::Bar,
        unit,
        steer_unit: unit,
        ..beat
    }))
}

fn phrase_lock(tempo: TempoMatch, leader: Units, follower: Units) -> Option<PhaseLock> {
    let (l, f) = (leader.phrase?, follower.phrase?);
    let factor = tempo.factor();
    Some(PhaseLock {
        mode: SyncMode::Phrase,
        unit: common_unit(f64::from(l.beats) * factor, f64::from(f.beats))?,
        steer_unit: bar_lock(tempo, leader, follower)?.unit,
        leader_origin: l.first_beat,
        follower_origin: f.first_beat,
        factor,
    })
}

/// The shorter of two units when the longer is a whole number of them, so every start of the longer
/// one is a start of the shorter one too. `None` when they drift past each other.
fn common_unit(a: f64, b: f64) -> Option<f64> {
    let (short, long) = (a.min(b), a.max(b));
    let ratio = long / short;
    ((ratio - ratio.round()).abs() < 1e-9).then_some(short)
}

/// Wraps to [-0.5, 0.5).
fn wrap_half(x: f64) -> f64 {
    x - (x + 0.5).floor()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn units(beats_per_bar: f64, phrase: Option<(f64, u32)>) -> Units {
        Units {
            beats_per_bar,
            phrase: phrase.map(|(first_beat, beats)| PhraseGrid { first_beat, beats }),
        }
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn tempo_only_has_no_lock() {
        let u = units(4.0, Some((0.0, 32)));
        assert_eq!(lock(SyncMode::Tempo, TempoMatch::Same, u, u), None);
    }

    #[test]
    fn a_half_tempo_follower_takes_two_leader_beats_per_beat() {
        let u = units(4.0, None);
        let beat = lock(SyncMode::Beat, TempoMatch::Half, u, u).expect("lock");
        assert!(close(beat.error(6.0, 3.0), 0.0));
        assert!(close(beat.error(7.0, 3.0), 0.0), "any leader beat will do");
        assert!(close(beat.error(6.5, 3.0), -0.25) || close(beat.error(6.5, 3.0), 0.25));
        let bar = lock(SyncMode::Bar, TempoMatch::Half, u, u).expect("lock");
        assert_eq!(bar.unit, 2.0, "one leader bar is two follower beats");
        assert!(close(bar.error(4.0, 0.0), 0.0));
        assert!(close(bar.error(5.0, 0.0), 0.5));
    }

    #[test]
    fn a_double_tempo_follower_takes_half_a_leader_beat_per_beat() {
        let u = units(4.0, None);
        let beat = lock(SyncMode::Beat, TempoMatch::Double, u, u).expect("lock");
        assert!(close(beat.error(1.5, 3.0), 0.0));
        assert!(close(beat.error(1.6, 3.0), 0.2));
        let bar = lock(SyncMode::Bar, TempoMatch::Double, u, u).expect("lock");
        assert_eq!(bar.unit, 4.0);
        assert!(close(bar.error(2.0, 0.0), 0.0), "half a leader bar");
        assert!(close(bar.error(1.5, 4.0), -1.0));
    }

    #[test]
    fn phrases_line_up_from_each_decks_own_first_beat() {
        let (l, f) = (units(4.0, Some((8.0, 32))), units(4.0, Some((4.0, 32))));
        let same = lock(SyncMode::Phrase, TempoMatch::Same, l, f).expect("lock");
        assert_eq!((same.mode, same.unit), (SyncMode::Phrase, 32.0));
        assert!(close(same.error(40.0, 4.0), 0.0));
        assert!(close(same.error(44.0, 4.0), 4.0));
        let half = lock(SyncMode::Phrase, TempoMatch::Half, l, f).expect("lock");
        assert_eq!(half.unit, 16.0, "a 32 beat leader phrase at half tempo");
        assert!(close(half.error(10.0, 4.0), 1.0));
        let double = lock(SyncMode::Phrase, TempoMatch::Double, l, f).expect("lock");
        assert_eq!(double.unit, 32.0);
        assert!(close(double.error(10.0, 4.0), 4.0));
    }

    #[test]
    fn a_phrase_lock_steers_only_within_the_bar() {
        let u = units(4.0, Some((0.0, 32)));
        let phrase = lock(SyncMode::Phrase, TempoMatch::Same, u, u).expect("lock");
        for (error, steered) in [(0.5, 0.5), (4.0, 0.0), (-8.25, -0.25), (13.0, 1.0)] {
            assert!(close(phrase.steerable(error), steered), "{error}");
        }
        let half = lock(SyncMode::Phrase, TempoMatch::Half, u, u).expect("lock");
        assert!(close(half.steerable(2.5), 0.5), "a leader bar is two beats");
        let bar = lock(SyncMode::Bar, TempoMatch::Same, u, u).expect("lock");
        assert!(
            close(bar.steerable(1.5), 1.5),
            "a bar lock closes all of it"
        );
    }

    #[test]
    fn phrase_falls_back_to_the_bar_and_unlike_bars_to_the_beat() {
        let good = units(4.0, Some((0.0, 32)));
        for other in [None, Some((0.0, 24))] {
            let l = lock(SyncMode::Phrase, TempoMatch::Same, good, units(4.0, other));
            assert_eq!(l.map(|l| l.mode), Some(SyncMode::Bar), "{other:?}");
        }
        let waltz = units(3.0, None);
        let l = lock(SyncMode::Bar, TempoMatch::Same, good, waltz).expect("lock");
        assert_eq!((l.mode, l.unit), (SyncMode::Beat, 1.0));
    }
}
