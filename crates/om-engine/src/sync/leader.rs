//! Which deck leads when the user has not picked one. A pure function of the decks as they stand.
//!
//! In order: nobody leads while no deck wants sync; the current leader stays; else the best other
//! deck takes over. A deck can take over when it has a grid, plays, is not being handled, and has
//! another deck to lead (or is the only one playing, so that a deck started later adjusts to the
//! one the room hears). Decks with their own sync off go first, then the one that has played
//! longest. A deck clocked from outside ranks as one with sync off, as it cannot follow. The current leader is left only when it has stopped for [`STOP_GRACE`] seconds, lost its
//! grid, or its playhead is being moved, and only for a deck that can take over: since the new leader
//! then becomes the current one, two decks cannot trade places without a new move by the user.

/// Seconds a stopped leader keeps its place, so a cue stutter does not hand the tempo over.
pub(super) const STOP_GRACE: f64 = 1.0;

/// One deck as the choice sees it.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Candidate {
    pub has_grid: bool,
    pub playing: bool,
    pub sync_on: bool,
    /// Clocked by a turntable: it cannot follow, so it is a natural leader.
    pub external: bool,
    pub handled: bool,
    pub moving_playhead: bool,
    /// Stopped for longer than [`STOP_GRACE`].
    pub stopped_long: bool,
    /// The step the deck started playing at; lower is longer.
    pub started: u64,
}

impl Candidate {
    fn wants_sync(&self) -> bool {
        self.sync_on && self.has_grid
    }

    fn runs(&self) -> bool {
        self.has_grid && self.playing
    }

    /// A current leader nothing has disturbed. Its tempo control may move: that is how the DJ
    /// changes the tempo of the whole set.
    fn is_steady(&self) -> bool {
        self.has_grid && !self.stopped_long && !self.moving_playhead
    }
}

/// The deck to lead now, given the one that leads.
pub(super) fn choose(current: Option<usize>, decks: &[Candidate]) -> Option<usize> {
    if !decks.iter().any(Candidate::wants_sync) {
        return None;
    }
    let current = current.filter(|&d| decks.get(d).is_some_and(|c| c.has_grid));
    if current.is_some_and(|d| decks[d].is_steady()) {
        return current;
    }
    best_other(current, decks).or(current)
}

fn best_other(current: Option<usize>, decks: &[Candidate]) -> Option<usize> {
    (0..decks.len())
        .filter(|&d| Some(d) != current && can_take_over(d, decks))
        .min_by_key(|&d| (decks[d].sync_on && !decks[d].external, decks[d].started, d))
}

fn can_take_over(deck: usize, decks: &[Candidate]) -> bool {
    let others = || decks.iter().enumerate().filter(|&(d, _)| d != deck);
    let is_followed = others().any(|(_, c)| c.wants_sync());
    let is_alone = !others().any(|(_, c)| c.runs());
    decks[deck].runs() && !decks[deck].handled && (is_followed || is_alone)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn playing(sync_on: bool, started: u64) -> Candidate {
        Candidate {
            has_grid: true,
            playing: true,
            sync_on,
            started,
            ..Candidate::default()
        }
    }

    fn cued(sync_on: bool) -> Candidate {
        Candidate {
            playing: false,
            stopped_long: true,
            ..playing(sync_on, u64::MAX)
        }
    }

    #[test]
    fn nobody_leads_until_a_deck_wants_sync() {
        let decks = [playing(false, 1), playing(false, 2)];
        assert_eq!(choose(None, &decks), None);
        assert_eq!(choose(Some(0), &decks), None);
    }

    #[test]
    fn a_free_running_deck_leads_before_a_synced_one_then_the_longest_playing() {
        assert_eq!(
            choose(None, &[playing(true, 1), playing(false, 2)]),
            Some(1)
        );
        assert_eq!(choose(None, &[playing(true, 5), playing(true, 2)]), Some(1));
        assert_eq!(choose(None, &[playing(false, 1), cued(true)]), Some(0));
    }

    #[test]
    fn a_handled_deck_is_never_picked_and_nobody_fills_in_for_it_alone() {
        let mut held = playing(false, 1);
        held.handled = true;
        assert_eq!(choose(None, &[held, playing(true, 2)]), None);
        assert_eq!(
            choose(None, &[held, playing(true, 2), playing(false, 3)]),
            Some(2)
        );
    }

    #[test]
    fn the_current_leader_stays_when_better_decks_start() {
        let decks = [playing(true, 9), playing(false, 1), playing(true, 2)];
        assert_eq!(choose(Some(0), &decks), Some(0));
    }

    #[test]
    fn a_leader_whose_playhead_moves_yields_only_to_a_deck_that_has_a_follower() {
        let mut moved = playing(false, 1);
        moved.moving_playhead = true;
        moved.handled = true;
        assert_eq!(choose(Some(0), &[moved, playing(true, 2)]), Some(0));
        moved.sync_on = true;
        assert_eq!(choose(Some(0), &[moved, playing(true, 2)]), Some(1));
        // Let go again: the new leader is the current one now, so nothing swings back.
        moved.moving_playhead = false;
        moved.handled = false;
        assert_eq!(choose(Some(1), &[moved, playing(true, 2)]), Some(1));
    }

    #[test]
    fn a_stopped_leader_hands_over_after_the_grace_and_does_not_take_it_back() {
        let mut leader = playing(false, 1);
        leader.playing = false;
        let decks = [leader, playing(true, 2)];
        assert_eq!(choose(Some(0), &decks), Some(0), "within the grace");
        leader.stopped_long = true;
        assert_eq!(choose(Some(0), &[leader, playing(true, 2)]), Some(1));
        let decks = [playing(false, 9), playing(true, 2)];
        assert_eq!(choose(Some(1), &decks), Some(1), "the deck on air keeps it");
        assert_eq!(choose(Some(0), &[leader, cued(true)]), Some(0));
    }

    #[test]
    fn a_leader_without_a_grid_is_dropped() {
        let mut gone = playing(false, 1);
        gone.has_grid = false;
        assert_eq!(choose(Some(0), &[gone, cued(true)]), None);
    }
}
