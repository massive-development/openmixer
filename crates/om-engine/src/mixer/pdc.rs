//! Plugin delay compensation (ADR 0007): a preallocated stereo delay with click-free changes.

/// Longest latency the engine compensates, in seconds. Anything beyond it plays late.
pub const MAX_COMPENSATION_SECONDS: f64 = 1.0;
/// Crossfade length when the delay changes, about 10 ms.
const FADE_FRAMES: usize = 512;
/// Ring frames beyond the longest delay, so a block is copied in large pieces even at the bound.
const SPARE_FRAMES: usize = 4_096;

/// A stereo integer delay. Sized on the control thread; `process` never allocates.
#[derive(Debug, Default)]
pub(crate) struct CompDelay {
    ring: [Vec<f32>; 2],
    write: usize,
    max_delay: usize,
    delay: usize,
    previous: usize,
    fade_left: usize,
    /// Set once a block has run: the first one after `prepare` takes its delay without a fade.
    primed: bool,
}

impl CompDelay {
    /// Control thread: allocates for delays up to `max_delay` frames and clears.
    pub fn prepare(&mut self, max_delay: usize) {
        let size = max_delay + SPARE_FRAMES;
        self.ring = [vec![0.0; size], vec![0.0; size]];
        self.max_delay = max_delay;
        self.write = 0;
        self.fade_left = 0;
        self.primed = false;
    }

    /// Audio thread. Delays the block by `target` frames, clamped to the prepared maximum. The
    /// history is kept even at zero delay, so a delay can grow without a gap.
    pub fn process(&mut self, left: &mut [f32], right: &mut [f32], target: usize) {
        if self.ring[0].is_empty() {
            return;
        }
        self.retarget(target.min(self.max_delay));
        let fading = self.fade_left.min(left.len()).min(right.len());
        let (fade_l, left) = left.split_at_mut(fading);
        let (fade_r, right) = right.split_at_mut(fading);
        self.crossfade(fade_l, fade_r);
        self.steady(left, right);
    }

    /// Per frame, while a delay change fades in.
    fn crossfade(&mut self, left: &mut [f32], right: &mut [f32]) {
        let size = self.ring[0].len();
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            self.ring[0][self.write] = *l;
            self.ring[1][self.write] = *r;
            let old = self.fade_left as f32 / FADE_FRAMES as f32;
            *l = self.blend(0, old);
            *r = self.blend(1, old);
            self.fade_left -= 1;
            self.write = (self.write + 1) % size;
        }
    }

    /// The usual case: whole pieces copied in and, when there is a delay, back out.
    fn steady(&mut self, left: &mut [f32], right: &mut [f32]) {
        let size = self.ring[0].len();
        // A longer piece would overwrite history it has yet to read.
        let step = size - self.delay;
        for (l, r) in left.chunks_mut(step).zip(right.chunks_mut(step)) {
            let frames = l.len();
            let read = (self.write + size - self.delay) % size;
            for (ring, block) in self.ring.iter_mut().zip([l, r]) {
                copy_in(ring, self.write, block);
                if self.delay > 0 {
                    copy_out(ring, read, block);
                }
            }
            self.write = (self.write + frames) % size;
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

/// Writes `block` into the ring from `at`, wrapping once.
fn copy_in(ring: &mut [f32], at: usize, block: &[f32]) {
    let head = block.len().min(ring.len() - at);
    ring[at..at + head].copy_from_slice(&block[..head]);
    ring[..block.len() - head].copy_from_slice(&block[head..]);
}

/// Reads `block` out of the ring from `at`, wrapping once.
fn copy_out(ring: &[f32], at: usize, block: &mut [f32]) {
    let head = block.len().min(ring.len() - at);
    let (first, rest) = block.split_at_mut(head);
    first.copy_from_slice(&ring[at..at + head]);
    rest.copy_from_slice(&ring[..rest.len()]);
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
    fn blocks_of_any_size_keep_the_delay_across_ring_wraps() {
        let mut delay = CompDelay::default();
        delay.prepare(64);
        let mut fed = 0;
        for block in [1, 63, 500, SPARE_FRAMES + 200, 7, 3 * SPARE_FRAMES, 64] {
            let out = run(&mut delay, &ramp(fed + 1, block), 64);
            let want = |n: usize| (fed + n + 1).saturating_sub(64) as f32;
            assert!(
                out.iter().enumerate().all(|(n, &v)| v == want(n)),
                "{block}"
            );
            fed += block;
        }
    }

    #[test]
    fn unprepared_is_a_pass_through() {
        let out = run(&mut CompDelay::default(), &ramp(1, 3), 2);
        assert_eq!(out, [1.0, 2.0, 3.0]);
    }
}
