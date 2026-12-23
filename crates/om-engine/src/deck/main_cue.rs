//! The deck's main cue point. Set and cleared from control threads, readable from any thread.

use std::sync::atomic::{AtomicI64, Ordering};

const UNSET: i64 = -1;

#[derive(Debug)]
pub struct MainCue {
    frame: AtomicI64,
}

impl Default for MainCue {
    fn default() -> Self {
        Self {
            frame: AtomicI64::new(UNSET),
        }
    }
}

impl MainCue {
    /// Stores `frame` (clamped to zero).
    pub fn set(&self, frame: i64) {
        self.frame.store(frame.max(0), Ordering::Relaxed);
    }

    pub fn clear(&self) {
        self.frame.store(UNSET, Ordering::Relaxed);
    }

    pub fn get(&self) -> Option<i64> {
        let value = self.frame.load(Ordering::Relaxed);
        (value != UNSET).then_some(value)
    }
}

#[cfg(test)]
mod tests {
    use super::MainCue;

    #[test]
    fn set_get_clear_and_clamp() {
        let cue = MainCue::default();
        assert_eq!(cue.get(), None);
        cue.set(-5);
        assert_eq!(cue.get(), Some(0), "negative frames clamp to zero");
        cue.set(1234);
        assert_eq!(cue.get(), Some(1234));
        cue.clear();
        assert_eq!(cue.get(), None);
    }
}
