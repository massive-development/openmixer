//! When a follower changes its tempo multiple. The choice itself is [`TempoMatch`]; this keeps it
//! from flipping while the deck plays or the tempos waver at the switching point.

use om_core::TempoMatch;

/// A lead a rival choice needs before a stopped deck changes its mind, in octaves of tempo (about
/// 7 percent), so a tempo that wavers at the switching point does not flip the choice.
const SWITCH_MARGIN: f64 = 0.1;

/// Keeps `held` unless another choice is better by [`SWITCH_MARGIN`].
fn or_clearly_better(held: TempoMatch, direct: f64) -> TempoMatch {
    let rival = TempoMatch::natural(direct);
    if rival.distance(direct, 1.0) + SWITCH_MARGIN < held.distance(direct, 1.0) {
        rival
    } else {
        held
    }
}

/// The grids a choice was made for: the leader deck, and the generation of each deck's grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Pairing {
    pub leader: usize,
    pub leader_grid: u64,
    pub follower_grid: u64,
}

/// The choice a follower is on.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Held {
    pub pairing: Pairing,
    pub tempo: TempoMatch,
    /// The follower was playing when it was last steered.
    pub playing: bool,
}

/// The follower as the choice sees it now.
#[derive(Debug, Clone, Copy)]
pub(super) struct Follower {
    pub rate: f64,
    pub playing: bool,
}

/// Half, same or double for this step. A playing deck never changes multiple under the same pair;
/// under a new leader it takes the multiple nearest to what is sounding. A stopped deck is chosen
/// from its own tempo, so a rate left over from the last track cannot decide.
pub(super) fn choose(
    held: Option<Held>,
    pairing: Pairing,
    direct: f64,
    deck: Follower,
) -> TempoMatch {
    match held {
        Some(h) if h.pairing == pairing && h.playing && deck.playing => h.tempo,
        Some(h) if h.pairing == pairing => or_clearly_better(h.tempo, direct),
        Some(h) if h.playing && deck.playing => TempoMatch::nearest(direct, deck.rate),
        _ => TempoMatch::natural(direct),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAIR: Pairing = Pairing {
        leader: 0,
        leader_grid: 1,
        follower_grid: 1,
    };

    fn stopped(rate: f64) -> Follower {
        Follower {
            rate,
            playing: false,
        }
    }

    fn held(tempo: TempoMatch, playing: bool) -> Option<Held> {
        Some(Held {
            pairing: PAIR,
            tempo,
            playing,
        })
    }

    #[test]
    fn a_tempo_wavering_at_the_switching_point_does_not_flip_a_stopped_deck() {
        let mut state = None;
        let mut changes = 0;
        for i in 0..100 {
            let direct = if i % 2 == 0 { 1.40 } else { 1.43 };
            let tempo = choose(state, PAIR, direct, stopped(1.0));
            changes += i32::from(state.is_some_and(|h| h.tempo != tempo));
            state = held(tempo, false);
        }
        assert_eq!(changes, 0);
        let far = choose(state, PAIR, 1.9, stopped(1.0));
        assert_eq!(far, TempoMatch::Half, "a clear case still switches");
    }

    #[test]
    fn a_playing_deck_keeps_its_multiple_and_a_new_leader_starts_from_what_sounds() {
        let playing = Follower {
            rate: 1.45,
            playing: true,
        };
        let on = held(TempoMatch::Same, true);
        assert_eq!(choose(on, PAIR, 1.9, playing), TempoMatch::Same);
        let other = Pairing { leader: 2, ..PAIR };
        assert_eq!(
            choose(on, other, 1.45, playing),
            TempoMatch::Same,
            "an equal tempo on another leader must not halve the deck"
        );
    }

    #[test]
    fn a_deck_that_was_stopped_ignores_its_leftover_rate() {
        let started = Follower {
            rate: 1.9,
            playing: true,
        };
        let other = Pairing { leader: 2, ..PAIR };
        let on = held(TempoMatch::Same, false);
        assert_eq!(choose(on, other, 1.0, started), TempoMatch::Same);
    }
}
