//! What the user has done to a deck, as counters the sync layer compares from one control step to
//! the next: a pause and a play between two steps would be missed by watching the play flag alone.
//!
//! Threads: written and read by control threads only; the audio thread never touches it.

use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

/// Counters of the moves made on one deck. They only ever go up (and wrap).
#[derive(Debug, Default)]
pub struct DeckTouches {
    pauses: AtomicU32,
    plays: AtomicU32,
    jumps: AtomicU32,
    tempo: AtomicU32,
    loads: AtomicU32,
}

/// One reading of [`DeckTouches`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TouchCounts {
    /// A playing deck was paused. Running out at the end of the track is not a pause.
    pub pauses: u32,
    /// A stopped deck was started. The play press triggers a quick phase alignment.
    pub plays: u32,
    /// Seeks and hot cue jumps. Loop wraps, stem hand-overs and the end of slip are not jumps.
    pub jumps: u32,
    /// Moves of the deck's own tempo control. Rates that sync sets are not counted.
    pub tempo: u32,
    /// Tracks loaded or unloaded.
    pub loads: u32,
}

impl DeckTouches {
    pub fn read(&self) -> TouchCounts {
        TouchCounts {
            pauses: self.pauses.load(Relaxed),
            plays: self.plays.load(Relaxed),
            jumps: self.jumps.load(Relaxed),
            tempo: self.tempo.load(Relaxed),
            loads: self.loads.load(Relaxed),
        }
    }

    pub(super) fn paused(&self) {
        self.pauses.fetch_add(1, Relaxed);
    }

    pub(super) fn played(&self) {
        self.plays.fetch_add(1, Relaxed);
    }

    pub(super) fn jumped(&self) {
        self.jumps.fetch_add(1, Relaxed);
    }

    pub(super) fn tempo_moved(&self) {
        self.tempo.fetch_add(1, Relaxed);
    }

    pub(super) fn loaded(&self) {
        self.loads.fetch_add(1, Relaxed);
    }
}
