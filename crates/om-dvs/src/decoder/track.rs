//! Turns noisy absolute fixes and speed readings into a stable needle position.

/// A fix this close to the prediction is blended; further away it needs confirming.
const BLEND_SECONDS: f64 = 0.5;
/// Unconfirmed fixes must agree this closely to move the needle.
const AGREE_SECONDS: f64 = 0.25;
/// Fixes in agreement needed to move the needle; neighbours share most of their audio.
const CONFIRM_FIXES: u32 = 4;
/// Smallest weight of a new fix: the speed is far steadier than one fix, so average long.
const MIN_BLEND: f64 = 0.02;
/// Signal loss after which the old position no longer counts as current.
const FIX_GRACE_SECONDS: f64 = 0.2;

#[derive(Default)]
pub(crate) struct Tracker {
    pub position: f64,
    pub has_fix: bool,
    pending: Option<(f64, u32)>,
    blended: u32,
    lost_for: f64,
}

impl Tracker {
    /// Dead-reckons one step with a valid speed.
    pub fn advance(&mut self, delta: f64, vinyl_length: f64) {
        self.lost_for = 0.0;
        if self.has_fix {
            self.position = (self.position + delta).clamp(0.0, vinyl_length);
        }
        self.pending = self.pending.map(|(p, n)| (p + delta, n));
    }

    /// The position is held; a long loss forces a new confirmation.
    pub fn lose(&mut self, seconds: f64) {
        self.lost_for += seconds;
        self.pending = None;
        if self.lost_for > FIX_GRACE_SECONDS {
            self.has_fix = false;
        }
    }

    pub fn fix(&mut self, fix: f64) {
        if self.has_fix && (fix - self.position).abs() <= BLEND_SECONDS {
            self.blend(fix);
        } else {
            self.confirm(fix);
        }
    }

    /// A running mean after a jump, then a slow follower.
    fn blend(&mut self, fix: f64) {
        self.blended = self.blended.saturating_add(1);
        let weight = (1.0 / f64::from(self.blended)).max(MIN_BLEND);
        self.position += weight * (fix - self.position);
        self.pending = None;
    }

    fn confirm(&mut self, fix: f64) {
        let (mean, count) = match self.pending {
            Some((p, n)) if (fix - p).abs() <= AGREE_SECONDS => {
                (p + (fix - p) / f64::from(n + 1), n + 1)
            }
            _ => (fix, 1),
        };
        if count >= CONFIRM_FIXES {
            self.position = mean;
            self.has_fix = true;
            self.blended = count;
            self.pending = None;
        } else {
            self.pending = Some((mean, count));
        }
    }
}
