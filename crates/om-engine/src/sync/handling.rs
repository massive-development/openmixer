//! The one definition of a deck the user is handling.
//!
//! A deck is being handled for [`HANDLING_HOLD`] seconds after the last of:
//! - a **playhead** move: a seek, a hot cue jump, or a track loaded or unloaded;
//! - a **tempo** move: its own tempo control was moved (not a rate that sync set).
//!
//! Play, pause, loops, slip, EQ and faders are not handling: they leave the beat where it was.
//! Phase correction is held while either deck's playhead is in hand, so sync does not chase a
//! seek or hot cue run; a play press, a new grid or turning sync on triggers alignment once.
//! The engine has no jog or scratch input yet; when it does, it belongs here as a playhead move.

/// Seconds a deck counts as handled after the last touch. Longer than the gap between two presses
/// of a hot cue run, short enough that a deck let go can lead again on the next bar.
pub(super) const HANDLING_HOLD: f64 = 1.0;

/// When the user last moved a deck, on the sync clock.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Handling {
    playhead: Option<f64>,
    tempo: Option<f64>,
}

impl Handling {
    pub fn move_playhead(&mut self, now: f64) {
        self.playhead = Some(now);
    }

    pub fn move_tempo(&mut self, now: f64) {
        self.tempo = Some(now);
    }

    /// The deck's position is in the user's hands.
    pub fn is_moving_playhead(&self, now: f64) -> bool {
        recent(self.playhead, now)
    }

    /// The user has the deck in hand, in either way.
    pub fn is_handled(&self, now: f64) -> bool {
        self.is_moving_playhead(now) || recent(self.tempo, now)
    }
}

fn recent(at: Option<f64>, now: f64) -> bool {
    at.is_some_and(|at| now - at < HANDLING_HOLD)
}
