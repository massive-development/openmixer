//! Ableton Link output: OpenMixer leads a Link session's tempo and beat, and never follows it.
//!
//! [`LinkOutput`] wraps Ableton's library; [`Steer`] decides, without any network, when the session
//! is far enough from the deck to be moved. Control threads only: nothing here belongs on the audio
//! thread. Link carries timing only and is not a safety system.

mod steer;

pub use steer::{Beat, Session, Steer, Steering, MAX_BPM, MIN_BPM};

use rusty_link::{AblLink, SessionState};

/// Tempo of a new session until a deck leads it.
const START_BPM: f64 = 120.0;

/// Membership of the local network's Link session; dropping it leaves the session.
pub struct LinkOutput {
    link: AblLink,
    state: SessionState,
    steer: Steer,
}

impl LinkOutput {
    /// Joins the session on the local network, or starts one. This opens network sockets.
    pub fn join() -> Self {
        let output = Self::offline();
        output.link.enable(true);
        output
    }

    /// A session nobody else can join: no network, for tests.
    pub fn offline() -> Self {
        Self {
            link: AblLink::new(START_BPM),
            state: SessionState::new(),
            steer: Steer::default(),
        }
    }

    /// Other apps in the session.
    pub fn peers(&self) -> u64 {
        self.link.num_peers()
    }

    /// The session's tempo, which outlives the deck that set it.
    pub fn tempo(&mut self) -> f64 {
        self.link.capture_app_session_state(&mut self.state);
        self.state.tempo()
    }

    /// Moves the session to `beat`, which is heard `heard_in` microseconds from now. Returns
    /// whether anything had to change.
    pub fn lead(&mut self, beat: &Beat, heard_in: i64) -> bool {
        self.link.capture_app_session_state(&mut self.state);
        let now = self.link.clock_micros();
        let at = now.saturating_add(heard_in);
        let session = Session {
            bpm: self.state.tempo(),
            beat: self.state.beat_at_time(at, beat.beats_per_bar),
        };
        let Some(steering) = self.steer.step(now, session, beat) else {
            return false;
        };
        self.state.set_tempo(steering.bpm, at);
        if let Some(target) = steering.beat {
            self.state
                .force_beat_at_time(target, at, beat.beats_per_bar);
        }
        self.link.commit_app_session_state(&self.state);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads a steady deck until the session is moved to it.
    fn settle(output: &mut LinkOutput, beat: &Beat, heard_in: i64) -> bool {
        (0..200).any(|_| {
            let moved = output.lead(beat, heard_in);
            if !moved {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            moved
        })
    }

    #[test]
    fn the_session_takes_the_decks_tempo_and_bar() {
        let mut output = LinkOutput::offline();
        let beat = Beat {
            bpm: 128.0,
            beat: 6.5,
            beats_per_bar: 4.0,
            hold_phase: false,
        };
        assert!(!output.lead(&beat, 0), "not steady yet");
        assert!(settle(&mut output, &beat, 0));
        assert!((output.tempo() - 128.0).abs() < 0.01);
        let phase = output.state.phase_at_time(output.link.clock_micros(), 4.0);
        // A slow machine may let some time pass between the two reads.
        assert!((2.49..3.5).contains(&phase), "{phase}");
    }

    #[test]
    fn latency_places_the_beat_in_the_future() {
        let mut output = LinkOutput::offline();
        let beat = Beat {
            bpm: 120.0,
            beat: 4.0,
            beats_per_bar: 4.0,
            hold_phase: false,
        };
        assert!(settle(&mut output, &beat, 1_000_000));
        // Moved again, so the two readings of the clock bracket the change.
        let beat = Beat { beat: 6.0, ..beat };
        std::thread::sleep(std::time::Duration::from_millis(60));
        output.lead(&Beat { beat: 5.0, ..beat }, 1_000_000);
        std::thread::sleep(std::time::Duration::from_millis(60));
        let beat = Beat { beat: 4.0, ..beat };
        let before = output.link.clock_micros();
        assert!(output.lead(&beat, 1_000_000));
        let after = output.link.clock_micros();
        output.link.capture_app_session_state(&mut output.state);
        // One second is two beats, so the bar starts between these two moments.
        let start = output
            .state
            .time_at_beat(output.state.beat_at_time(after, 4.0).ceil(), 4.0);
        assert!(start >= before);
        let phase = |at| output.state.phase_at_time(at, 4.0);
        assert!(phase(before + 999_000) > 3.9);
        assert!(phase(after + 1_001_000) < 3.0);
    }
}
