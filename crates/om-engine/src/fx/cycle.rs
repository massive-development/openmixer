//! The phase of a beat-timed cycle (an LFO sweep, a gate period): the one place that turns a beat
//! position into a phase. With a beat to follow, cycles start on multiples of their length counted
//! from beat 0; without one the phase runs on at the last tempo.

use super::effect::FxContext;

/// Fastest the phase is pulled back to the grid, in cycles per second on top of its own speed. Half
/// a cycle, the most it can be off, takes a quarter of a second and bends a flanger by under 3 %.
const MAX_PULL: f64 = 2.0;
/// Time constant of the pull once the error is small.
const PULL_SEC: f64 = 0.02;

/// How the phase returns to the grid after a jump of the deck, the source or the cycle length.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Relock {
    /// At once: for an effect that smooths its own output, where a glide would only be late.
    Jump,
    /// At a bounded speed: for an effect whose output follows the phase directly.
    Glide,
}

/// Audio-thread phase of one effect's cycle, in `0.0..1.0`.
#[derive(Debug, Clone, Copy)]
pub struct BeatCycle {
    relock: Relock,
    phase: f64,
    step: f64,
    /// Nothing heard since the reset, so the phase may start anywhere.
    fresh: bool,
}

impl BeatCycle {
    pub fn new(relock: Relock) -> Self {
        Self {
            relock,
            phase: 0.0,
            step: 0.0,
            fresh: true,
        }
    }

    pub fn reset(&mut self) {
        *self = Self::new(self.relock);
    }

    /// Call once per `render`, before the first [`Self::next_phase`]. `beats` is the cycle length.
    pub fn begin(&mut self, ctx: &FxContext, beats: f64, frames: usize) {
        self.step = 1.0 / (beats * ctx.samples_per_beat);
        if let Some(at) = ctx.beat {
            self.step = at.per_sample / beats;
            let target = wrap(at.beat / beats);
            if self.fresh || self.relock == Relock::Jump {
                self.phase = target;
            } else {
                self.step += pull(target - self.phase, frames, ctx.sample_rate);
            }
        }
        self.fresh = false;
    }

    /// Phase of the current sample; moves on to the next.
    pub fn next_phase(&mut self) -> f64 {
        let phase = self.phase;
        self.phase = wrap(phase + self.step);
        phase
    }
}

/// Phase to add per sample to close `error`, the short way round.
fn pull(error: f64, frames: usize, sample_rate: f64) -> f64 {
    let shortest = error - error.round();
    // Never more than the whole error within one block, so a long block cannot overshoot.
    let samples = (PULL_SEC * sample_rate).max(frames as f64);
    let limit = MAX_PULL / sample_rate;
    (shortest / samples).clamp(-limit, limit)
}

/// `cycles` without its whole part. Rounding can give exactly 1 for a tiny negative, which is 0.
fn wrap(cycles: f64) -> f64 {
    let phase = cycles - cycles.floor();
    if phase < 1.0 {
        phase
    } else {
        0.0
    }
}
