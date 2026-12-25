//! Plugin delay compensation (ADR 0007): a preallocated stereo delay with click-free changes.

/// Longest latency the engine compensates, in seconds. Anything beyond it plays late.
pub const MAX_COMPENSATION_SECONDS: f64 = 1.0;
/// Crossfade length when the delay changes, about 10 ms.
const FADE_FRAMES: usize = 512;

/// A stereo integer delay. Sized on the control thread; `process` never allocates.
#[derive(Debug, Default)]
pub(crate) struct CompDelay {
    ring: [Vec<f32>; 2],
    write: usize,
    delay: usize,
    previous: usize,
    fade_left: usize,
    /// Set once a block has run: the first one after `prepare` takes its delay without a fade.
    primed: bool,
}

impl CompDelay {
    /// Control thread: allocates for delays up to `max_delay` frames and clears.
    pub fn prepare(&mut self, max_delay: usize) {
        self.ring = [vec![0.0; max_delay + 1], vec![0.0; max_delay + 1]];
        self.write = 0;
        self.fade_left = 0;
        self.primed = false;
    }

    /// Audio thread. Delays the block by `target` frames, clamped to the prepared maximum. The
    /// history is kept even at zero delay, so a delay can grow without a gap.
    pub fn process(&mut self, left: &mut [f32], right: &mut [f32], target: usize) {
        let size = self.ring[0].len();
        if size == 0 {
            return;
        }
        self.retarget(target.min(size - 1));
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            self.ring[0][self.write] = *l;
            self.ring[1][self.write] = *r;
            let old = self.fade_left as f32 / FADE_FRAMES as f32;
            *l = self.blend(0, old);
            *r = self.blend(1, old);
            self.fade_left = self.fade_left.saturating_sub(1);
            self.write = if self.write + 1 == size {
                0
            } else {
                self.write + 1
            };
        }
    }

    /// A change during a fade waits for the fade to end, so the output never jumps.
    fn retarget(&mut self, target: usize) {
        if !self.primed {
            self.primed = true;
            self.delay = target;
        } else if self.fade_left == 0 && target != self.delay {
            self.previous = self.delay;
            self.delay = target;
            self.fade_left = FADE_FRAMES;
        }
    }

    /// The current tap, mixed with `old` parts of the previous one while a change fades.
    fn blend(&self, channel: usize, old: f32) -> f32 {
        let new = self.tap(channel, self.delay);
        if old == 0.0 {
            return new;
        }
        new + old * (self.tap(channel, self.previous) - new)
    }

    fn tap(&self, channel: usize, delay: usize) -> f32 {
        let ring = &self.ring[channel];
        let at = self.write + ring.len() - delay;
        ring[if at >= ring.len() {
            at - ring.len()
        } else {
            at
        }]
    }
}

/// The compensation bound in frames at `sample_rate`.
pub(crate) fn max_frames(sample_rate: f64) -> usize {
    (sample_rate * MAX_COMPENSATION_SECONDS).round() as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(delay: &mut CompDelay, input: &[f32], target: usize) -> Vec<f32> {
        let (mut l, mut r) = (input.to_vec(), input.to_vec());
        delay.process(&mut l, &mut r, target);
        assert_eq!(l, r);
        l
    }

    fn ramp(from: usize, len: usize) -> Vec<f32> {
        (from..from + len).map(|n| n as f32).collect()
    }

    #[test]
    fn delays_by_the_target_across_block_boundaries() {
        let mut delay = CompDelay::default();
        delay.prepare(8);
        assert_eq!(run(&mut delay, &ramp(1, 4), 3), [0.0, 0.0, 0.0, 1.0]);
        assert_eq!(run(&mut delay, &ramp(5, 4), 3), [2.0, 3.0, 4.0, 5.0]);
    }

    #[test]
    fn a_delay_beyond_the_bound_is_clamped() {
        let mut delay = CompDelay::default();
        delay.prepare(4);
        let out = run(&mut delay, &ramp(1, 6), 100);
        assert_eq!(out, [0.0, 0.0, 0.0, 0.0, 1.0, 2.0]);
    }

    #[test]
    fn a_change_crossfades_from_history_without_a_jump() {
        let mut delay = CompDelay::default();
        delay.prepare(1000);
        run(&mut delay, &ramp(0, 2000), 0);
        let out = run(&mut delay, &ramp(2000, FADE_FRAMES + 8), 100);
        assert_eq!(out[0], 2000.0, "starts on the old delay");
        assert!(out.windows(2).all(|w| (w[1] - w[0]).abs() < 2.0), "no step");
        assert_eq!(out[FADE_FRAMES], (2000 + FADE_FRAMES - 100) as f32);
    }

    #[test]
    fn unprepared_is_a_pass_through() {
        let out = run(&mut CompDelay::default(), &ramp(1, 3), 2);
        assert_eq!(out, [1.0, 2.0, 3.0]);
    }
}
