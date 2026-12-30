//! What sync remembers between steps: each deck's grid, switch and touches, the leader, the clock.
//! Reads the decks, keeps the books and asks `leader`, `tempo` and `phase` for the decision; it
//! sets no rate.

use super::handling::{Handling, HANDLING_HOLD};
use super::leader::{self, Candidate, STOP_GRACE};
use super::phase::{self, PhaseLock, Units};
use super::settings::{SyncMode, SyncSettings};
use super::tempo::{self, Follower, Held, Pairing};
use super::{
    SyncAction, SyncDeckState, DEADBAND, LOCK_TOLERANCE, MAX_NUDGE, PHASE_GAIN, REALIGN_COOLDOWN,
};
use crate::deck::{DeckTouches, TouchCounts};
use crate::grid::{BeatGrid, PhraseGrid};
use om_core::{SyncState, TempoMatch};
use std::sync::Arc;

/// Loops shorter than this many beats are too short to steer a phase by.
const SHORTEST_STEERED_LOOP: f64 = 0.49;

fn is_short_loop(deck: &SyncDeckState, grid: &dyn BeatGrid) -> bool {
    if deck.loop_frames <= 0 {
        return false;
    }
    let from = grid.beat_at_frame(deck.position);
    let beats = grid.beat_at_frame(deck.position + deck.loop_frames) - from;
    beats < SHORTEST_STEERED_LOOP
}

#[derive(Default)]
pub(super) struct Slot {
    pub grid: Option<Arc<dyn BeatGrid>>,
    pub phrase: Option<PhraseGrid>,
    pub enabled: bool,
    /// Counts the grids set, so a tempo choice made for an old one is not taken for current.
    grid_generation: u64,
    touches: Option<Arc<DeckTouches>>,
    seen: TouchCounts,
    handling: Handling,
    /// Tempo comes from a turntable, as of the last observation.
    external: bool,
    held: Option<Held>,
    /// The step this run of play started at.
    started: Option<u64>,
    /// When the deck was last seen playing.
    last_played: Option<f64>,
    /// When a play press, a new grid or turning sync on asked for phase alignment despite
    /// handling. Expires with the handling hold and is consumed when used or overtaken.
    force_align: Option<f64>,
    /// When sync last asked for a one-step playhead realignment.
    realigned_at: Option<f64>,
    /// The tempo-matched rate, while the deck's rate carries a phase nudge on top of it.
    nudged_from: Option<f64>,
}

impl Slot {
    pub fn set_grid(&mut self, grid: Option<Arc<dyn BeatGrid>>, now: f64) {
        self.grid = grid;
        self.grid_generation += 1;
        // Phrase beats are counted on the grid they came with.
        self.phrase = None;
        self.realigned_at = None;
        // A grid arriving while sync is on asks for alignment; a disabled deck waits for its
        // own enable press.
        self.force_align = (self.enabled && self.grid.is_some()).then_some(now);
    }

    pub fn watch(&mut self, touches: Arc<DeckTouches>) {
        self.seen = touches.read();
        self.touches = Some(touches);
    }

    pub fn set_enabled(&mut self, on: bool, now: f64) {
        let was_enabled = self.enabled;
        self.enabled = on;
        if on {
            if !was_enabled {
                self.force_align = Some(now);
            }
        } else {
            self.held = None;
            self.force_align = None;
        }
    }

    pub(super) fn clear_force_align(&mut self) {
        self.force_align = None;
    }

    fn force_align_active(&self, now: f64) -> bool {
        self.force_align
            .is_some_and(|at| now >= at && now - at < HANDLING_HOLD)
    }

    fn units(&self, grid: &dyn BeatGrid) -> Units {
        Units::new(grid, self.phrase)
    }

    /// Notes when the deck plays; a deck just loaded has no history to lead with.
    fn observe(&mut self, playing: bool, step: u64, now: f64) {
        if playing {
            self.started.get_or_insert(step);
            self.last_played = Some(now);
        } else {
            self.started = None;
        }
    }

    fn candidate(&self, playing: bool, now: f64) -> Candidate {
        Candidate {
            has_grid: self.grid.is_some(),
            playing,
            sync_on: self.enabled,
            external: self.external,
            handled: self.handling.is_handled(now),
            moving_playhead: self.handling.is_moving_playhead(now),
            stopped_long: self.last_played.is_none_or(|at| now - at >= STOP_GRACE),
            started: self.started.unwrap_or(u64::MAX),
        }
    }

    fn can_realign(&self, now: f64) -> bool {
        self.realigned_at
            .is_none_or(|at| now - at >= REALIGN_COOLDOWN)
    }
}

/// What one follower should do now: whom to follow, at which multiple, and what to line up. The
/// decision only; [`super::Sync::step`] turns it into a rate.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SyncDecision {
    pub leader: usize,
    pub tempo: TempoMatch,
    /// The rate that matches the tempo, before any phase correction.
    pub base_rate: f64,
    /// `None` when only the tempo is matched.
    pub lock: Option<PhaseLock>,
    /// Where the leader and the follower are, in beats of their own grids.
    pub leader_beat: f64,
    pub follower_beat: f64,
}

impl SyncDecision {
    /// Follower phase error in follower beats; zero when only the tempo is matched.
    pub fn error(&self) -> f64 {
        self.lock
            .map_or(0.0, |l| l.error(self.leader_beat, self.follower_beat))
    }

    /// The part of [`Self::error`] a playing deck is nudged by.
    pub fn steerable_error(&self) -> f64 {
        self.lock.map_or(0.0, |l| l.steerable(self.error()))
    }
}

/// What sync does to one deck on a step.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum DeckAction {
    /// Follow a leader with this effective rate (and optional one-step playhead alignment).
    Follow(SyncAction),
    /// Keep the last rate correction while there is no decision (a stopped leader, for one).
    Hold,
    /// Sync is off or this deck has no slot: return to the user's tempo fader. A deck that leads
    /// with sync still on takes `Hold` instead, keeping its last correction.
    Release,
}

#[derive(Default)]
pub(super) struct State {
    pub slots: Vec<Slot>,
    pub leader: Option<usize>,
    /// The user (or Automix) picked the leader: nothing here replaces it.
    pub pinned: bool,
    pub settings: SyncSettings,
    /// Seconds of control time so far.
    pub now: f64,
    steps: u64,
}

impl State {
    pub fn new(num_decks: usize) -> Self {
        Self {
            slots: (0..num_decks).map(|_| Slot::default()).collect(),
            ..Self::default()
        }
    }

    /// Takes in what happened to `deck` since it was last looked at.
    pub fn settle(&mut self, deck: usize) {
        let Some(slot) = self.slots.get_mut(deck) else {
            return;
        };
        let Some(counts) = slot.touches.as_ref().map(|t| t.read()) else {
            return;
        };
        let seen = std::mem::replace(&mut slot.seen, counts);
        let keep = self.settings.keep;
        let now = self.now;
        let mut new_handling = false;
        if counts.tempo != seen.tempo {
            slot.handling.move_tempo(now);
            new_handling = true;
        }
        if counts.jumps != seen.jumps || counts.loads != seen.loads {
            slot.handling.move_playhead(now);
            new_handling = true;
        }
        if new_handling {
            // A fresh user move supersedes any alignment trigger that came before it.
            slot.force_align = None;
        }
        let ends_sync = (counts.pauses != seen.pauses && !keep.on_pause)
            || (counts.jumps != seen.jumps && !keep.on_jump)
            || (counts.loads != seen.loads && !keep.on_load);
        if ends_sync {
            slot.set_enabled(false, now);
        } else if counts.plays != seen.plays && slot.enabled {
            // Pressing play on a synced deck aligns it without waiting for the handling hold.
            slot.force_align = Some(now);
        }
        if counts.loads != seen.loads {
            self.track_changed(deck);
        }
    }

    /// The track that was led by, or matched to, is gone: so is what was chosen for it.
    fn track_changed(&mut self, deck: usize) {
        let slot = &mut self.slots[deck];
        slot.held = None;
        slot.started = None;
        slot.last_played = None;
        slot.realigned_at = None;
        slot.force_align = None;
        slot.nudged_from = None;
        if self.leader == Some(deck) {
            self.leader = None;
            self.pinned = false;
        }
    }

    /// Reads the decks once per step: touches first, then who plays, then who leads.
    pub fn observe(&mut self, decks: &[SyncDeckState]) {
        self.steps += 1;
        let now = self.now;
        for deck in 0..self.slots.len() {
            self.settle(deck);
            let slot = &mut self.slots[deck];
            if slot.force_align.is_some_and(|at| now - at >= HANDLING_HOLD) {
                slot.force_align = None;
            }
            let playing = decks.get(deck).is_some_and(|d| d.playing);
            slot.external = decks.get(deck).is_some_and(|d| d.external_clock);
            if slot.external {
                slot.force_align = None;
                slot.held = None;
            }
            slot.observe(playing, self.steps, now);
        }
        if !self.pinned {
            let candidates: Vec<Candidate> = self
                .slots
                .iter()
                .enumerate()
                .map(|(d, s)| s.candidate(decks.get(d).is_some_and(|d| d.playing), self.now))
                .collect();
            self.leader = leader::choose(self.leader, &candidates);
        }
        if let Some(leader) = self.leader {
            // A leader has no phase to align to itself; a trigger fired while leading must not
            // survive a later demotion.
            self.slots[leader].force_align = None;
        }
    }

    /// The decision for `follower`, or `None` when it cannot sync right now.
    pub fn decide(&self, decks: &[SyncDeckState], follower: usize) -> Option<SyncDecision> {
        let leader = self.leader?;
        let slot = self.slots.get(follower)?;
        let (ld, fd) = (decks.get(leader)?, decks.get(follower)?);
        // A turntable deck keeps its own tempo: it is never steered.
        if follower == leader || !slot.enabled || !ld.playing || fd.external_clock {
            return None;
        }
        let lead_slot = self.slots.get(leader)?;
        let (lg, fg) = (lead_slot.grid.as_deref()?, slot.grid.as_deref()?);
        let (leader_bpm, follower_bpm) = (lg.bpm_at(ld.position), fg.bpm_at(fd.position));
        if !(leader_bpm > 0.0 && follower_bpm > 0.0) {
            return None;
        }
        let direct = ld.rate * leader_bpm / follower_bpm;
        let deck = Follower {
            rate: fd.rate,
            playing: fd.playing,
        };
        let tempo = tempo::choose(slot.held, self.pairing(leader, follower), direct, deck);
        Some(SyncDecision {
            leader,
            tempo,
            base_rate: direct * tempo.factor(),
            // A loop this short cannot be held in phase: chasing it would only bend the tempo.
            lock: phase::lock(
                self.settings.mode,
                tempo,
                lead_slot.units(lg),
                slot.units(fg),
            )
            .filter(|_| !is_short_loop(ld, lg) && !is_short_loop(fd, fg)),
            leader_beat: lg.beat_at_frame(ld.position),
            follower_beat: fg.beat_at_frame(fd.position),
        })
    }

    /// True while the user has either deck's playhead in hand, so phase is left alone.
    fn phase_blocked(&self, follower: usize, leader: usize) -> bool {
        let leader_moving = self
            .slots
            .get(leader)
            .is_some_and(|s| s.handling.is_moving_playhead(self.now));
        let slot = &self.slots[follower];
        let force = slot.force_align_active(self.now);
        leader_moving || (slot.handling.is_handled(self.now) && !force)
    }

    /// Where `deck` stands in sync, without changing the books.
    pub fn sync_state(&self, decks: &[SyncDeckState], follower: usize) -> SyncState {
        let Some(slot) = self.slots.get(follower) else {
            return SyncState::Off;
        };
        if !slot.enabled {
            return SyncState::Off;
        }
        if self.leader == Some(follower) {
            // The leader is the reference, not a follower: armed without a tempo, tempo-matched
            // while stopped or handled, locked to its own beat while it plays.
            let has_grid = slot.grid.as_deref().is_some_and(|g| g.bpm() > 0.0);
            if !has_grid {
                return SyncState::Armed;
            }
            let playing = decks.get(follower).is_some_and(|d| d.playing);
            return if playing && !slot.handling.is_moving_playhead(self.now) {
                SyncState::Locked
            } else {
                SyncState::TempoMatched
            };
        }
        let Some(decision) = self.decide(decks, follower) else {
            return SyncState::Armed;
        };
        if !decks.get(follower).is_some_and(|d| d.playing) || decision.lock.is_none() {
            return SyncState::TempoMatched;
        }
        if self.phase_blocked(follower, decision.leader) {
            return SyncState::TempoMatched;
        }
        if decision.error().abs() <= LOCK_TOLERANCE {
            SyncState::Locked
        } else {
            SyncState::TempoMatched
        }
    }

    /// Plans one deck's next step and advances what triggers and cooldowns remember.
    pub fn plan(&mut self, decks: &[SyncDeckState], follower: usize) -> DeckAction {
        let Some(slot) = self.slots.get(follower) else {
            return DeckAction::Release;
        };
        if !slot.enabled || decks.get(follower).is_some_and(|d| d.external_clock) {
            self.slots[follower].nudged_from = None;
            return DeckAction::Release;
        }
        let Some(decision) = self.decide(decks, follower) else {
            // A leader that stopped takes the phase with it: keep the tempo match, drop the nudge.
            return match self.slots[follower].nudged_from.take() {
                Some(rate) => DeckAction::Follow(SyncAction {
                    rate,
                    realign_to_frame: None,
                }),
                None => DeckAction::Hold,
            };
        };
        let Some(deck) = decks.get(follower) else {
            return DeckAction::Release;
        };
        let leader_moving = self
            .slots
            .get(decision.leader)
            .is_some_and(|s| s.handling.is_moving_playhead(self.now));
        let follower_handled = self.slots[follower].handling.is_handled(self.now);
        let force = self.slots[follower].force_align_active(self.now);
        let can_align = deck.playing && !leader_moving && (!follower_handled || force);
        let mut action = SyncAction {
            rate: decision.base_rate,
            realign_to_frame: None,
        };
        if can_align {
            if let Some(lock) = decision.lock {
                let error = decision.error();
                let steer = lock.steerable(error);
                let grid = self.slots[follower].grid.clone();
                // A pending handshake already has a target in flight; the cooldown keeps a
                // still-settling deck from being repositioned again.
                let can_realign =
                    self.slots[follower].can_realign(self.now) && !deck.reposition_pending;
                if lock.mode == SyncMode::Phrase
                    && !deck.looping
                    && (error - steer).abs() > DEADBAND
                    && can_realign
                {
                    if let Some(grid) = grid.as_deref() {
                        let target = grid.frame_at_beat(decision.follower_beat + error);
                        let in_track = target >= 0
                            && target != deck.position
                            && (deck.length_frames <= 0 || target < deck.length_frames);
                        if in_track {
                            action.realign_to_frame = Some(target);
                        }
                        // Out of range (before the start or past the end) no jump is issued: the
                        // deck keeps bar steering and is re-evaluated as it plays. A target before
                        // the start can become valid once playback reaches it; one past the end
                        // never does, so the deck stays bar-locked instead of jumping off the end.
                    }
                }
                if action.realign_to_frame.is_some() {
                    self.slots[follower].realigned_at = Some(self.now);
                    self.slots[follower].force_align = None;
                } else {
                    let error = decision.steerable_error();
                    let nudge = if error.abs() < DEADBAND {
                        0.0
                    } else {
                        (PHASE_GAIN * error).clamp(-MAX_NUDGE, MAX_NUDGE)
                    };
                    action.rate = decision.base_rate * (1.0 + nudge);
                }
            }
            let aligned = decision.lock.is_none() || decision.error().abs() <= LOCK_TOLERANCE;
            if aligned || !follower_handled {
                self.slots[follower].force_align = None;
            }
        }
        self.hold(follower, &decision, deck.playing);
        self.slots[follower].nudged_from =
            (action.rate != decision.base_rate).then_some(decision.base_rate);
        DeckAction::Follow(action)
    }

    fn pairing(&self, leader: usize, follower: usize) -> Pairing {
        Pairing {
            leader,
            leader_grid: self.slots[leader].grid_generation,
            follower_grid: self.slots[follower].grid_generation,
        }
    }

    /// Remembers the multiple `follower` is on, so it holds while the deck plays.
    pub fn hold(&mut self, follower: usize, decision: &SyncDecision, playing: bool) {
        let pairing = self.pairing(decision.leader, follower);
        self.slots[follower].held = Some(Held {
            pairing,
            tempo: decision.tempo,
            playing,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deck::Deck;
    use crate::grid::FixedTempoGrid;

    fn grid() -> Arc<dyn BeatGrid> {
        Arc::new(FixedTempoGrid::new(120.0, 44_100.0, 0))
    }

    fn playing() -> SyncDeckState {
        SyncDeckState {
            position: 0,
            rate: 1.0,
            playing: true,
            ..SyncDeckState::default()
        }
    }

    #[test]
    fn force_align_is_short_lived_and_cleared_by_disable_grid_and_handling() {
        let mut st = State::new(1);
        st.pinned = true;
        st.now = 0.0;
        st.slots[0].set_grid(Some(grid()), 0.0);
        assert!(
            st.slots[0].force_align.is_none(),
            "a grid on a disabled deck does not arm alignment"
        );
        st.slots[0].set_enabled(true, 0.0);
        assert!(st.slots[0].force_align.is_some());
        st.now = HANDLING_HOLD;
        st.observe(&[playing()]);
        assert!(
            st.slots[0].force_align.is_none(),
            "the trigger expires with the handling hold"
        );

        st.now = 2.0;
        st.slots[0].set_grid(Some(grid()), 2.0);
        assert!(st.slots[0].force_align.is_some(), "grid ready arms");
        st.slots[0].set_enabled(false, 2.0);
        assert!(st.slots[0].force_align.is_none(), "disable clears");
        st.slots[0].set_grid(Some(grid()), 2.0);
        assert!(
            st.slots[0].force_align.is_none(),
            "a disabled deck waits for enable"
        );
        st.slots[0].set_enabled(true, 2.0);
        assert!(st.slots[0].force_align.is_some());

        let deck = Deck::new(1 << 12).0;
        st.slots[0].watch(deck.touches());
        deck.seek(200);
        st.now = 2.01;
        st.settle(0);
        assert!(
            st.slots[0].force_align.is_none(),
            "a fresh user seek clears the trigger"
        );
    }

    #[test]
    fn a_leader_trigger_is_cleared_before_any_demotion() {
        let mut st = State::new(2);
        st.pinned = true;
        st.leader = Some(0);
        st.slots[0].set_grid(Some(grid()), 0.0);
        st.slots[0].set_enabled(true, 0.0);
        assert!(st.slots[0].force_align.is_some());
        st.observe(&[playing(), playing()]);
        assert!(
            st.slots[0].force_align.is_none(),
            "a playing leader has nothing to align to"
        );
    }
}
