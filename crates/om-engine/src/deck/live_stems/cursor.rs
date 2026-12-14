//! One production stream of a live reader: its direction, the region it is in, what it froze on
//! entering an overlap, and its crossfade state. Pure logic over a window and a block of decoded
//! mix frames; runs on the decoder thread and never allocates, locks or waits.

use super::mixture::{Comp, Mixture, SETTLED};
use super::Tally;
use crate::deck::stem_window::{
    Direction, PinnedSegment, Region, SegmentGrid, StemWindow, WINDOW_FRAME_FLOATS,
};
use om_dsp::STEM_FRAME_FLOATS;

/// What every frame of one read shares.
pub(super) struct Env<'a> {
    pub window: &'a StemWindow,
    pub grid: SegmentGrid,
    /// Weight a crossfade moves per frame (1 / crossfade length).
    pub step: f64,
    pub crossfade: i64,
    pub track_len: i64,
}

/// Mix frames decoded for `[start, start + out.len())` and where the stem frames go.
pub(super) struct Block<'a> {
    pub start: i64,
    pub mix: &'a [[f32; 2]],
    /// Frames of `mix` that came from the decoder; the rest are silent in every bus.
    pub decoded: usize,
    pub out: &'a mut [[f32; STEM_FRAME_FLOATS]],
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Cursor {
    pub dir: Direction,
    /// Where the next contiguous read meets this stream: its start going forward, its end going
    /// backward.
    pub edge: i64,
    pub last_used: u64,
    pub active: bool,
    region: Option<Region>,
    /// Whether segments `c - 1` and `c` were there when the stream entered overlap `c`.
    frozen: [bool; 2],
    mixture: Mixture,
}

/// The segments a region can use, pinned for one stretch of frames.
struct Pins<'w> {
    c: u32,
    prev: Option<PinnedSegment<'w>>,
    cur: Option<PinnedSegment<'w>>,
}

impl<'w> Pins<'w> {
    fn take(window: &'w StemWindow, region: Region) -> Self {
        match region {
            Region::Body(c) => Self {
                c,
                prev: None,
                cur: window.pin(c),
            },
            Region::Overlap(c) => Self {
                c,
                prev: window.pin(c - 1),
                cur: window.pin(c),
            },
        }
    }

    fn segment(&self, s: u32) -> Option<&PinnedSegment<'w>> {
        if s == self.c {
            self.cur.as_ref()
        } else if s + 1 == self.c {
            self.prev.as_ref()
        } else {
            None
        }
    }

    fn can_play(&self, comp: Comp, region: Region) -> bool {
        match comp {
            Comp::Fallback => true,
            Comp::Seg(s) => self.segment(s).is_some(),
            Comp::Blend(b) => {
                region == Region::Overlap(b) && self.prev.is_some() && self.cur.is_some()
            }
        }
    }
}

/// The region's natural composition, and the composition to fade to before it runs out.
struct Plan {
    natural: Comp,
    lookahead: Option<(i64, Comp)>,
}

impl Plan {
    fn target_at(&self, frame: i64, dir: Direction) -> Comp {
        match self.lookahead {
            Some((mark, comp)) if dir.reached(frame, mark) => comp,
            _ => self.natural,
        }
    }
}

impl Cursor {
    pub(super) const IDLE: Self = Self {
        dir: Direction::Forward,
        edge: 0,
        last_used: 0,
        active: false,
        region: None,
        frozen: [false; 2],
        mixture: Mixture::empty(Direction::Forward),
    };

    /// A new stream after a reposition; it starts on its target with no crossfade.
    pub(super) fn new(dir: Direction) -> Self {
        Self {
            dir,
            active: true,
            mixture: Mixture::empty(dir),
            ..Self::IDLE
        }
    }

    /// True when a read of `[from, end)` carries on where this stream stopped.
    pub(super) fn continues(&self, from: i64, end: i64) -> bool {
        self.active
            && match self.dir {
                Direction::Forward => self.edge == from,
                Direction::Backward => self.edge == end,
            }
    }

    /// Marks a read of `[from, end)` as this stream's latest.
    pub(super) fn touch(&mut self, from: i64, end: i64, now: u64) {
        self.last_used = now;
        self.edge = match self.dir {
            Direction::Forward => end,
            Direction::Backward => from,
        };
    }

    /// Fills `block.out` frame by frame in this stream's direction, one region at a time.
    pub(super) fn compose(&mut self, env: &Env<'_>, block: &mut Block<'_>, tally: &mut Tally) {
        let n = block.out.len() as i64;
        let mut done = 0;
        while done < n {
            let first = match self.dir {
                Direction::Forward => block.start + done,
                Direction::Backward => block.start + n - 1 - done,
            };
            let region = env.grid.region_at(first);
            let count = self.frames_left_in(env, region, first).min(n - done);
            self.compose_run(env, block, region, first, count, tally);
            done += count;
        }
    }

    fn frames_left_in(&self, env: &Env<'_>, region: Region, frame: i64) -> i64 {
        let (lo, hi) = env.grid.bounds(region);
        match self.dir {
            Direction::Forward => hi - frame,
            Direction::Backward => frame - lo + 1,
        }
        .max(1)
    }

    fn compose_run(
        &mut self,
        env: &Env<'_>,
        block: &mut Block<'_>,
        region: Region,
        first: i64,
        count: i64,
        tally: &mut Tally,
    ) {
        let pins = Pins::take(env.window, region);
        self.enter(env, region, &pins, first, tally);
        let plan = self.plan(env, region, &pins);
        for k in 0..count {
            let frame = first + k * self.dir.sign();
            self.mixture
                .chase(plan.target_at(frame, self.dir), env.step, &env.grid);
            let i = (frame - block.start) as usize;
            block.out[i] = if i < block.decoded {
                self.evaluate(env, &pins, frame, block.mix[i])
            } else {
                [0.0; STEM_FRAME_FLOATS]
            };
            tally.count(&self.mixture, frame);
            #[cfg(test)]
            tally.trace(&self.mixture, &env.grid, frame);
        }
    }

    /// Hands compositions over at a region boundary, freezes an overlap's segments, and drops
    /// what can no longer play (an eviction: a hard switch).
    fn enter(
        &mut self,
        env: &Env<'_>,
        region: Region,
        pins: &Pins<'_>,
        frame: i64,
        tally: &mut Tally,
    ) {
        if self.region == Some(region) {
            self.frozen[0] &= pins.prev.is_some();
            self.frozen[1] &= pins.cur.is_some();
        } else {
            self.leave_region(&env.grid);
            self.freeze(&env.grid, region, pins);
            self.region = Some(region);
        }
        if self.mixture.retain(|comp| pins.can_play(comp, region)) > SETTLED {
            tally.stats.hard_switches += 1;
        }
        if self.mixture.is_empty() {
            let target = self.plan(env, region, pins).target_at(frame, self.dir);
            self.mixture.snap(target, &env.grid);
        }
    }

    // A blend that reaches the end of its overlap is the segment it hands over to.
    fn leave_region(&mut self, grid: &SegmentGrid) {
        if let Some(Region::Overlap(c)) = self.region {
            let next = match self.dir {
                Direction::Forward => Comp::Seg(c),
                Direction::Backward => Comp::Seg(c - 1),
            };
            self.mixture.relabel(Comp::Blend(c), next, grid);
        }
    }

    // The segments present on entry decide the overlap's composition, whichever side we came from.
    fn freeze(&mut self, grid: &SegmentGrid, region: Region, pins: &Pins<'_>) {
        let Region::Overlap(c) = region else {
            return;
        };
        self.frozen = [pins.prev.is_some(), pins.cur.is_some()];
        if self.frozen == [true, true] {
            self.mixture.relabel(Comp::Seg(c - 1), Comp::Blend(c), grid);
            self.mixture.relabel(Comp::Seg(c), Comp::Blend(c), grid);
        }
    }

    fn plan(&self, env: &Env<'_>, region: Region, pins: &Pins<'_>) -> Plan {
        match region {
            Region::Body(c) => Plan {
                natural: if pins.cur.is_some() {
                    Comp::Seg(c)
                } else {
                    Comp::Fallback
                },
                lookahead: None,
            },
            Region::Overlap(c) => self.overlap_plan(env, c, pins),
        }
    }

    fn overlap_plan(&self, env: &Env<'_>, c: u32, pins: &Pins<'_>) -> Plan {
        let natural = match self.frozen {
            [true, true] => Comp::Blend(c),
            [true, false] => Comp::Seg(c - 1),
            [false, true] => Comp::Seg(c),
            [false, false] => Comp::Fallback,
        };
        Plan {
            natural,
            lookahead: self.fade_out(env, c, natural, pins),
        }
    }

    /// A lone segment that ends inside overlap `c` (in the direction of travel) must fade to the
    /// next region's composition one crossfade before its last frame; one past the track needs not.
    fn fade_out(
        &self,
        env: &Env<'_>,
        c: u32,
        natural: Comp,
        pins: &Pins<'_>,
    ) -> Option<(i64, Comp)> {
        let or_fallback = |pinned: bool, comp| if pinned { comp } else { Comp::Fallback };
        match (natural, self.dir) {
            (Comp::Seg(s), Direction::Forward) if s + 1 == c && env.grid.end(s) < env.track_len => {
                let next = or_fallback(pins.cur.is_some(), Comp::Seg(c));
                Some((env.grid.end(s) - env.crossfade, next))
            }
            (Comp::Seg(s), Direction::Backward) if s == c => {
                let next = or_fallback(pins.prev.is_some(), Comp::Seg(c - 1));
                Some((env.grid.start(c) + env.crossfade - 1, next))
            }
            _ => None,
        }
    }

    fn evaluate(
        &self,
        env: &Env<'_>,
        pins: &Pins<'_>,
        frame: i64,
        mix: [f32; 2],
    ) -> [f32; STEM_FRAME_FLOATS] {
        let mut buses = [0.0_f32; WINDOW_FRAME_FLOATS];
        for (comp, weight) in self.mixture.items() {
            let part = match comp {
                Comp::Fallback => quarter(mix),
                Comp::Seg(s) => pins
                    .segment(s)
                    .map_or([0.0; WINDOW_FRAME_FLOATS], |p| p.frame(frame)),
                Comp::Blend(c) => blend(env.grid.prev_weight(c, frame), pins, frame),
            };
            let w = weight as f32;
            for (bus, value) in buses.iter_mut().zip(part) {
                *bus += w * value;
            }
        }
        with_residual(buses, mix)
    }
}

fn quarter(mix: [f32; 2]) -> [f32; WINDOW_FRAME_FLOATS] {
    let [l, r] = [mix[0] * 0.25, mix[1] * 0.25];
    [l, r, l, r, l, r]
}

fn blend(t: f32, pins: &Pins<'_>, frame: i64) -> [f32; WINDOW_FRAME_FLOATS] {
    let silent = [0.0; WINDOW_FRAME_FLOATS];
    let prev = pins.prev.as_ref().map_or(silent, |p| p.frame(frame));
    let cur = pins.cur.as_ref().map_or(silent, |p| p.frame(frame));
    std::array::from_fn(|k| t * prev[k] + (1.0 - t) * cur[k])
}

/// "Other" is what the mix holds beyond drums, bass and vocals, so the four buses sum to it.
fn with_residual(buses: [f32; WINDOW_FRAME_FLOATS], mix: [f32; 2]) -> [f32; STEM_FRAME_FLOATS] {
    let mut out = [0.0; STEM_FRAME_FLOATS];
    out[..WINDOW_FRAME_FLOATS].copy_from_slice(&buses);
    out[6] = mix[0] - (buses[0] + buses[2] + buses[4]);
    out[7] = mix[1] - (buses[1] + buses[3] + buses[5]);
    out
}
