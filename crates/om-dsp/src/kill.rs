//! The extra stage that turns the lowest EQ setting into a real kill. A shelf or a peak at
//! -48 dB still leaks near its corner, so the band is split off with 24 dB/octave
//! Linkwitz-Riley filters, crossfaded in and out to stay free of clicks.

use crate::biquad::{design_high_pass, design_low_pass, Biquad, BiquadCoeffs};

/// Length of the crossfade into and out of a kill.
const FADE_SECONDS: f64 = 0.01;
const Q: f32 = std::f32::consts::FRAC_1_SQRT_2;

/// What is left once the band is gone.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Keep {
    /// Everything above this frequency.
    Above(f32),
    /// Everything below this frequency.
    Below(f32),
    /// Everything below the first and above the second.
    Outside(f32, f32),
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct BandKill {
    keep: Keep,
    engaged: bool,
    /// How much of the filtered signal is heard, 0 (bypass) to 1.
    amount: f32,
    step: f32,
    /// Two cascaded sections each; `upper` is only used by [`Keep::Outside`].
    lower: [Biquad; 2],
    upper: [Biquad; 2],
}

impl BandKill {
    pub(crate) fn new(keep: Keep) -> Self {
        Self {
            keep,
            engaged: false,
            amount: 0.0,
            step: 1.0,
            lower: [Biquad::new(); 2],
            upper: [Biquad::new(); 2],
        }
    }

    pub(crate) fn prepare(&mut self, sample_rate: f32) {
        let limit = |hz: f32| hz.min(sample_rate * 0.45);
        let low_pass = |hz| design_low_pass(sample_rate, limit(hz), Q);
        let high_pass = |hz| design_high_pass(sample_rate, limit(hz), Q);
        let (lower, upper) = match self.keep {
            Keep::Above(hz) => (high_pass(hz), BiquadCoeffs::default()),
            Keep::Below(hz) => (low_pass(hz), BiquadCoeffs::default()),
            Keep::Outside(below, above) => (low_pass(below), high_pass(above)),
        };
        for (first, second) in self.lower.iter_mut().zip(&mut self.upper) {
            first.set_coeffs(lower);
            second.set_coeffs(upper);
        }
        self.step = (1.0 / (FADE_SECONDS * f64::from(sample_rate))).min(1.0) as f32;
        self.amount = 0.0;
        self.reset();
    }

    pub(crate) fn set_engaged(&mut self, engaged: bool) {
        self.engaged = engaged;
    }

    fn reset(&mut self) {
        for section in self.lower.iter_mut().chain(&mut self.upper) {
            section.reset();
        }
    }

    /// Filters a stereo block in place; a no-op (bit for bit) while bypassed. Does not allocate.
    pub(crate) fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        if !self.engaged && self.amount <= 0.0 {
            self.reset();
            return;
        }
        let start = self.amount;
        self.amount = self.channel(0, left, start);
        self.channel(1, right, start);
        for section in self.lower.iter_mut().chain(&mut self.upper) {
            section.flush();
        }
    }

    /// One channel from crossfade position `amount`; returns where it ended.
    fn channel(&mut self, channel: usize, samples: &mut [f32], mut amount: f32) -> f32 {
        let target = if self.engaged { 1.0 } else { 0.0 };
        for x in samples {
            amount += (target - amount).clamp(-self.step, self.step);
            let wet = self.wet(channel, *x);
            *x = if amount >= 1.0 {
                wet
            } else {
                *x + (wet - *x) * amount
            };
        }
        amount
    }

    fn wet(&mut self, channel: usize, x: f32) -> f32 {
        let cascade = |sections: &mut [Biquad; 2]| {
            let once = sections[0].process_sample(channel, x);
            sections[1].process_sample(channel, once)
        };
        match self.keep {
            Keep::Outside(..) => cascade(&mut self.lower) + cascade(&mut self.upper),
            _ => cascade(&mut self.lower),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{BLOCK, FRAMES, SAMPLE_RATE};
    use om_testing::signals::sine_amp;

    #[test]
    fn engaging_and_releasing_crossfades_without_a_click() {
        let mut kill = BandKill::new(Keep::Above(250.0));
        kill.prepare(SAMPLE_RATE as f32);
        let input = sine_amp(60.0, 0.5, SAMPLE_RATE, FRAMES);
        let mut left = input.clone();
        let mut right = input.clone();
        let blocks = left.chunks_mut(BLOCK).zip(right.chunks_mut(BLOCK));
        for (i, (l, r)) in blocks.enumerate() {
            kill.set_engaged((8..20).contains(&i));
            kill.process(l, r);
        }
        let step = |x: &[f32]| {
            x.windows(2)
                .map(|w| (w[1] - w[0]).abs())
                .fold(0.0, f32::max)
        };
        assert_eq!(left, right);
        assert!(step(&left) < 2.0 * step(&input), "{}", step(&left));
        assert_eq!(left[..BLOCK * 8], input[..BLOCK * 8], "bypass is bit exact");
        assert_eq!(
            left[BLOCK * 24..],
            input[BLOCK * 24..],
            "and exact again after"
        );
        let held = &left[BLOCK * 16..BLOCK * 20];
        assert!(held.iter().all(|s| s.abs() < 0.01), "killed while engaged");
    }
}
