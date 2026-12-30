//! Rides over a short span the decoder cannot read, unless the record was already stopping.

/// Hops of speed history: about 30 ms, long enough to see a brake.
const SPAN: usize = 7;
/// Speeds below this are close enough to a stop to stop at once.
const MIN_HELD_SPEED: f64 = 0.5;
/// A speed below this share of the one `SPAN` hops ago is falling towards zero.
const FALLING_SHARE: f64 = 0.8;
/// How long one bad stretch is bridged.
const SHORT_SECONDS: f64 = 0.04;
/// From this speed a loss is more likely a throw past the readable limit than a lifted needle.
const FAST_SPEED: f64 = 1.8;
/// How long a fast platter is bridged, while the input is still audible.
const FAST_SECONDS: f64 = 0.3;

#[derive(Debug, Default)]
pub(crate) struct Holdover {
    /// Newest last; only the first `filled` of the oldest end are unset.
    recent: [f64; SPAN],
    filled: usize,
    lost_for: f64,
}

impl Holdover {
    /// Notes a hop that was read.
    pub fn read(&mut self, speed: f64) {
        self.recent.rotate_left(1);
        self.recent[SPAN - 1] = speed;
        self.filled = (self.filled + 1).min(SPAN);
        self.lost_for = 0.0;
    }

    /// The speed to keep for a `step` that could not be read, if it should be bridged. `audible`
    /// is whether either channel still carries a signal.
    pub fn bridge(&mut self, step: f64, audible: bool) -> Option<f64> {
        let speed = self.last()?;
        self.lost_for += step;
        let limit = if audible && speed.abs() >= FAST_SPEED {
            FAST_SECONDS
        } else {
            SHORT_SECONDS
        };
        if self.lost_for <= limit + 1e-9 {
            return Some(speed);
        }
        *self = Self::default();
        None
    }

    /// The last speed, unless the platter was slow or braking.
    fn last(&self) -> Option<f64> {
        let oldest = *self.recent.get(SPAN - self.filled)?;
        let newest = self.recent[SPAN - 1];
        let steady = newest.abs() >= MIN_HELD_SPEED && newest.abs() >= FALLING_SHARE * oldest.abs();
        steady.then_some(newest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOP: f64 = 0.005;

    fn after(speeds: &[f64]) -> Holdover {
        let mut hold = Holdover::default();
        speeds.iter().for_each(|&s| hold.read(s));
        hold
    }

    fn bridged(hold: &mut Holdover, audible: bool) -> usize {
        std::iter::from_fn(|| hold.bridge(HOP, audible))
            .take(1_000)
            .count()
    }

    #[test]
    fn a_steady_record_is_bridged_for_forty_milliseconds() {
        assert_eq!(bridged(&mut after(&[1.0; 10]), true), 8);
        assert_eq!(bridged(&mut after(&[-1.0]), true), 8);
    }

    #[test]
    fn a_braking_or_slow_record_stops_at_once() {
        assert_eq!(bridged(&mut after(&[1.0, 0.95, 0.9, 0.8, 0.7]), true), 0);
        assert_eq!(bridged(&mut after(&[0.3; 8]), true), 0);
        assert_eq!(bridged(&mut after(&[]), true), 0);
    }

    #[test]
    fn a_thrown_record_is_bridged_longer_while_it_is_still_heard() {
        assert_eq!(bridged(&mut after(&[-2.4; 8]), true), 60);
        assert_eq!(bridged(&mut after(&[-2.4; 8]), false), 8);
    }

    #[test]
    fn a_good_hop_starts_the_allowance_again() {
        let mut hold = after(&[1.0; 8]);
        assert!(hold.bridge(0.03, true).is_some());
        hold.read(1.0);
        assert!(hold.bridge(0.03, true).is_some());
    }
}
