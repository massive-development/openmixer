//! A flywheel between the deck position and the LTC generator: block-to-block position jitter must
//! not tear bit cells, while seeks and loops must be followed at once.

/// Disagreement beyond this is a jump.
const JUMP_SECONDS: f64 = 0.02;
/// Share of the remaining error taken up per block.
const SLEW: f64 = 0.1;

#[derive(Debug, Default)]
pub struct Flywheel {
    next: Option<f64>,
}

impl Flywheel {
    /// Where a block of `len` samples should start and how far each sample advances, given where the
    /// deck says it starts (`measured`) and its `step` per sample.
    pub fn follow(&mut self, measured: f64, step: f64, len: usize) -> (f64, f64) {
        let len = len.max(1) as f64;
        let (start, step) = match self.next {
            Some(next) if (measured - next).abs() < JUMP_SECONDS => {
                (next, step + (measured - next) * SLEW / len)
            }
            _ => (measured, step),
        };
        self.next = Some(start + step * len);
        (start, step)
    }

    pub fn reset(&mut self) {
        self.next = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jitter_is_smoothed_and_a_jump_is_followed() {
        let mut wheel = Flywheel::default();
        let (start, step) = wheel.follow(1.0, 0.001, 100);
        assert_eq!((start, step), (1.0, 0.001));
        let (start, step) = wheel.follow(1.101, 0.001, 100);
        assert_eq!(start, 1.1);
        assert!(step > 0.001 && step < 0.00101);
        assert_eq!(wheel.follow(30.0, 0.001, 100).0, 30.0);
        assert_eq!(wheel.follow(2.0, 0.001, 100).0, 2.0);
    }
}
