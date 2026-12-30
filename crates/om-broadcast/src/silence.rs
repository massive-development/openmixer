//! Stands in for a mixer that stopped delivering, so the server keeps the source, a dropped
//! connection is still noticed and the user can be told.

use std::time::{Duration, Instant};

/// How long without audio before silence is sent in its place.
const SILENCE_AFTER: Duration = Duration::from_secs(3);
const STEP: Duration = Duration::from_millis(100);
/// A stalled worker must not catch up with a burst.
const MAX_OWED: Duration = Duration::from_secs(1);

pub(crate) struct Silence {
    heard: Instant,
    /// Silence has been sent up to here; `None` while audio arrives.
    filled: Option<Instant>,
}

impl Silence {
    pub fn new(now: Instant) -> Self {
        Self {
            heard: now,
            filled: None,
        }
    }

    /// Audio arrived.
    pub fn heard(&mut self, now: Instant) {
        self.heard = now;
        self.filled = None;
    }

    pub fn active(&self) -> bool {
        self.filled.is_some()
    }

    /// Interleaved stereo zero samples owed at `rate`, once audio has been missing long enough.
    pub fn owed(&mut self, now: Instant, rate: u32) -> Option<usize> {
        if now.saturating_duration_since(self.heard) < SILENCE_AFTER {
            return None;
        }
        let filled = *self.filled.get_or_insert(now - STEP);
        let owed = now.saturating_duration_since(filled);
        if owed < STEP {
            return None;
        }
        self.filled = Some(now);
        let frames = owed.min(MAX_OWED).as_secs_f64() * f64::from(rate);
        Some(frames as usize * 2)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silence_starts_after_a_gap_and_keeps_real_time() {
        let start = Instant::now();
        let mut silence = Silence::new(start);
        let at = |ms| start + Duration::from_millis(ms);
        assert_eq!(silence.owed(at(2_999), 48_000), None);
        assert!(!silence.active());
        assert_eq!(silence.owed(at(3_000), 48_000), Some(9_600));
        assert!(silence.active());
        assert_eq!(silence.owed(at(3_050), 48_000), None, "not yet a step");
        assert_eq!(silence.owed(at(3_200), 48_000), Some(19_200));
        assert_eq!(
            silence.owed(at(9_000), 48_000),
            Some(96_000),
            "at most a second"
        );
        silence.heard(at(9_000));
        assert!(!silence.active());
        assert_eq!(silence.owed(at(9_500), 48_000), None);
    }
}
