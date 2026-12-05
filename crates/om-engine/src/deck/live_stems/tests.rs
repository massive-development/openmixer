//! Unit tests for the live reader on a small grid: 96-frame segments every 64 frames (32 frames of
//! overlap) and an 8-frame crossfade, so every region kind appears within a few hundred frames.
//! Regions: Body(0) [0,64), Overlap(1) [64,96), Body(1) [96,128), Overlap(2) [128,160), ...

use super::*;
use crate::deck::stem_window::{SegmentGrid, StemWake, WINDOW_FRAME_FLOATS};
use om_dsp::{StemMixer, StemMixerControl};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::Barrier;

const SEG_LEN: usize = 96;
const HOP: usize = 64;
const OVERLAP: usize = SEG_LEN - HOP;
const X: usize = 8;
const SCRATCH: usize = 64;

/// In-memory track.
struct VecMix(Vec<[f32; 2]>);

impl MixSource for VecMix {
    fn length_frames(&self) -> i64 {
        self.0.len() as i64
    }

    fn read_stereo(&mut self, from: i64, dst: &mut [[f32; 2]]) -> usize {
        let start = (from.max(0) as usize).min(self.0.len());
        let n = dst.len().min(self.0.len() - start);
        dst[..n].copy_from_slice(&self.0[start..start + n]);
        dst[n..].fill([0.0; 2]);
        n
    }
}

fn grid() -> SegmentGrid {
    SegmentGrid::new(SEG_LEN, HOP, 44_100, 44_100).expect("grid")
}

fn track(frames: usize) -> Vec<[f32; 2]> {
    let mut seed = 0x2545_f491_u32;
    (0..frames)
        .map(|n| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = (seed >> 9) as f32 / (1 << 23) as f32 - 0.5;
            let tone = (n as f32 * 0.07).sin() * 0.5;
            [tone + 0.2 * noise, 0.8 * tone - 0.1 * noise]
        })
        .collect()
}

/// A fake separation of segment `c`: fixed splits of the mix plus a per-segment marker.
fn separated(c: u32, mix: &[[f32; 2]]) -> Vec<[f32; WINDOW_FRAME_FLOATS]> {
    let g = grid();
    let marker = 0.01 * (c + 1) as f32;
    (g.start(c)..g.end(c))
        .map(|f| {
            let m = mix.get(f as usize).copied().unwrap_or([0.0; 2]);
            [
                0.5 * m[0] + marker,
                0.5 * m[1] - marker,
                0.3 * m[0],
                0.3 * m[1] + marker,
                0.1 * m[0] - marker,
                0.1 * m[1],
            ]
        })
        .collect()
}

fn publish(window: &StemWindow, c: u32, mix: &[[f32; 2]]) {
    let mut writer = window.begin_write(c).expect("a free slot");
    writer.write_frames(0, &separated(c, mix));
    writer.publish();
}

fn new_window(slots: usize) -> Arc<StemWindow> {
    Arc::new(StemWindow::new(grid(), slots, Arc::new(StemWake::new())).expect("window"))
}

struct Rig {
    mix: Vec<[f32; 2]>,
    window: Arc<StemWindow>,
    reader: LiveStemReader<VecMix>,
    pos: i64,
}

impl Rig {
    fn new(frames: usize, slots: usize) -> Self {
        let mix = track(frames);
        let window = new_window(slots);
        let reader = reader_on(&mix, &window);
        Self {
            mix,
            window,
            reader,
            pos: 0,
        }
    }

    fn publish(&self, c: u32) {
        publish(&self.window, c, &self.mix);
    }

    /// Reads `n` frames on from `pos` in the reader's direction, like a decoder filling its ring.
    fn step(&mut self, n: usize) -> Vec<[f32; 8]> {
        let backward = self.reader.direction() == Direction::Backward;
        let from = if backward {
            self.pos - n as i64
        } else {
            self.pos
        };
        self.window.publish_want(from, self.reader.direction());
        let out = self.read(from, n);
        self.pos = if backward { from } else { from + n as i64 };
        out
    }

    fn read(&mut self, from: i64, n: usize) -> Vec<[f32; 8]> {
        let mut out = vec![[f32::NAN; 8]; n];
        self.reader.read_frames(from, &mut out);
        assert_sums(&self.mix, from, &out);
        out
    }
}

fn reader_on(mix: &[[f32; 2]], window: &Arc<StemWindow>) -> LiveStemReader<VecMix> {
    LiveStemReader::with_crossfade(VecMix(mix.to_vec()), Arc::clone(window), SCRATCH, X)
        .expect("reader")
}

/// M3: the four buses sum to the decoded mix; past the end every bus is silent.
fn assert_sums(mix: &[[f32; 2]], from: i64, out: &[[f32; 8]]) {
    for (i, frame) in out.iter().enumerate() {
        let f = from + i as i64;
        let want = usize::try_from(f).ok().and_then(|f| mix.get(f)).copied();
        let Some(m) = want else {
            assert_eq!(*frame, [0.0; 8], "frame {f} outside the track");
            continue;
        };
        for ch in 0..2 {
            let sum: f32 = (0..4).map(|s| frame[s * 2 + ch]).sum();
            assert!(
                (sum - m[ch]).abs() <= 1e-6,
                "frame {f} ch {ch}: {sum} vs {}",
                m[ch]
            );
        }
    }
}

/// M5 bound: a crossfade moves 1/X per frame, an overlap blend 1/(overlap + 1) per frame.
fn max_weight_step(trace: &[TraceFrame]) -> f64 {
    let mut max: f64 = 0.0;
    for pair in trace.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        assert_eq!((a.frame - b.frame).abs(), 1, "one contiguous stream");
        max = max.max((a.fallback - b.fallback).abs());
        for (s, _) in a.segments.iter().chain(&b.segments) {
            if *s != u32::MAX {
                max = max.max((a.segment(*s) - b.segment(*s)).abs());
            }
        }
    }
    max
}

fn assert_no_hard_switch(trace: &[TraceFrame]) {
    let bound = 1.0 / X as f64 + 1.0 / (OVERLAP as f64 + 1.0) + 1e-9;
    let max = max_weight_step(trace);
    assert!(
        max <= bound,
        "a weight moved {max} in one frame (bound {bound})"
    );
    assert!(max >= 1.0 / X as f64 - 1e-9, "the scenario crossfaded");
}

fn at(trace: &[TraceFrame], frame: i64) -> TraceFrame {
    *trace
        .iter()
        .find(|t| t.frame == frame)
        .expect("frame traced")
}

#[test]
fn without_separated_audio_every_bus_carries_a_quarter_of_the_mix() {
    let mut rig = Rig::new(300, 4);
    let out = rig.step(300);
    for (frame, m) in out.iter().zip(&rig.mix) {
        for bus in 0..4 {
            for ch in 0..2 {
                assert!((frame[bus * 2 + ch] - m[ch] * 0.25).abs() <= 1e-7);
            }
        }
    }
    assert_eq!(rig.reader.stats().fallback_frames, 300);
    assert_eq!(rig.reader.last_read().first_separated, None);
}

/// Offline overlap-add of every segment covering `f` with the pipeline's triangular windows.
fn offline(mix: &[[f32; 2]], f: usize, segments: u32) -> [f32; WINDOW_FRAME_FLOATS] {
    let (mut acc, mut wsum) = ([0.0_f64; WINDOW_FRAME_FLOATS], 0.0);
    for c in 0..segments {
        let start = c as usize * HOP;
        if (start..start + SEG_LEN).contains(&f) {
            let i = f - start;
            let w = (i + 1).min(SEG_LEN - i) as f64;
            let s = separated(c, mix)[i];
            for (a, v) in acc.iter_mut().zip(s) {
                *a += w * f64::from(v);
            }
            wsum += w;
        }
    }
    acc.map(|a| (a / wsum) as f32)
}

#[test]
fn read_time_overlap_add_matches_the_offline_pipeline() {
    let mut rig = Rig::new(700, 11);
    (0..11).for_each(|c| rig.publish(c));
    let mut out = Vec::new();
    while rig.pos < 700 {
        out.extend(rig.step(37.min(700 - rig.pos as usize)));
    }
    for (f, frame) in out.iter().enumerate() {
        let want = offline(&rig.mix, f, 11);
        for (got, want) in frame[..WINDOW_FRAME_FLOATS].iter().zip(want) {
            assert!((got - want).abs() <= 1e-6, "frame {f}: {got} vs {want}");
        }
    }
    assert_eq!(rig.reader.stats().fallback_frames, 0);
}

#[test]
fn other_is_the_residual_and_the_model_other_is_never_used() {
    let mut rig = Rig::new(300, 4);
    (0..4).for_each(|c| rig.publish(c));
    let out = rig.step(300);
    for (frame, m) in out.iter().zip(&rig.mix) {
        assert_eq!(frame[6], m[0] - (frame[0] + frame[2] + frame[4]));
        assert_eq!(frame[7], m[1] - (frame[1] + frame[3] + frame[5]));
    }
}

/// Forward through every transition: fallback to a segment (mid-body arrival), a frozen overlap
/// with a mid-region arrival, segment to pair, segment to fallback, fallback to a lone segment.
#[test]
fn forward_transitions_are_crossfades_and_overlaps_stay_frozen() {
    let mut rig = Rig::new(480, 4);
    rig.reader.start_trace();
    let mut outputs = Vec::new();
    while rig.pos < 480 {
        match rig.pos {
            112 => rig.publish(1),
            144 => rig.publish(2),
            176 => rig.publish(3),
            304 => rig.publish(5),
            352 => rig.publish(6),
            _ => {}
        }
        outputs.extend(rig.step(16));
    }
    let trace = rig.reader.take_trace();
    assert_eq!(rig.reader.stats().hard_switches, 0);
    assert_no_hard_switch(&trace);
    for k in 0..X as i64 {
        let want = 1.0 - (k + 1) as f64 / X as f64;
        assert!(
            (at(&trace, 112 + k).fallback - want).abs() < 1e-12,
            "linear fade-in"
        );
    }
    for f in 144..152 {
        assert_eq!(
            at(&trace, f).segment(1),
            1.0,
            "segment 2 arrived mid-overlap"
        );
        assert_eq!(
            outputs[f as usize][0],
            separated(1, &rig.mix)[f as usize - 64][0]
        );
    }
    assert!((at(&trace, 152).segment(2) - 1.0 / X as f64).abs() < 1e-12);
    let pair = at(&trace, 200);
    assert!(
        pair.segment(2) > 0.0 && pair.segment(3) > 0.0,
        "a pair in overlap 3"
    );
    assert_eq!(
        at(&trace, 287).fallback,
        1.0,
        "faded out before segment 3 ended"
    );
    assert!((288..320).all(|f| at(&trace, f).fallback == 1.0));
    assert_eq!(
        at(&trace, 327).segment(5),
        1.0,
        "faded in at the overlap start"
    );
    assert!(
        (456..480).all(|f| at(&trace, f).segment(6) == 1.0),
        "no fade at the end"
    );
}

#[test]
fn backward_transitions_are_crossfades_and_overlaps_stay_frozen() {
    let mut rig = Rig::new(480, 4);
    rig.reader.set_direction(Direction::Backward);
    rig.pos = 480;
    rig.publish(6);
    rig.reader.start_trace();
    while rig.pos > 0 {
        match rig.pos {
            400 => rig.publish(5),
            288 => {
                rig.publish(3);
                rig.publish(4);
            }
            _ => {}
        }
        rig.step(16);
    }
    let trace = rig.reader.take_trace();
    assert_eq!(rig.reader.stats().hard_switches, 0);
    assert_no_hard_switch(&trace);
    assert!(
        (392..400).all(|f| at(&trace, f).segment(6) == 1.0),
        "overlap 6 frozen"
    );
    assert!((at(&trace, 391).segment(5) - 1.0 / X as f64).abs() < 1e-12);
    assert_eq!(
        at(&trace, 384).segment(5),
        1.0,
        "segment 6 gone by its first frame"
    );
    assert_eq!(
        at(&trace, 320).fallback,
        1.0,
        "faded out before segment 5 began"
    );
    assert!(at(&trace, 270).segment(3) > 0.0 && at(&trace, 270).segment(4) > 0.0);
    assert_eq!(at(&trace, 192).fallback, 1.0);
    assert!((0..192).all(|f| at(&trace, f).fallback == 1.0));
}

#[test]
fn descending_reads_equal_ascending_reads_where_stems_are_ready() {
    let mut up = Rig::new(700, 11);
    (0..11).for_each(|c| up.publish(c));
    let mut ascending = Vec::new();
    while up.pos < 700 {
        ascending.extend(up.step(37.min(700 - up.pos as usize)));
    }
    let mut down = reader_on(&up.mix, &up.window);
    down.set_direction(Direction::Backward);
    let mut descending = vec![[0.0_f32; 8]; 700];
    let mut end = 700_usize;
    while end > 0 {
        let from = end.saturating_sub(41);
        down.read_frames(from as i64, &mut descending[from..end]);
        assert_eq!(down.last_read().repositioned, end == 700);
        end = from;
    }
    assert_eq!(ascending, descending);
    assert_eq!(down.stats().hard_switches, 0);
}

#[test]
fn an_overlap_keeps_its_segments_whichever_side_it_is_entered_from() {
    // Entered forward with only segment 1: segment 2 arriving later is not blended in.
    let mut fwd = Rig::new(300, 4);
    fwd.publish(1);
    fwd.pos = 100;
    fwd.step(36);
    fwd.publish(2);
    let late = fwd.step(16);
    let alone = separated(1, &fwd.mix);
    assert_eq!(
        late[0][..6],
        alone[136 - 64][..6],
        "segment 1 alone at frame 136"
    );

    // Entered from the other side with both present: the same frame is the offline pair.
    let mut back = Rig::new(300, 4);
    back.publish(1);
    back.publish(2);
    back.reader.set_direction(Direction::Backward);
    back.pos = 170;
    let got = back.step(34)[0]; // frame 136, reached from the body of segment 2
    let pair = offline(&back.mix, 136, 3);
    assert!(got[..6]
        .iter()
        .zip(pair)
        .all(|(g, w)| (g - w).abs() <= 1e-6));
}

#[test]
fn unity_stem_mixer_output_equals_the_plain_track() {
    let mut rig = Rig::new(900, 4);
    let mut mixer = StemMixer::new(Arc::new(StemMixerControl::new()));
    let mut check = |mix: &[[f32; 2]], from: i64, out: &[[f32; 8]]| {
        for (i, frame) in out.iter().enumerate() {
            let [l, r] = mixer.mix_frame(frame);
            let m = mix[from as usize + i];
            assert!((l - m[0]).abs() <= 1e-4 && (r - m[1]).abs() <= 1e-4);
        }
    };
    for (step, c) in [(3, 0), (6, 1), (9, 2), (14, 4)] {
        while rig.pos < step * 20 {
            let from = rig.pos;
            let out = rig.step(20);
            check(&rig.mix, from, &out);
        }
        rig.publish(c);
    }
    for _ in 0..5 {
        let out = rig.read(500, 60); // a loop played five times
        check(&rig.mix, 500, &out);
    }
    rig.reader.set_direction(Direction::Backward);
    rig.pos = 880;
    while rig.pos > 700 {
        let out = rig.step(30);
        check(&rig.mix, rig.pos, &out);
    }
}

#[test]
fn buses_sum_to_the_mix_through_seeks_arrivals_evictions_and_reversals() {
    let mut rig = Rig::new(900, 4);
    let mut seed = 7_u32;
    let mut next = |n: u32| {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        (seed >> 8) % n
    };
    for _ in 0..600 {
        match next(10) {
            0 | 1 => rig.publish(next(15)),
            2 => rig.pos = i64::from(next(1_000)),
            3 => {
                let dir = [Direction::Forward, Direction::Backward][next(2) as usize];
                rig.reader.set_direction(dir);
            }
            _ => {
                let n = 1 + next(150) as usize;
                if rig.reader.direction() == Direction::Backward && rig.pos < n as i64 {
                    rig.pos = 950;
                }
                rig.step(n);
            }
        }
    }
    assert!(rig.reader.stats().separated_frames > 0 && rig.reader.stats().fallback_frames > 0);
}

#[test]
fn interleaved_streams_keep_their_own_crossfades() {
    let mix = track(600);
    let window = new_window(6);
    let mut alone = reader_on(&mix, &window);
    let mut busy = reader_on(&mix, &window);
    for (i, from) in (0..560).step_by(20).enumerate() {
        if i == 6 {
            publish(&window, 2, &mix);
        }
        if i == 9 {
            publish(&window, 7, &mix);
            publish(&window, 8, &mix);
        }
        let mut prefetch = [[0.0_f32; 8]; 40];
        busy.read_frames(450, &mut prefetch);
        let (mut a, mut b) = ([[0.0_f32; 8]; 20], [[0.0_f32; 8]; 20]);
        alone.read_frames(from, &mut a);
        busy.read_frames(from, &mut b);
        assert_eq!(a, b, "ring read at {from}");
        assert_eq!(busy.last_read().repositioned, from == 0);
    }
    assert_eq!(busy.stats().hard_switches, 0);
}

#[test]
fn a_segment_that_outlives_the_track_needs_no_fade_out() {
    let mut rig = Rig::new(270, 4);
    (0..4).for_each(|c| rig.publish(c));
    rig.step(270);
    assert_eq!(rig.reader.stats().fallback_frames, 0);
}

#[test]
fn reads_past_either_end_are_silent_and_count_only_decoded_frames() {
    let mut rig = Rig::new(100, 4);
    let mut out = [[1.0_f32; 8]; 30];
    assert_eq!(rig.reader.read_frames(-10, &mut out), 30);
    assert!(out[..10].iter().all(|f| *f == [0.0; 8]));
    assert_eq!(rig.reader.read_frames(90, &mut out), 10);
    assert!(out[10..].iter().all(|f| *f == [0.0; 8]));
    assert_eq!(rig.reader.read_frames(200, &mut out), 0);
}

#[test]
fn a_crossfade_must_fit_inside_the_overlap() {
    let window = new_window(2);
    let make = |x| LiveStemReader::with_crossfade(VecMix(track(10)), Arc::clone(&window), 16, x);
    assert!(make(0).is_err());
    assert!(matches!(
        make(OVERLAP),
        Err(StemWindowError::Crossfade { overlap: 31, .. })
    ));
    assert!(make(OVERLAP - 1).is_ok());
    assert!(LiveStemReader::new(VecMix(track(10)), Arc::clone(&window), 16).is_err());
}

/// Two threads: the worker republishes segments (evicting as it goes) while the reader plays the
/// track over and over. Every frame must still sum to the mix and stay finite.
#[test]
fn stress_reader_keeps_its_sums_while_a_writer_republishes() {
    let mix = Arc::new(track(1_000));
    let window = new_window(3);
    let start = Arc::new(Barrier::new(2));
    let done = Arc::new(AtomicBool::new(false));
    let writer = {
        let (mix, window, start, done) = (
            Arc::clone(&mix),
            Arc::clone(&window),
            Arc::clone(&start),
            Arc::clone(&done),
        );
        std::thread::spawn(move || {
            start.wait();
            for round in 0..3_000_u32 {
                if let Some(mut w) = window.begin_write(round % 16) {
                    w.write_frames(0, &separated(round % 16, &mix));
                    w.publish();
                }
            }
            done.store(true, SeqCst);
        })
    };
    let mut reader = reader_on(&mix, &window);
    let mut out = [[0.0_f32; 8]; 50];
    start.wait();
    let mut passes = 0;
    while !done.load(SeqCst) || passes == 0 {
        for from in (0..1_000).step_by(50) {
            window.publish_want(from, Direction::Forward);
            reader.read_frames(from, &mut out);
            assert_sums(&mix, from, &out);
            assert!(out.iter().flatten().all(|v| v.is_finite()));
        }
        passes += 1;
    }
    writer.join().expect("writer thread");
}
