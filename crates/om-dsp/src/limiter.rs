//! Stereo-linked peak limiter: the gain drops at once when a frame would pass the ceiling and
//! recovers slowly. No lookahead, so it adds no latency and leaves audio under the ceiling alone.

/// Once this close to unity the gain snaps there, as smaller steps round away in `f32`.
const UNITY_SNAP: f32 = 0.999;

#[derive(Debug, Clone, Copy)]
pub struct PeakLimiter {
    ceiling: f32,
    release: f32,
    gain: f32,
}

impl PeakLimiter {
    /// `release_seconds` is the time constant of the recovery; a rate of zero recovers at once.
    pub fn new(sample_rate: f64, ceiling: f32, release_seconds: f64) -> Self {
        let release = if sample_rate > 0.0 {
            1.0 - (-1.0 / (release_seconds * sample_rate)).exp()
        } else {
            1.0
        };
        Self {
            ceiling,
            release: release as f32,
            gain: 1.0,
        }
    }

    /// Holds the block under the ceiling while `limiting`; otherwise only releases, leaving the
    /// block untouched once the gain is back to one. Does not allocate.
    pub fn process(&mut self, left: &mut [f32], right: &mut [f32], limiting: bool) {
        if !limiting && self.gain >= 1.0 {
            return;
        }
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            self.gain += (1.0 - self.gain) * self.release;
            if self.gain > UNITY_SNAP {
                self.gain = 1.0;
            }
            if limiting {
                let peak = l.abs().max(r.abs());
                if peak * self.gain > self.ceiling {
                    self.gain = self.ceiling / peak;
                }
            }
            // Rounding can leave the product a hair over, so the ceiling is also a hard bound.
            *l = bounded(*l * self.gain, limiting, self.ceiling);
            *r = bounded(*r * self.gain, limiting, self.ceiling);
        }
    }
}

fn bounded(sample: f32, limiting: bool, ceiling: f32) -> f32 {
    if limiting {
        sample.clamp(-ceiling, ceiling)
    } else {
        sample
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::SAMPLE_RATE;

    fn run(limiter: &mut PeakLimiter, value: f32, frames: usize) -> Vec<f32> {
        let mut left = vec![value; frames];
        let mut right = vec![-value; frames];
        limiter.process(&mut left, &mut right, true);
        assert!(left.iter().zip(&right).all(|(l, r)| *l == -*r), "linked");
        left
    }

    #[test]
    fn audio_under_the_ceiling_is_untouched() {
        let mut limiter = PeakLimiter::new(SAMPLE_RATE, 1.0, 0.2);
        for value in [0.0, 0.3, -0.999, 1.0] {
            assert!(run(&mut limiter, value, 64).iter().all(|&s| s == value));
        }
    }

    #[test]
    fn overs_are_held_at_the_ceiling_from_the_first_sample_and_released_slowly() {
        let mut limiter = PeakLimiter::new(SAMPLE_RATE, 1.0, 0.2);
        let loud = run(&mut limiter, 2.0, 256);
        assert!(loud.iter().all(|&s| s <= 1.0 && s > 0.999), "{}", loud[0]);
        let after = run(&mut limiter, 0.5, 480);
        assert!((after[0] - 0.25).abs() < 0.01, "the gain was held at half");
        assert!(after[479] > after[0] && after[479] < 0.5);
        let later = run(&mut limiter, 0.5, 96_000);
        assert_eq!(later[95_999], 0.5, "back to unity");
    }

    #[test]
    fn a_huge_value_never_passes_the_ceiling() {
        let mut limiter = PeakLimiter::new(SAMPLE_RATE, 0.9, 0.1);
        let mut left = vec![1.0e30, 3.7, -1234.5];
        let mut right = vec![0.0; 3];
        limiter.process(&mut left, &mut right, true);
        assert!(left.iter().all(|s| s.abs() <= 0.9), "{left:?}");
    }
}
