//! When to move a Link session, and by how much. Pure, so it is tested without a network.
//!
//! Every change is sent to every peer, and the deck clock is read with a few milliseconds of
//! jitter. So small errors are averaged and only a lasting one is corrected, while a seek is
//! followed at once. A new tempo is followed only once it has held, so a deck that slows to a
//! stop or is scratched does not drag the session with it.

/// The tempo range Link itself supports.
pub const MIN_BPM: f64 = 20.0;
pub const MAX_BPM: f64 = 999.0;

/// Tempo differences below this are left alone.
const BPM_SLACK: f64 = 0.02;
/// An averaged error above this is corrected.
const SLACK_SECONDS: f64 = 0.004;
/// An error above this is a jump, not jitter.
const JUMP_SECONDS: f64 = 0.05;
/// Time the average looks back over.
const AVERAGE_SECONDS: f64 = 0.15;
/// At most 20 changes a second.
const MIN_GAP_MICROS: i64 = 50_000;
/// A tempo is followed once it has stayed within [`STEADY_SHARE`] of itself this long.
const STEADY_MICROS: i64 = 200_000;
const STEADY_SHARE: f64 = 0.01;
/// Longer than this between readings and what was steady is no longer known to be.
const READING_GAP_MICROS: i64 = 100_000;

/// What the leading deck plays.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Beat {
    /// Tempo as heard, tempo fader included.
    pub bpm: f64,
    /// Beats since the grid's first downbeat; may be negative.
    pub beat: f64,
    pub beats_per_bar: f64,
    /// Follow the tempo only, as in a loop too short to hold a bar.
    pub hold_phase: bool,
}

impl Beat {
    /// Whether Link can carry this. A scratching deck is mostly outside the range.
    pub fn usable(&self) -> bool {
        (MIN_BPM..=MAX_BPM).contains(&self.bpm)
            && self.beat.is_finite()
            && self.beats_per_bar >= 1.0
    }
}

/// Where the session is at the moment the deck's beat is heard.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Session {
    pub bpm: f64,
    pub beat: f64,
}

/// A change to the session.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Steering {
    pub bpm: f64,
    /// The new beat, or `None` to keep the running one.
    pub beat: Option<f64>,
}

#[derive(Debug, Default)]
pub struct Steer {
    /// Averaged error in seconds, and when it was last fed.
    average: Option<(f64, i64)>,
    changed_at: Option<i64>,
    steady: Option<Steady>,
}

/// The tempo the deck has held, since when, and when it was last read.
#[derive(Debug, Clone, Copy)]
struct Steady {
    bpm: f64,
    since: i64,
    read: i64,
}

impl Steer {
    /// `now` is in microseconds and must not go backwards.
    pub fn step(&mut self, now: i64, session: Session, want: &Beat) -> Option<Steering> {
        if !want.usable() || !self.held(now, want.bpm) {
            self.average = None;
            return None;
        }
        let error = bar_error(session.beat, want.beat, want.beats_per_bar);
        let seconds = error * 60.0 / want.bpm;
        let average = self.feed(now, seconds);
        let shift = if want.hold_phase {
            None
        } else if seconds.abs() > JUMP_SECONDS {
            Some(error)
        } else if average.abs() > SLACK_SECONDS {
            Some(average * want.bpm / 60.0)
        } else {
            None
        };
        let retune = (session.bpm - want.bpm).abs() > BPM_SLACK;
        let resting = self
            .changed_at
            .is_some_and(|at| now.saturating_sub(at) < MIN_GAP_MICROS);
        if resting || (shift.is_none() && !retune) {
            return None;
        }
        self.changed_at = Some(now);
        if shift.is_some() {
            self.average = Some((0.0, now));
        }
        Some(Steering {
            bpm: want.bpm,
            beat: shift.map(|beats| session.beat + beats),
        })
    }

    /// Whether `bpm` has been held long enough to be a tempo, not a spin-up, brake or scratch.
    fn held(&mut self, now: i64, bpm: f64) -> bool {
        let kept = self.steady.filter(|s| {
            now.saturating_sub(s.read) <= READING_GAP_MICROS
                && (bpm - s.bpm).abs() <= s.bpm * STEADY_SHARE
        });
        let steady = match kept {
            Some(s) => Steady { read: now, ..s },
            None => Steady {
                bpm,
                since: now,
                read: now,
            },
        };
        self.steady = Some(steady);
        now.saturating_sub(steady.since) >= STEADY_MICROS
    }

    fn feed(&mut self, now: i64, seconds: f64) -> f64 {
        let value = match self.average {
            // From zero, so one late reading at the start is not taken for an error.
            None => 0.0,
            Some((_, _)) if seconds.abs() > JUMP_SECONDS => 0.0,
            Some((old, at)) => {
                let elapsed = now.saturating_sub(at).max(0) as f64 / 1e6;
                old + (seconds - old) * (1.0 - (-elapsed / AVERAGE_SECONDS).exp())
            }
        };
        self.average = Some((value, now));
        value
    }
}

/// Beats from `session` to the nearest beat at `want`'s place in the bar: at most half a bar.
fn bar_error(session: f64, want: f64, beats_per_bar: f64) -> f64 {
    let error = (want - session).rem_euclid(beats_per_bar);
    if error > beats_per_bar / 2.0 {
        error - beats_per_bar
    } else {
        error
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TICK: i64 = 5_000;

    /// A session that runs like Link does and takes the steering given to it.
    struct Bench {
        steer: Steer,
        session: Session,
        now: i64,
        changes: usize,
    }

    impl Bench {
        fn new(bpm: f64) -> Self {
            Self {
                steer: Steer::default(),
                session: Session { bpm, beat: 0.0 },
                now: 0,
                changes: 0,
            }
        }

        fn tick(&mut self, want: &Beat) {
            if let Some(s) = self.steer.step(self.now, self.session, want) {
                self.changes += 1;
                self.session.bpm = s.bpm;
                self.session.beat = s.beat.unwrap_or(self.session.beat);
            }
            self.now += TICK;
            self.session.beat += self.session.bpm / 60.0 * TICK as f64 / 1e6;
        }

        /// Plays `seconds` of a deck from `beat`; returns the beat it ends on.
        fn play(&mut self, bpm: f64, mut beat: f64, seconds: f64, jitter: f64) -> f64 {
            for i in 0..(seconds * 1e6 / TICK as f64) as usize {
                let wobble = if i % 2 == 0 { jitter } else { -jitter };
                self.tick(&at(bpm, beat + wobble * bpm / 60.0));
                beat += bpm / 60.0 * TICK as f64 / 1e6;
            }
            beat
        }

        fn error(&self, beat: f64) -> f64 {
            bar_error(self.session.beat, beat, 4.0).abs()
        }
    }

    fn at(bpm: f64, beat: f64) -> Beat {
        Beat {
            bpm,
            beat,
            beats_per_bar: 4.0,
            hold_phase: false,
        }
    }

    #[test]
    fn a_steady_deck_is_left_alone_once_matched() {
        let mut bench = Bench::new(120.0);
        let beat = bench.play(128.0, 65.5, 20.0, 0.006);
        // The first reading may be a jittered one, which the average then puts right.
        assert!(bench.changes <= 2, "{}", bench.changes);
        assert!(bench.error(beat) < 0.02, "{}", bench.error(beat));
    }

    #[test]
    fn a_deck_slowing_to_a_stop_leaves_the_tempo() {
        let mut bench = Bench::new(120.0);
        let mut beat = bench.play(128.0, 0.0, 1.0, 0.0);
        // A one second brake, then a three second one.
        for seconds in [1.0, 3.0] {
            let ticks = (seconds * 1e6 / TICK as f64) as usize;
            for i in 0..ticks {
                let bpm = 128.0 * (1.0 - i as f64 / ticks as f64);
                bench.tick(&at(bpm, beat));
                beat += bpm / 60.0 * TICK as f64 / 1e6;
            }
            assert!(bench.session.bpm > 126.0, "{}", bench.session.bpm);
            beat = bench.play(128.0, beat, 1.0, 0.0);
        }
    }

    #[test]
    fn a_new_tempo_is_followed_once_it_has_held() {
        let mut bench = Bench::new(120.0);
        let beat = bench.play(128.0, 0.0, 0.19, 0.0);
        assert_eq!(bench.changes, 0);
        let beat = bench.play(128.0, beat, 0.05, 0.0);
        assert_eq!(bench.session.bpm, 128.0);
        // A fader move of a few percent, then held.
        let beat = bench.play(132.0, beat, 0.1, 0.0);
        assert_eq!(bench.session.bpm, 128.0);
        bench.play(132.0, beat, 0.15, 0.0);
        assert_eq!(bench.session.bpm, 132.0);
    }

    #[test]
    fn a_scratch_is_never_followed() {
        let mut bench = Bench::new(120.0);
        for i in 0..500 {
            let bpm = 128.0 + 100.0 * (f64::from(i) * 0.1).sin();
            bench.tick(&at(bpm.max(30.0), f64::from(i) * 0.01));
        }
        assert_eq!((bench.changes, bench.session.bpm), (0, 120.0));
    }

    #[test]
    fn a_seek_moves_the_bar_at_once_and_a_whole_bar_does_not() {
        let mut bench = Bench::new(120.0);
        let beat = bench.play(120.0, 0.0, 1.0, 0.0);
        let changes = bench.changes;
        let beat = bench.play(120.0, beat + 16.0, 1.0, 0.0);
        assert_eq!(bench.changes, changes);
        let beat = bench.play(120.0, beat + 1.0, 0.1, 0.0);
        assert_eq!(bench.changes, changes + 1);
        assert!(bench.error(beat) < 0.01);
    }

    #[test]
    fn slow_drift_is_corrected_in_small_steps() {
        let mut bench = Bench::new(120.0);
        // Within the tempo slack, so only the beat can give it away.
        bench.session.bpm = 120.015;
        let mut beat = 0.0;
        for _ in 0..120_000 {
            bench.session.bpm = 120.015;
            bench.tick(&at(120.0, beat));
            beat += 0.01;
        }
        assert!(
            bench.changes > 0 && bench.changes < 100,
            "{}",
            bench.changes
        );
        assert!(bench.error(beat) < 0.02);
    }

    #[test]
    fn changes_are_limited_to_twenty_a_second() {
        let mut bench = Bench::new(120.0);
        // A seek on every reading.
        for i in 0..200 {
            bench.tick(&at(120.0, f64::from(i) * 1.7));
        }
        assert!((10..=20).contains(&bench.changes), "{}", bench.changes);
    }

    #[test]
    fn a_held_phase_follows_the_tempo_only() {
        let mut bench = Bench::new(120.0);
        let held = Beat {
            hold_phase: true,
            ..at(126.0, 2.0)
        };
        for _ in 0..50 {
            bench.tick(&held);
        }
        assert_eq!((bench.changes, bench.session.bpm), (1, 126.0));
    }

    #[test]
    fn unusable_decks_change_nothing() {
        let mut steer = Steer::default();
        let session = Session {
            bpm: 120.0,
            beat: 0.0,
        };
        for bpm in [0.0, -120.0, 2_000.0, f64::NAN] {
            assert_eq!(steer.step(0, session, &at(bpm, 1.0)), None, "{bpm}");
        }
        assert_eq!(steer.step(0, session, &at(120.0, f64::NAN)), None);
    }

    #[test]
    fn the_nearest_way_round_the_bar_is_taken() {
        assert_eq!(bar_error(0.0, 3.0, 4.0), -1.0);
        assert_eq!(bar_error(103.0, -4.0, 4.0), 1.0);
    }
}
