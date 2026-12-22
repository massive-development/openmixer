//! Beat sync: matches a follower deck's tempo to a leader and nudges its phase onto the leader's
//! beat, bar or phrase. `step` and `apply` run on a control timer (~20-50 Hz); setters may come
//! from any non-audio thread (MIDI). Rates reach the audio thread through `Deck::set_rate`.
//!
//! Deciding and applying are apart. `state` keeps the books and answers "whom does this deck
//! follow, at which tempo multiple, lined up on what" ([`SyncDecision`]) from `leader`, `tempo`,
//! `phase` and `handling`; this file turns a decision into a rate and is the control surface.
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

pub use om_core::TempoMatch;
pub use phase::PhaseLock;
pub use settings::{KeepSync, SyncMode, SyncSettings};
pub use state::SyncDecision;

use crate::deck::{Deck, DeckTouches};
use crate::grid::{BeatGrid, PhraseGrid};
use om_core::param_id::SyncParam;
use om_core::sync::LockExt;
use om_core::{ParamId, ParamTarget, ParameterTarget};
use state::State;
use std::sync::{Arc, Mutex, MutexGuard};

/// Fraction of rate used to close phase error.
pub const MAX_NUDGE: f64 = 0.05;
/// Nudge per beat of error.
pub const PHASE_GAIN: f64 = 0.25;
/// Phase error below this many beats is ignored.
pub const DEADBAND: f64 = 0.002;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SyncDeckState {
    /// Source frames.
    pub position: i64,
    pub rate: f64,
    pub playing: bool,
}

impl Default for SyncDeckState {
    fn default() -> Self {
        Self {
            position: 0,
            rate: 1.0,
            playing: false,
        }
    }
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
        if let Some(slot) = self.lock().slots.get_mut(deck) {
            slot.set_grid(grid);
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
        // A jump from just before the press must not turn the sync set after it off again.
        st.settle(deck);
        match st.slots.get_mut(deck) {
            Some(slot) => {
                slot.set_enabled(on);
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
    /// when the user has not.
    pub fn step(&self, decks: &[SyncDeckState]) -> Vec<Option<f64>> {
        let mut st = self.lock();
        st.observe(decks);
        (0..decks.len())
            .map(|d| {
                let decision = st.decide(decks, d)?;
                st.hold(d, &decision, decks[d].playing);
                Some(follower_rate(&decision, decks[d].playing))
            })
            .collect()
    }

    /// Convenience for real decks (same order as the grids). `None` entries are skipped.
    pub fn apply(&self, decks: &[Option<&Deck>]) {
        let states: Vec<SyncDeckState> = decks
            .iter()
            .map(|d| match d {
                Some(d) => SyncDeckState {
                    position: d.position_frames(),
                    rate: d.rate(),
                    playing: d.is_playing(),
                },
                None => SyncDeckState::default(),
            })
            .collect();
        let rates = self.step(&states);
        for (rate, deck) in rates.iter().zip(decks) {
            if let (Some(rate), Some(deck)) = (rate, deck) {
                deck.set_rate(*rate);
            }
        }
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
}

/// Applies a decision: the matched tempo, plus a small nudge that closes the phase error.
fn follower_rate(decision: &SyncDecision, playing: bool) -> f64 {
    if !playing {
        // Phase is meaningless until the follower plays.
        return decision.base_rate;
    }
    let error = decision.steerable_error();
    let nudge = if error.abs() < DEADBAND {
        0.0
    } else {
        (PHASE_GAIN * error).clamp(-MAX_NUDGE, MAX_NUDGE)
    };
    decision.base_rate * (1.0 + nudge)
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
