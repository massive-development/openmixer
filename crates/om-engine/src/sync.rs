//! Beat sync: matches a follower deck's tempo to a leader and keeps its phase on the leader's
//! beat, bar or phrase. `step` and `apply` run on a control timer (~20-50 Hz); setters may come
//! from any non-audio thread (MIDI). The rate reaches the audio thread as a temporary correction
//! (`Deck::set_rate_correction`), never as a write to the user's tempo fader.
//!
//! Deciding and applying are apart. `state` keeps the books and answers "whom does this deck
//! follow, at which tempo multiple, lined up on what" ([`SyncDecision`]) from `leader`, `tempo`,
//! `phase` and `handling`; this file turns a decision into a rate or a one-step playhead alignment
//! and is the control surface.
//!
//! Params (`ParamId::Sync`): `leader` (deck index, <0 or out of range for none), `mode` (0 beat,
//! 1 bar, 2 phrase, 3 tempo only), `keep.pause | keep.jump | keep.load` (>= 0.5 on),
//! `<deck>.sync` (>= 0.5 on).

mod handling;
mod leader;
mod phase;
mod settings;
mod state;
mod tempo;
#[cfg(test)]
mod tests;

pub use om_core::{SyncState, TempoMatch};
pub use phase::PhaseLock;
pub use settings::{KeepSync, SyncMode, SyncSettings};
pub use state::SyncDecision;

use crate::deck::{Deck, DeckTouches};
use crate::grid::{BeatGrid, PhraseGrid};
use om_core::param_id::SyncParam;
use om_core::sync::LockExt;
use om_core::{ParamId, ParamTarget, ParameterTarget};
use state::{DeckAction, State};
use std::sync::{Arc, Mutex, MutexGuard};

/// Largest temporary speed correction used to close phase error.
pub const MAX_NUDGE: f64 = 0.20;
/// Nudge per beat of error.
pub const PHASE_GAIN: f64 = 1.0;
/// Phase error below this many beats is ignored.
pub const DEADBAND: f64 = 0.002;
/// Phase error at or below this many beats reads as locked.
pub const LOCK_TOLERANCE: f64 = 0.02;
/// Seconds a one-step playhead realignment waits before trying again.
pub const REALIGN_COOLDOWN: f64 = 0.15;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SyncDeckState {
    /// Source frames.
    pub position: i64,
    /// What the deck is sounding at, before sync's next correction (`Deck::effective_rate`).
    pub rate: f64,
    pub playing: bool,
    pub looping: bool,
    /// Length of the active loop in source frames; 0 when not looping.
    pub loop_frames: i64,
    /// Source frames of the track; `0` or less when unknown.
    pub length_frames: i64,
    /// A control reposition has not yet landed on the audio thread.
    pub reposition_pending: bool,
    /// The deck's tempo comes from outside (a turntable): it may lead but is never steered.
    pub external_clock: bool,
}

impl Default for SyncDeckState {
    fn default() -> Self {
        Self {
            position: 0,
            rate: 1.0,
            playing: false,
            looping: false,
            loop_frames: 0,
            length_frames: 0,
            reposition_pending: false,
            external_clock: false,
        }
    }
}

/// What sync asks one deck to do this step.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SyncAction {
    /// Effective playback rate the follower should sound at.
    pub rate: f64,
    /// Source frame to jump to in one step, when the lock requires a playhead realignment.
    pub realign_to_frame: Option<i64>,
}

pub struct Sync {
    state: Mutex<State>,
}

impl Sync {
    pub fn new(num_decks: usize) -> Self {
        Self {
            state: Mutex::new(State::new(num_decks)),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock_unpoisoned()
    }

    /// Watches a deck's touches: without them sync cannot tell a jump or a new track from play.
    pub(crate) fn watch(&self, deck: usize, touches: Arc<DeckTouches>) {
        if let Some(slot) = self.lock().slots.get_mut(deck) {
            slot.watch(touches);
        }
    }

    /// Grids are shared with the analysis side. `None` removes the grid, so the deck cannot sync.
    /// Any new grid drops the phrase, which was counted on the old one: set the phrase after it.
    pub fn set_grid(&self, deck: usize, grid: Option<Arc<dyn BeatGrid>>) {
        let mut st = self.lock();
        // A load or jump from just before the grid arrived must not clear the trigger it sets.
        st.settle(deck);
        let now = st.now;
        if let Some(slot) = st.slots.get_mut(deck) {
            slot.set_grid(grid, now);
        }
    }

    /// Where the phrases of `deck` fall on its grid; `None` when unknown (phrase lock then uses the
    /// bar). Call it after [`Self::set_grid`].
    pub fn set_phrase(&self, deck: usize, phrase: Option<PhraseGrid>) {
        if let Some(slot) = self.lock().slots.get_mut(deck) {
            slot.phrase = phrase;
        }
    }

    pub fn phrase(&self, deck: usize) -> Option<PhraseGrid> {
        self.lock().slots.get(deck).and_then(|s| s.phrase)
    }

    /// The explicit choice: this deck leads until it is released, another is picked, or its track
    /// is replaced. `None` or an out-of-range index releases the leader, and the next step chooses
    /// one if a deck wants sync.
    pub fn set_leader(&self, deck: Option<usize>) {
        let mut st = self.lock();
        let deck = deck.filter(|&d| d < st.slots.len());
        if let Some(d) = deck {
            // A load from just before the press must not end the choice made after it.
            st.settle(d);
            if let Some(slot) = st.slots.get_mut(d) {
                slot.clear_force_align();
            }
        }
        st.leader = deck;
        st.pinned = deck.is_some();
    }

    /// Whether the leader was picked explicitly.
    pub fn is_leader_explicit(&self) -> bool {
        self.lock().pinned
    }

    /// Sets whether `deck` follows the leader. `false` when the engine has no such deck.
    pub fn set_enabled(&self, deck: usize, on: bool) -> bool {
        let mut st = self.lock();
        let now = st.now;
        // A jump from just before the press must not turn the sync set after it off again.
        st.settle(deck);
        match st.slots.get_mut(deck) {
            Some(slot) => {
                slot.set_enabled(on, now);
                true
            }
            None => false,
        }
    }

    pub fn set_mode(&self, mode: SyncMode) {
        self.lock().settings.mode = mode;
    }

    pub fn settings(&self) -> SyncSettings {
        self.lock().settings
    }

    /// Applies stored settings. What happened before is judged by the old ones.
    pub fn set_settings(&self, settings: SyncSettings) {
        self.edit_keep(|keep| *keep = settings.keep);
        self.set_mode(settings.mode);
    }

    /// Changes the keep-sync settings. What happened before the change is judged by the old ones.
    pub fn edit_keep(&self, edit: impl FnOnce(&mut KeepSync)) {
        let mut st = self.lock();
        for deck in 0..st.slots.len() {
            st.settle(deck);
        }
        edit(&mut st.settings.keep);
    }

    pub fn grid(&self, deck: usize) -> Option<Arc<dyn BeatGrid>> {
        self.lock().slots.get(deck).and_then(|s| s.grid.clone())
    }

    pub fn is_enabled(&self, deck: usize) -> bool {
        self.lock().slots.get(deck).is_some_and(|s| s.enabled)
    }

    pub fn leader(&self) -> Option<usize> {
        self.lock().leader
    }

    pub fn mode(&self) -> SyncMode {
        self.lock().settings.mode
    }

    /// Moves the sync clock, which times how long a deck counts as handled or stopped.
    pub fn advance(&self, elapsed_seconds: f64) {
        if elapsed_seconds.is_finite() {
            self.lock().now += elapsed_seconds.max(0.0);
        }
    }

    /// New rate per deck, only for synced followers that need a change. Also chooses the leader
    /// when the user has not. This drops one-step playhead realignments (the return type has no
    /// frame); production uses [`Self::apply`], which carries them out. Both consume the same
    /// one-shot triggers and cooldowns.
    pub fn step(&self, decks: &[SyncDeckState]) -> Vec<Option<f64>> {
        self.plan(decks)
            .into_iter()
            .map(|action| match action {
                DeckAction::Follow(action) => Some(action.rate),
                DeckAction::Hold | DeckAction::Release => None,
            })
            .collect()
    }

    fn plan(&self, decks: &[SyncDeckState]) -> Vec<DeckAction> {
        let mut st = self.lock();
        st.observe(decks);
        (0..decks.len()).map(|d| st.plan(decks, d)).collect()
    }

    fn collect_states(&self, decks: &[Option<&Deck>]) -> (Vec<SyncDeckState>, Vec<Option<u64>>) {
        let mut states = Vec::with_capacity(decks.len());
        let mut revisions = Vec::with_capacity(decks.len());
        for deck in decks {
            match deck {
                Some(deck) => {
                    revisions.push(Some(deck.control_revision()));
                    states.push(SyncDeckState {
                        position: deck.position_frames(),
                        rate: deck.effective_rate(),
                        // A deck running backwards is not beat matched.
                        playing: deck.is_playing() && !deck.is_reverse(),
                        looping: deck.is_looping(),
                        loop_frames: deck.loop_frames(),
                        length_frames: deck.length_frames(),
                        reposition_pending: deck.reposition_pending(),
                        external_clock: deck.is_externally_clocked(),
                    });
                }
                None => {
                    revisions.push(None);
                    states.push(SyncDeckState::default());
                }
            }
        }
        (states, revisions)
    }

    fn apply_actions(
        &self,
        decks: &[Option<&Deck>],
        revisions: &[Option<u64>],
        actions: Vec<DeckAction>,
    ) {
        for ((action, deck), revision) in actions.into_iter().zip(decks).zip(revisions) {
            let Some(deck) = deck else {
                continue;
            };
            match action {
                DeckAction::Follow(action) => {
                    let Some(revision) = *revision else {
                        continue;
                    };
                    let fader = deck.rate();
                    let correction = if fader.is_finite() && fader > 1e-9 {
                        action.rate / fader
                    } else {
                        1.0
                    };
                    // A user move between the snapshot and here changed the revision; leave the
                    // deck alone until the next control tick sees its touches.
                    if !deck.apply_sync_rate(correction, revision) {
                        continue;
                    }
                    if let Some(frame) = action.realign_to_frame {
                        deck.realign_at(frame, revision);
                    }
                }
                DeckAction::Release => deck.set_rate_correction(1.0),
                DeckAction::Hold => {}
            }
        }
    }

    /// Convenience for real decks (same order as the grids). `None` entries are skipped.
    ///
    /// Followers get a temporary rate correction; a released deck returns to its tempo fader.
    /// A playhead alignment moves the deck without counting as a user move and never exits a loop.
    /// A control move between the snapshot and the apply makes the stale action skip, so a user
    /// seek or load is never overwritten.
    pub fn apply(&self, decks: &[Option<&Deck>]) {
        let (states, revisions) = self.collect_states(decks);
        let actions = self.plan(&states);
        self.apply_actions(decks, &revisions, actions);
    }

    /// What `follower` should do with the decks as they are; `None` when it cannot sync. Reads
    /// only: the leader is the one the last step left.
    pub fn decision(&self, decks: &[SyncDeckState], follower: usize) -> Option<SyncDecision> {
        self.lock().decide(decks, follower)
    }

    /// Follower phase error against the leader, in follower beats (up to half the unit of the
    /// lock). Zero when the follower cannot sync or only matches the tempo.
    pub fn phase_error(&self, decks: &[SyncDeckState], follower: usize) -> f64 {
        self.decision(decks, follower).map_or(0.0, |d| d.error())
    }

    /// Where `deck` stands in sync (off, armed, tempo-matched or locked), read without stepping.
    pub fn sync_state(&self, decks: &[SyncDeckState], deck: usize) -> SyncState {
        self.lock().sync_state(decks, deck)
    }
}

impl Sync {
    /// Applies one sync parameter (see the module docs). Returns `false` for a deck the engine
    /// does not have.
    pub fn set_sync_param(&self, p: &SyncParam, value: f64) -> bool {
        let on = value >= 0.5;
        match p {
            SyncParam::Leader => {
                let deck = usize::try_from(value as i64).ok();
                self.set_leader(deck);
            }
            SyncParam::Mode => self.set_mode(SyncMode::from_value(value)),
            SyncParam::KeepOnPause => self.edit_keep(|k| k.on_pause = on),
            SyncParam::KeepOnJump => self.edit_keep(|k| k.on_jump = on),
            SyncParam::KeepOnLoad => self.edit_keep(|k| k.on_load = on),
            // A deck the engine does not have is not handled, as `deck.<d>.*` ids are not.
            SyncParam::DeckEnabled(deck) => return self.set_enabled(usize::from(*deck), on),
        }
        true
    }
}

impl ParamTarget for Sync {
    fn set_param(&self, id: &ParamId, value: f64) -> bool {
        match id {
            ParamId::Sync(p) => self.set_sync_param(p, value),
            _ => false,
        }
    }
}

impl ParameterTarget for Sync {
    /// The id after `sync.`: "leader", "mode", "keep.jump", "<deck>.sync".
    fn set_parameter(&self, id: &str, value: f64) -> bool {
        match id.parse::<SyncParam>() {
            Ok(p) => self.set_sync_param(&p, value),
            Err(_) => false,
        }
    }
}
