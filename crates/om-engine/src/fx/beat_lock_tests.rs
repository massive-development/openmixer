//! Gate, flanger and phaser against the beat grid, measured on the rendered audio. `Rig` replaces
//! the deck with a position source, for exact and long runs; `engine` drives real decks.

mod engine;

use super::beat_link::{BeatLink, GridPiece};
use super::{FxFactory, FxRack};
use crate::deck::{DeckClock, Heard};
use crate::grid::{BeatGrid, FixedTempoGrid, GridSegment};
use crate::ProcessStage;
use om_core::ParameterTarget;
use std::sync::Arc;

const SR: f64 = 44_100.0;
/// Control period in samples (30 Hz), before jitter.
const TICK: f64 = SR / 30.0;

/// Two tempos: `first` BPM up to `change`, then `second`, with no beat lost.
pub(super) struct TwoTempoGrid {
    pub first: FixedTempoGrid,
    pub second_bpm: f64,
    pub change: i64,
}

impl BeatGrid for TwoTempoGrid {
    fn bpm(&self) -> f64 {
        self.first.bpm()
    }

    fn beat_at_frame(&self, frame: i64) -> f64 {
        self.segment_at(frame).beat_at(frame as f64)
    }

    fn frame_at_beat(&self, _beat: f64) -> i64 {
        unreachable!("the racks only map frames to beats")
    }

    fn segment_at(&self, frame: i64) -> GridSegment {
        let change = self.change as f64;
        let first = GridSegment {
            end_frame: change,
            ..self.first.segment_at(frame)
        };
        if frame < self.change {
            return first;
        }
        GridSegment {
            start_frame: change,
            end_frame: f64::INFINITY,
            anchor_frame: change,
            anchor_beat: first.beat_at(change),
            beats_per_frame: self.second_bpm / (60.0 * SR),
        }
    }
}

/// A grid that only has the required methods, so it takes the default `segment_at`.
struct MinimalGrid(FixedTempoGrid);

impl BeatGrid for MinimalGrid {
    fn bpm(&self) -> f64 {
        self.0.bpm()
    }

    fn beat_at_frame(&self, frame: i64) -> f64 {
        self.0.beat_at_frame(frame)
    }

    fn frame_at_beat(&self, beat: f64) -> i64 {
        self.0.frame_at_beat(beat)
    }
}

struct SimDeck {
    clock: Arc<DeckClock>,
    grid: Option<Box<dyn BeatGrid>>,
    /// Source frame of the next sample.
    frame: f64,
    step: f64,
    playing: bool,
    loop_frames: Option<(f64, f64)>,
}

/// One rack with one effect, fed by simulated decks and a jittery control thread.
struct Rig {
    rack: FxRack,
    decks: Vec<SimDeck>,
    source: usize,
    block: usize,
    until_tick: f64,
    seed: u32,
}

/// One rendered sample.
#[derive(Clone, Copy)]
struct Out {
    left: f32,
    right: f32,
    /// Beat of the followed deck's grid under this sample.
    beat: f64,
}

impl Rig {
    fn new(effect: &str, block: usize, grids: Vec<Option<Box<dyn BeatGrid>>>) -> Self {
        let decks: Vec<SimDeck> = grids
            .into_iter()
            .map(|grid| SimDeck {
                clock: Arc::default(),
                grid,
                frame: 0.0,
                step: 1.0,
                playing: true,
                loop_frames: None,
            })
            .collect();
        let clocks = decks.iter().map(|d| Arc::clone(&d.clock)).collect();
        let mut rack = FxRack::with_clocks(&[effect], &FxFactory::with_built_ins(), clocks);
        rack.prepare(SR, block);
        let rig = Self {
            rack,
            decks,
            source: 0,
            block,
            until_tick: TICK,
            seed: 7,
        };
        rig.tick();
        rig.set("enable", 1.0);
        rig
    }

    fn fixed(effect: &str, block: usize, bpm: f64) -> Self {
        Self::new(
            effect,
            block,
            vec![Some(Box::new(FixedTempoGrid::new(bpm, SR, 0)))],
        )
    }

    fn set(&self, param: &str, value: f64) {
        assert!(
            self.rack.set_parameter(&format!("fx0.{param}"), value),
            "{param}"
        );
    }

    /// What `FxRouting::follow_decks` does for one rack.
    fn tick(&self) {
        let deck = &self.decks[self.source];
        let control = self.rack.control();
        let Some(grid) = &deck.grid else {
            return control.follow_beats(None);
        };
        control.set_tempo_from_grid(grid.as_ref(), deck.step.abs());
        let loop_start = deck.loop_frames.map(|(start, _)| start as i64);
        let playhead = deck.frame as i64;
        let piece = GridPiece::around(self.source, grid.as_ref(), playhead, loop_start);
        control.follow_beats(Some(&piece));
    }

    fn maybe_tick(&mut self) {
        self.until_tick -= self.block as f64;
        if self.until_tick <= 0.0 {
            self.tick();
            self.seed = self
                .seed
                .wrapping_mul(1_664_525)
                .wrapping_add(1_013_904_223);
            // 0.5 to 1.5 periods.
            self.until_tick += TICK * (0.5 + f64::from(self.seed >> 16) / 65_536.0);
        }
    }

    /// Renders whole blocks covering `samples`, with `input` as a function of the sample index.
    fn run(&mut self, samples: usize, input: impl Fn(usize) -> f32, mut each: impl FnMut(Out)) {
        let (mut l, mut r) = (vec![0.0; self.block], vec![0.0; self.block]);
        let mut beats = vec![0.0; self.block];
        for start in (0..samples).step_by(self.block) {
            self.maybe_tick();
            for (i, x) in l.iter_mut().enumerate() {
                *x = input(start + i);
            }
            r.copy_from_slice(&l);
            for (d, deck) in self.decks.iter_mut().enumerate() {
                let block_beats = (d == self.source).then_some(beats.as_mut_slice());
                deck.render(self.block, block_beats);
            }
            self.rack.process(&mut l, &mut r);
            for i in 0..self.block {
                each(Out {
                    left: l[i],
                    right: r[i],
                    beat: beats[i],
                });
            }
        }
    }

    fn collect(&mut self, samples: usize, input: impl Fn(usize) -> f32) -> Vec<Out> {
        let mut out = Vec::with_capacity(samples + self.block);
        self.run(samples, input, |o| out.push(o));
        out
    }
}

impl SimDeck {
    fn render(&mut self, frames: usize, mut beats: Option<&mut [f64]>) {
        if !self.playing {
            return self.clock.publish(None);
        }
        let mut last = self.frame;
        for i in 0..frames {
            if let Some((start, end)) = self.loop_frames {
                if self.frame >= end {
                    self.frame -= end - start;
                }
            }
            last = self.frame;
            if let (Some(beats), Some(grid)) = (beats.as_deref_mut(), &self.grid) {
                let segment = grid.segment_at(last.floor() as i64);
                beats[i] = segment.beat_at(last);
            }
            self.frame += self.step;
        }
        self.clock.publish(Some(Heard {
            frame: last,
            step: self.step,
        }));
    }
}

/// Watches a gated constant: when does it open, and is it open where the grid says so?
struct GateWatch {
    time: f64,
    /// Output samples per beat, for turning phase into time.
    samples_per_beat: f64,
    previous: f32,
    rising: bool,
    skip: usize,
    pub openings: usize,
    pub worst_ms: f64,
    pub wrong: usize,
}

impl GateWatch {
    /// `skip` leaves out the first samples (the enable ramp).
    fn new(time: f64, bpm: f64, skip: usize) -> Self {
        Self {
            time,
            samples_per_beat: SR * 60.0 / bpm,
            previous: 1.0,
            rising: false,
            skip,
            openings: 0,
            worst_ms: 0.0,
            wrong: 0,
        }
    }

    /// `level` is the gated constant, 1 when open. The duty is the default half.
    fn push(&mut self, level: f32, beat: f64) {
        let rising = level > self.previous * 1.001 + 1e-6;
        let opened = rising && !self.rising && self.previous < 0.5;
        self.rising = rising;
        self.previous = level;
        if self.skip > 0 {
            self.skip -= 1;
            return;
        }
        let phase = (beat / self.time).rem_euclid(1.0);
        let ms = |cycles: f64| cycles * self.time * self.samples_per_beat / SR * 1000.0;
        if opened {
            self.openings += 1;
            let off = phase - phase.round();
            self.worst_ms = self.worst_ms.max(ms(off).abs());
        }
        let should_be_open = phase < 0.5;
        let since_edge = ms(if should_be_open { phase } else { phase - 0.5 });
        // Within the tolerance of the next opening the gate may already be moving.
        if ms(1.0 - phase) < 0.05 {
            return;
        }
        // Attack is 1 ms and release 4 ms: five time constants later the level has settled.
        self.wrong += usize::from(if should_be_open {
            since_edge > 6.0 && level < 0.98
        } else {
            since_edge > 22.0 && level > 0.02
        });
    }
}

fn gate_rig(bpm: f64, time: f64, block: usize) -> Rig {
    let rig = Rig::fixed("gate", block, bpm);
    rig.set("time", time);
    rig
}

const SKIP: usize = 2048;

#[test]
fn gate_opens_on_the_beat_at_every_tempo_time_and_block_size() {
    println!("bpm    time    block  openings  worst ms");
    for bpm in [70.0, 120.0, 128.37, 174.0] {
        for time in [0.0625, 0.25, 1.0, 2.0] {
            for block in [64, 441, 512, 1024] {
                let mut rig = gate_rig(bpm, time, block);
                // Not a whole frame count per sample either: a pitched deck.
                rig.decks[0].step = 1.0371;
                rig.decks[0].frame = 12_345.6;
                let mut watch = GateWatch::new(time, bpm * 1.0371, SKIP);
                rig.run((8.0 * SR) as usize, |_| 1.0, |o| watch.push(o.left, o.beat));
                let GateWatch {
                    openings,
                    worst_ms,
                    wrong,
                    ..
                } = watch;
                println!("{bpm:<6} {time:<7} {block:<6} {openings:<9} {worst_ms:.4}");
                assert!(openings >= 4, "{bpm} {time} {block}: {openings} openings");
                // One output sample is 0.023 ms.
                assert!(worst_ms < 0.05, "{bpm} {time} {block}: {worst_ms} ms off");
                assert_eq!(wrong, 0, "{bpm} {time} {block}");
            }
        }
    }
}

#[test]
fn gate_does_not_drift_over_minutes() {
    for (bpm, block) in [(128.37, 512), (90.1, 441)] {
        let mut rig = gate_rig(bpm, 1.0, block);
        rig.decks[0].step = 0.973;
        let mut watch = GateWatch::new(1.0, bpm * 0.973, SKIP);
        rig.run(
            (300.0 * SR) as usize,
            |_| 1.0,
            |o| watch.push(o.left, o.beat),
        );
        println!(
            "5 min at {bpm}, block {block}: worst {:.4} ms",
            watch.worst_ms
        );
        assert!(watch.openings > 400);
        assert!(watch.worst_ms < 0.05, "{} ms", watch.worst_ms);
        assert_eq!(watch.wrong, 0);
    }
}

#[test]
fn gate_stays_on_the_beat_while_the_pitch_moves() {
    let mut rig = gate_rig(120.0, 0.5, 512);
    let mut watch = GateWatch::new(0.5, 120.0, SKIP);
    for i in 0..1200 {
        rig.decks[0].step = 1.0 + 0.3 * (f64::from(i) * 0.05).sin();
        rig.run(512, |_| 1.0, |o| watch.push(o.left, o.beat));
    }
    println!("moving pitch: worst {:.4} ms", watch.worst_ms);
    assert!(watch.openings > 40);
    assert!(watch.worst_ms < 0.05, "{} ms", watch.worst_ms);
}

fn two_tempos() -> Option<Box<dyn BeatGrid>> {
    Some(Box::new(TwoTempoGrid {
        first: FixedTempoGrid::new(120.0, SR, 0),
        second_bpm: 150.0,
        change: 200_000,
    }))
}

#[test]
fn gate_follows_both_segments_of_a_two_tempo_grid() {
    for block in [64, 1024] {
        let mut rig = Rig::new("gate", block, vec![two_tempos()]);
        rig.set("time", 0.5);
        let mut watch = GateWatch::new(0.5, 150.0, SKIP);
        rig.run(600_000, |_| 1.0, |o| watch.push(o.left, o.beat));
        println!("two tempos, block {block}: worst {:.4} ms", watch.worst_ms);
        assert!(watch.openings > 50);
        assert!(watch.worst_ms < 0.05, "{} ms", watch.worst_ms);
        assert_eq!(watch.wrong, 0);
    }
}

#[test]
fn a_loop_over_a_tempo_change_stays_on_the_beat() {
    let mut rig = Rig::new("gate", 512, vec![two_tempos()]);
    rig.set("time", 0.5);
    rig.decks[0].frame = 176_400.0; // beat 8
    rig.tick();
    // Beat 8 to beat 12.
    let end = 200_000.0 + (12.0 - 200_000.0 / 22_050.0) * 17_640.0;
    rig.decks[0].loop_frames = Some((176_400.0, end));
    let mut watch = GateWatch::new(0.5, 150.0, SKIP);
    rig.run(600_000, |_| 1.0, |o| watch.push(o.left, o.beat));
    // The wrap lies inside a block, whose start is measured back from its end.
    assert!(watch.worst_ms < 0.1, "{} ms", watch.worst_ms);
    assert_eq!(watch.wrong, 0);
}

#[test]
fn a_grid_without_segments_of_its_own_is_followed_too() {
    let grid = MinimalGrid(FixedTempoGrid::new(125.0, SR, 777));
    let mut rig = Rig::new("gate", 512, vec![Some(Box::new(grid))]);
    rig.set("time", 0.5);
    let mut watch = GateWatch::new(0.5, 125.0, SKIP);
    rig.run(600_000, |_| 1.0, |o| watch.push(o.left, o.beat));
    assert!(watch.openings > 50);
    assert!(watch.worst_ms < 0.05, "{} ms", watch.worst_ms);
}

#[test]
fn gate_is_on_the_grid_from_the_first_block_after_a_seek_time_or_source_change() {
    let grids: Vec<Option<Box<dyn BeatGrid>>> = vec![
        Some(Box::new(FixedTempoGrid::new(120.0, SR, 0))),
        Some(Box::new(FixedTempoGrid::new(97.0, SR, 5_000))),
    ];
    let mut rig = Rig::new("gate", 512, grids);
    rig.set("time", 1.0);
    let check = |rig: &mut Rig, time: f64, bpm: f64, what: &str| {
        // The 22 ms in which the envelope settles after the jump are left out.
        let mut watch = GateWatch::new(time, bpm, 1000);
        rig.run(200_000, |_| 1.0, |o| watch.push(o.left, o.beat));
        assert_eq!(watch.wrong, 0, "{what}");
        assert!(watch.worst_ms < 0.05, "{what}: {} ms", watch.worst_ms);
    };
    check(&mut rig, 1.0, 120.0, "start");
    rig.decks[0].frame += 9_876.0;
    check(&mut rig, 1.0, 120.0, "seek");
    rig.set("time", 2.0);
    check(&mut rig, 2.0, 120.0, "time");
    rig.source = 1;
    rig.tick();
    check(&mut rig, 2.0, 97.0, "source");
}

/// Runs free for `samples` and returns the distances between openings.
fn free_periods(rig: &mut Rig, samples: usize) -> Vec<usize> {
    let mut levels = Vec::with_capacity(samples + rig.block);
    rig.run(samples, |_| 1.0, |o| levels.push(o.left));
    opening_distances(&levels)
}

/// Samples between the openings of a gated constant, 1 when open.
fn opening_distances(levels: &[f32]) -> Vec<usize> {
    let (mut previous, mut rising) = (1.0_f32, false);
    let mut openings = Vec::new();
    for (at, &level) in levels.iter().enumerate() {
        let up = level > previous * 1.001 + 1e-6;
        if up && !rising && previous < 0.5 {
            openings.push(at);
        }
        (rising, previous) = (up, level);
    }
    openings.windows(2).map(|w| w[1] - w[0]).collect()
}

#[test]
fn without_a_beat_to_follow_the_gate_runs_on_at_the_last_tempo() {
    let expect_free = |rig: &mut Rig, period: usize, what: &str| {
        let periods = free_periods(rig, 300_000);
        assert!(periods.len() >= 4, "{what}: {} periods", periods.len());
        // The first may still span the change.
        for p in &periods[1..] {
            assert!(p.abs_diff(period) <= 2, "{what}: {p} samples");
        }
    };
    let mut rig = gate_rig(120.0, 1.0, 512);
    rig.run(30_000, |_| 1.0, |_| {});
    rig.decks[0].playing = false;
    expect_free(&mut rig, 22_050, "stopped");
    rig.decks[0].playing = true;
    rig.decks[0].grid = None;
    expect_free(&mut rig, 22_050, "no grid");
    let mut rig = Rig::new("gate", 512, vec![None]);
    rig.rack.set_tempo(100.0);
    rig.set("time", 1.0);
    expect_free(&mut rig, 26_460, "never had a grid");
    // All but standing still: the tempo is clamped to 50 BPM, and the cycle must not stick.
    for step in [0.0, 1e-9, 0.01] {
        let mut rig = gate_rig(120.0, 1.0, 512);
        rig.decks[0].step = step;
        rig.run(60_000, |_| 1.0, |_| {});
        expect_free(&mut rig, 52_920, &format!("rate {step}"));
    }
}

/// Grids can come from outside the engine, so nonsense in one must not stop the effect.
#[test]
fn a_grid_of_broken_numbers_leaves_the_gate_running() {
    for bpm in [f64::NAN, f64::INFINITY, 0.0] {
        let grid = FixedTempoGrid::new(bpm, SR, 0);
        let mut rig = Rig::new("gate", 512, vec![Some(Box::new(grid))]);
        rig.rack.set_tempo(120.0);
        rig.set("time", 1.0);
        // The rack clamps a tempo of 0 to 50 BPM.
        let period: usize = if bpm == 0.0 { 52_920 } else { 22_050 };
        let periods = free_periods(&mut rig, 300_000);
        assert!(periods.len() >= 4, "{bpm}: {} periods", periods.len());
        assert!(
            periods[1..].iter().all(|p| p.abs_diff(period) <= 2),
            "{bpm}: {periods:?}"
        );
    }
}

#[test]
fn reverse_and_broken_positions_stay_finite_and_moving() {
    for effect in ["gate", "flanger", "phaser"] {
        for (step, frame) in [
            (-1.0, 500_000.0),
            (8.0, 0.0),
            (1.0, f64::NAN),
            (f64::NAN, 0.0),
        ] {
            let mut rig = Rig::fixed(effect, 512, 120.0);
            rig.set("time", 0.5);
            rig.decks[0].step = step;
            rig.decks[0].frame = frame;
            let out = rig.collect(100_000, |i| (i as f32 * 0.03).sin());
            let peak = out.iter().fold(0.0_f32, |p, o| p.max(o.left.abs()));
            let finite = out
                .iter()
                .all(|o| o.left.is_finite() && o.right.is_finite());
            assert!(finite && peak < 2.0, "{effect} {step} {frame}");
        }
    }
    let mut rig = gate_rig(120.0, 0.5, 512);
    rig.decks[0].step = -1.0;
    rig.decks[0].frame = 500_000.0;
    assert!(
        free_periods(&mut rig, 100_000).len() >= 7,
        "reverse must keep gating"
    );
}

/// Delay of the flanger's left tap in samples. With no feedback and `x = n` as input the output is
/// `n - delay / 2`. The delay line counts the sample just pushed as one back.
fn flanger_delay(out: &Out, n: usize) -> f64 {
    2.0 * (n as f64 - f64::from(out.left)) + 1.0
}

fn expected_delay(beat: f64, time: f64) -> f64 {
    let sweep = 0.5 - 0.5 * (std::f64::consts::TAU * beat / time).cos();
    (0.0005 + 0.004 * sweep) * SR
}

fn flanger_rig(time: f64) -> Rig {
    let mut rig = Rig::fixed("flanger", 512, 120.0);
    for (param, value) in [("time", time), ("depth", 1.0), ("feedback", 0.0)] {
        rig.set(param, value);
    }
    // Takes the parameters up at once, with no smoothing left to do.
    rig.rack.prepare(SR, 512);
    rig
}

#[test]
fn flanger_engaged_mid_beat_starts_at_the_grid_phase() {
    let mut rig = flanger_rig(4.0);
    rig.set("enable", 0.0);
    rig.decks[0].frame = 31_234.0;
    rig.run(20_480, |n| n as f32, |_| {});
    rig.set("enable", 1.0);
    let out = rig.collect(200_000, |n| n as f32);
    // By 100 ms the enable ramp is over; a glide from half a cycle off would still be under way.
    let worst = |from: usize, to: usize| {
        (from..to)
            .map(|n| (flanger_delay(&out[n], n) - expected_delay(out[n].beat, 4.0)).abs())
            .fold(0.0, f64::max)
    };
    let (early, late) = (worst(4410, 6000), worst(6000, 200_000));
    println!("flanger delay off by {early:.3} then {late:.3} samples of 176");
    assert!(early < 0.5 && late < 0.5, "{early} {late}");
}

#[test]
fn flanger_glides_back_to_the_grid_within_half_a_second() {
    let mut rig = flanger_rig(4.0);
    rig.run(44_032, |n| n as f32, |_| {});
    rig.decks[0].frame += 44_100.0; // half a cycle, the longest way back
    let out = rig.collect(100_000, |n| n as f32);
    for (n, o) in out.iter().enumerate().take(100_000).skip(22_050) {
        let off = flanger_delay(o, n) - expected_delay(o.beat, 4.0);
        assert!(off.abs() < 0.5, "sample {n}: {off} samples off");
    }
}

/// From 0.9 of a cycle to 0.1: a fifth of a cycle on, not four fifths back.
#[test]
fn flanger_glides_the_short_way_across_the_start_of_a_cycle() {
    let mut rig = flanger_rig(4.0);
    rig.decks[0].frame = 79_380.0;
    rig.run(512, |n| n as f32, |_| {});
    rig.decks[0].frame += 17_640.0;
    let out = rig.collect(44_100, |n| n as f32);
    for (n, o) in out.iter().enumerate().skip(11_025) {
        let off = flanger_delay(o, n) - expected_delay(o.beat, 4.0);
        assert!(off.abs() < 0.5, "sample {n}: {off} samples off");
    }
}

/// The right phase is what a free run started on a cycle boundary has, for each effect.
#[test]
fn every_effect_joins_the_cycle_that_started_on_the_grid() {
    let input = |i: usize| ((i as f32) * 0.05).sin() * 0.5;
    for effect in ["gate", "flanger", "phaser"] {
        let mut reference = Rig::new(effect, 512, vec![None]);
        reference.rack.set_tempo(120.0);
        reference.rack.prepare(SR, 512);
        reference.set("time", 2.0);
        let mut late = Rig::fixed(effect, 512, 120.0);
        late.set("time", 2.0);
        late.set("enable", 0.0);
        let a = reference.collect(200_192, input);
        late.run(51_200, input, |_| {});
        late.set("enable", 1.0);
        let b = late.collect(148_992, |i| input(i + 51_200));
        let worst = a[51_200 + 4_000..]
            .iter()
            .zip(&b[4_000..])
            .map(|(a, b)| (a.left - b.left).abs().max((a.right - b.right).abs()))
            .fold(0.0, f32::max);
        println!("{effect}: differs from the free run by {worst:.5}");
        assert!(worst < 0.01, "{effect}: {worst}");
    }
}

fn largest_step(out: &[Out]) -> f32 {
    out.windows(2)
        .map(|w| {
            (w[1].left - w[0].left)
                .abs()
                .max((w[1].right - w[0].right).abs())
        })
        .fold(0.0, f32::max)
}

type Event = fn(&mut Rig);

/// Everything that moves the phase, on a steady tone (as master hears another deck).
const EVENTS: [(&str, Event); 8] = [
    ("seek", |r| r.decks[0].frame += 37_000.0),
    ("time", |r| r.set("time", 3.1)),
    ("source", |r| {
        r.source = 1;
        r.tick();
    }),
    ("stop", |r| r.decks[1].playing = false),
    ("seek while stopped, then play", |r| {
        r.decks[1].frame += 50_000.0;
        r.decks[1].playing = true;
    }),
    ("grid removed", |r| {
        r.decks[1].grid = None;
        r.tick();
    }),
    ("grid back", |r| {
        r.decks[1].grid = Some(Box::new(FixedTempoGrid::new(133.0, SR, 9_000)));
        r.tick();
    }),
    ("loop of a part cycle", |r| {
        let at = r.decks[1].frame;
        r.decks[1].loop_frames = Some((at, at + 13_000.0));
    }),
];

#[test]
fn no_event_makes_the_flanger_or_phaser_click() {
    let tone = |i: usize| (i as f32 * 0.02).sin() * 0.5;
    for effect in ["flanger", "phaser"] {
        let grids: Vec<Option<Box<dyn BeatGrid>>> = vec![
            Some(Box::new(FixedTempoGrid::new(120.0, SR, 0))),
            Some(Box::new(FixedTempoGrid::new(101.0, SR, 3_000))),
        ];
        let mut rig = Rig::new(effect, 512, grids);
        rig.set("time", 4.0);
        let mut done = 0;
        let mut go = |rig: &mut Rig, samples: usize| {
            let start = done;
            done += samples;
            rig.collect(samples, |i| tone(start + i))
        };
        // Whole blocks, so the tone carries on across calls. A full sweep gives the usual step.
        let _ = go(&mut rig, 10_240);
        let steady = largest_step(&go(&mut rig, 102_400));
        let mut last = None;
        for (what, event) in EVENTS {
            event(&mut rig);
            let mut out = go(&mut rig, 40_960);
            let tail = out.last().copied();
            if let Some(last) = last {
                out.insert(0, last);
            }
            last = tail;
            let step = largest_step(&out);
            println!("{effect} {what}: step {step:.5}, steady {steady:.5}");
            assert!(
                step < steady * 1.1,
                "{effect} {what}: {step} against {steady}"
            );
        }
    }
}

/// The gate's edges are its own envelope's: no event may make a steeper one.
#[test]
fn no_event_makes_a_gate_edge_steeper_than_its_attack() {
    let mut rig = gate_rig(120.0, 1.0, 512);
    rig.decks.truncate(1);
    let attack = 1.0 - (-1.0 / (0.001 * SR)).exp() as f32;
    for jump in [5_000.0, 11_025.0, 16_000.0, 3_333.0] {
        rig.decks[0].frame += jump;
        let out = rig.collect(30_720, |_| 1.0);
        assert!(largest_step(&out) <= attack * 1.01);
    }
}

#[test]
fn a_loop_of_whole_cycles_needs_no_correction() {
    let mut looped = flanger_rig(2.0);
    looped.decks[0].loop_frames = Some((0.0, 88_200.0));
    let mut straight = flanger_rig(2.0);
    let tone = |i: usize| (i as f32 * 0.02).sin() * 0.5;
    let a = looped.collect(400_000, tone);
    let b = straight.collect(400_000, tone);
    let worst = a
        .iter()
        .zip(&b)
        .map(|(a, b)| (a.left - b.left).abs())
        .fold(0.0, f32::max);
    assert!(worst < 1e-5, "{worst}");
}

/// A piece whose numbers all agree must never be read with two writers' numbers mixed.
#[test]
fn a_grid_piece_is_never_read_torn() {
    use super::beat_link::BeatFollower;
    let clock = Arc::new(DeckClock::default());
    clock.publish(Some(Heard {
        frame: 0.0,
        step: 1.0,
    }));
    let link = Arc::new(BeatLink::new(vec![clock]));
    let piece = |k: f64| {
        let segment = GridSegment {
            start_frame: f64::NEG_INFINITY,
            end_frame: f64::INFINITY,
            anchor_frame: -k,
            anchor_beat: k,
            beats_per_frame: k,
        };
        GridPiece {
            deck: 0,
            segments: [segment; 2],
        }
    };
    link.publish(Some(&piece(1.0)));
    let writer = {
        let link = Arc::clone(&link);
        std::thread::spawn(move || {
            for k in 0..200_000 {
                link.publish(Some(&piece(f64::from(k % 1000 + 1))));
            }
        })
    };
    let mut follower = BeatFollower::new(link);
    let mut reads = 0;
    while !writer.is_finished() || reads == 0 {
        let at = follower
            .block(1, SR)
            .and_then(|b| b.at(0))
            .expect("deck is playing");
        assert_eq!(at.beat, at.per_sample + at.per_sample * at.per_sample);
        reads += 1;
    }
    writer.join().expect("writer");
}

#[cfg(debug_assertions)]
#[test]
fn following_the_beat_does_not_allocate() {
    for effect in ["gate", "flanger", "phaser"] {
        let mut rig = Rig::new(effect, 512, vec![two_tempos()]);
        let (mut l, mut r) = ([0.5_f32; 512], [0.5_f32; 512]);
        for block in 0..600 {
            rig.maybe_tick();
            if block % 100 == 99 {
                rig.decks[0].frame = 190_000.0;
                rig.decks[0].playing = block % 200 == 99;
            }
            rig.decks[0].render(512, None);
            assert_no_alloc::assert_no_alloc(|| rig.rack.process(&mut l, &mut r));
        }
    }
}

/// Audio that lags the deck by compensated plugin latency reads the beat it was rendered on.
#[test]
fn a_lagging_block_reads_the_beat_behind_the_playhead() {
    use super::beat_link::BeatFollower;
    let clock = Arc::new(DeckClock::default());
    clock.publish(Some(Heard {
        frame: 1_000.0,
        step: 2.0,
    }));
    let link = Arc::new(BeatLink::new(vec![clock]));
    let segment = GridSegment {
        start_frame: f64::NEG_INFINITY,
        end_frame: f64::INFINITY,
        anchor_frame: 0.0,
        anchor_beat: 0.0,
        beats_per_frame: 0.001,
    };
    link.publish(Some(&GridPiece {
        deck: 0,
        segments: [segment; 2],
    }));
    let mut follower = BeatFollower::new(link);
    let last_beat = |f: &mut BeatFollower| f.block(8, SR).and_then(|b| b.at(7)).map(|p| p.beat);
    assert_eq!(last_beat(&mut follower), Some(1.0));
    follower.set_lag(100);
    assert_eq!(last_beat(&mut follower), Some(0.8));
}
