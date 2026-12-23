//! What sync remembers between steps: each deck's grid, switch and touches, the leader, the clock.
//! Reads the decks, keeps the books and asks `leader`, `tempo` and `phase` for the decision; it
//! sets no rate.

use super::handling::Handling;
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
    held: Option<Held>,
    /// The step this run of play started at.
    started: Option<u64>,
    /// When the deck was last seen playing.
    last_played: Option<f64>,
    /// A play press, a new grid or turning sync on asks for phase alignment despite handling.
    force_align: bool,
    /// When sync last asked for a one-step playhead realignment.
    realigned_at: Option<f64>,
}

impl Slot {
    pub fn set_grid(&mut self, grid: Option<Arc<dyn BeatGrid>>) {
        self.grid = grid;
        self.grid_generation += 1;
        // Phrase beats are counted on the grid they came with.
        self.phrase = None;
        self.realigned_at = None;
        self.force_align = self.grid.is_some();
    }

    pub fn watch(&mut self, touches: Arc<DeckTouches>) {
        self.seen = touches.read();
        self.touches = Some(touches);
    }

    pub fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
        if on {
            self.force_align = true;
        } else {
            self.held = None;
            self.force_align = false;
        }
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
    /// Sync is off or this deck leads itself: return to the user's tempo fader.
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
        if counts.tempo != seen.tempo {
            slot.handling.move_tempo(self.now);
        }
        if counts.jumps != seen.jumps || counts.loads != seen.loads {
            slot.handling.move_playhead(self.now);
        }
        let ends_sync = (counts.pauses != seen.pauses && !keep.on_pause)
            || (counts.jumps != seen.jumps && !keep.on_jump)
            || (counts.loads != seen.loads && !keep.on_load);
        if ends_sync {
            slot.set_enabled(false);
        } else if counts.plays != seen.plays && slot.enabled {
            // Pressing play on a synced deck aligns it without waiting for the handling hold.
            slot.force_align = true;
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
        slot.force_align = true;
        if self.leader == Some(deck) {
            self.leader = None;
            self.pinned = false;
        }
    }

    /// Reads the decks once per step: touches first, then who plays, then who leads.
    pub fn observe(&mut self, decks: &[SyncDeckState]) {
        self.steps += 1;
        for deck in 0..self.slots.len() {
            self.settle(deck);
            let playing = decks.get(deck).is_some_and(|d| d.playing);
            self.slots[deck].observe(playing, self.steps, self.now);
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
    }

    /// The decision for `follower`, or `None` when it cannot sync right now.
    pub fn decide(&self, decks: &[SyncDeckState], follower: usize) -> Option<SyncDecision> {
        let leader = self.leader?;
        let slot = self.slots.get(follower)?;
        let (ld, fd) = (decks.get(leader)?, decks.get(follower)?);
        if follower == leader || !slot.enabled || !ld.playing {
            return None;
        }
        let lead_slot = self.slots.get(leader)?;
        let (lg, fg) = (lead_slot.grid.as_deref()?, slot.grid.as_deref()?);
        if !(lg.bpm() > 0.0 && fg.bpm() > 0.0) {
            return None;
        }
        let direct = ld.rate * lg.bpm() / fg.bpm();
        let deck = Follower {
            rate: fd.rate,
            playing: fd.playing,
        };
        let tempo = tempo::choose(slot.held, self.pairing(leader, follower), direct, deck);
        Some(SyncDecision {
            leader,
            tempo,
            base_rate: direct * tempo.factor(),
            lock: phase::lock(
                self.settings.mode,
                tempo,
                lead_slot.units(lg),
                slot.units(fg),
            ),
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
        leader_moving || (slot.handling.is_handled(self.now) && !slot.force_align)
    }

    /// Where `deck` stands in sync, without changing the books.
    pub fn sync_state(&self, decks: &[SyncDeckState], follower: usize) -> SyncState {
        let Some(slot) = self.slots.get(follower) else {
            return SyncState::Off;
        };
        if !slot.enabled {
            return SyncState::Off;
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
        if !slot.enabled {
            return DeckAction::Release;
        }
        let Some(decision) = self.decide(decks, follower) else {
            return DeckAction::Hold;
        };
        let Some(deck) = decks.get(follower) else {
            return DeckAction::Release;
        };
        let leader_moving = self
            .slots
            .get(decision.leader)
            .is_some_and(|s| s.handling.is_moving_playhead(self.now));
        let follower_handled = self.slots[follower].handling.is_handled(self.now);
        let force = self.slots[follower].force_align;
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
                let can_realign = self.slots[follower].can_realign(self.now);
                if lock.mode == SyncMode::Phrase
                    && !deck.looping
                    && (error - steer).abs() > DEADBAND
                    && can_realign
                {
                    if let Some(grid) = grid.as_deref() {
                        let target = grid.frame_at_beat(decision.follower_beat + error);
                        if target >= 0 && target != deck.position {
                            action.realign_to_frame = Some(target);
                        }
                    }
                }
                if action.realign_to_frame.is_some() {
                    self.slots[follower].realigned_at = Some(self.now);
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
            if aligned {
                self.slots[follower].force_align = false;
            }
        }
        self.hold(follower, &decision, deck.playing);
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
