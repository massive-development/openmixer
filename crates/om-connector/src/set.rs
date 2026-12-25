//! Where a DJ set starts and ends. The app has no "set" button, so it is read off the decks: a set
//! starts once something has kept playing and ends once everything has been stopped for a while.
//! One tracker serves the whole server, so every client sees the same boundaries.

use serde::Serialize;
use std::time::{Duration, Instant};

/// How long playback or silence must last to move a boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SetTiming {
    /// Shorter playback (a cue stab, a sound check blip) starts nothing.
    pub start_after: Duration,
    /// Shorter gaps (a restart, a few words on the mic) end nothing.
    pub end_after: Duration,
}

impl Default for SetTiming {
    fn default() -> Self {
        Self {
            start_after: Duration::from_secs(2),
            end_after: Duration::from_secs(60),
        }
    }
}

/// The `set` part of `/state`: the current set, else the last one.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SetInfo {
    pub active: bool,
    /// When playback began; also what tells one set from the next.
    pub started_at_ms: Option<u64>,
    /// When playback last stopped, not when the wait for more ran out.
    pub ended_at_ms: Option<u64>,
}

/// A moment on both clocks: one to measure with, one to report.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Moment {
    pub at: Instant,
    pub unix_ms: u64,
}

pub(crate) struct SetTracker {
    timing: SetTiming,
    info: SetInfo,
    /// Since when the decks have disagreed with `info.active`.
    since: Option<Moment>,
    closed: bool,
}

impl SetTracker {
    pub fn new(timing: SetTiming) -> Self {
        Self {
            timing,
            info: SetInfo::default(),
            since: None,
            closed: false,
        }
    }

    /// Takes one reading of whether any deck is playing.
    pub fn observe(&mut self, playing: bool, now: Moment) -> SetInfo {
        if self.closed || playing == self.info.active {
            self.since = None;
            return self.info;
        }
        let since = *self.since.get_or_insert(now);
        let needed = if playing {
            self.timing.start_after
        } else {
            self.timing.end_after
        };
        if now.at.saturating_duration_since(since.at) >= needed {
            self.turn(playing, since.unix_ms);
        }
        self.info
    }

    /// The server is stopping: a running set ends and no other starts.
    pub fn close(&mut self, now: Moment) -> SetInfo {
        if !self.closed && self.info.active {
            let ended = self.since.map_or(now.unix_ms, |s| s.unix_ms);
            self.turn(false, ended);
        }
        self.closed = true;
        self.info
    }

    fn turn(&mut self, active: bool, unix_ms: u64) {
        self.since = None;
        self.info.active = active;
        if active {
            self.info.started_at_ms = Some(unix_ms);
            self.info.ended_at_ms = None;
        } else {
            self.info.ended_at_ms = Some(unix_ms);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run() -> (SetTracker, impl Fn(u64) -> Moment) {
        let start = Instant::now();
        let at = move |s: u64| Moment {
            at: start + Duration::from_secs(s),
            unix_ms: 1_000 * s,
        };
        (SetTracker::new(SetTiming::default()), at)
    }

    #[test]
    fn short_playback_starts_nothing() {
        let (mut set, at) = run();
        assert!(!set.observe(true, at(0)).active);
        assert!(!set.observe(false, at(1)).active);
        assert!(!set.observe(true, at(10)).active);
        assert!(!set.observe(true, at(11)).active);
        let info = set.observe(true, at(12));
        assert_eq!((info.active, info.started_at_ms), (true, Some(10_000)));
    }

    #[test]
    fn a_set_ends_at_the_moment_playback_stopped() {
        let (mut set, at) = run();
        set.observe(true, at(0));
        set.observe(true, at(2));
        assert!(set.observe(false, at(100)).active);
        assert!(set.observe(true, at(150)).active, "a short gap");
        assert!(set.observe(false, at(200)).active);
        assert!(set.observe(false, at(259)).active);
        let ended = set.observe(false, at(260));
        assert_eq!(
            ended,
            SetInfo {
                active: false,
                started_at_ms: Some(0),
                ended_at_ms: Some(200_000),
            }
        );
        set.observe(true, at(300));
        let next = set.observe(true, at(302));
        assert_eq!(
            (next.started_at_ms, next.ended_at_ms),
            (Some(300_000), None)
        );
    }

    #[test]
    fn closing_ends_a_running_set_once() {
        let (mut set, at) = run();
        set.observe(true, at(0));
        set.observe(true, at(2));
        assert_eq!(set.close(at(10)).ended_at_ms, Some(10_000));
        assert_eq!(set.close(at(20)).ended_at_ms, Some(10_000));
        assert!(!set.observe(true, at(30)).active);
        assert!(!set.observe(true, at(40)).active);
    }

    #[test]
    fn closing_an_idle_server_reports_no_set() {
        let (mut set, at) = run();
        assert_eq!(set.close(at(1)), SetInfo::default());
    }
}
