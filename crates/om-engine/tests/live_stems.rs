//! Live stem decks against plain decks (metric M4): the same transport script renders the same
//! audio at unity stem gains through fallback, crossfades, separated stems, seeks, loops and rate
//! changes. A worker thread in the test publishes segments into the window, as the separation
//! service will. Signals are rendered to buffers only; nothing is played.

use om_core::{Command, LiveStemState};
use om_engine::deck::{Deck, DeckAudio, SegmentGrid, StemWake, StemWindow};
use om_engine::quantizer::Loop;
use om_engine::{AudioCallback, DjEngine};
use om_testing::fs::TempDir;
use om_testing::wait::{wait_until, DEFAULT_POLL};
use om_testing::wav::write_float_wav;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

const RATE: f64 = 44_100.0;
const BLOCK: usize = 256;
const FRAMES: usize = 120_000;
/// Loop prefetch slots of 16 Ki frames, so the worker's want frame (the ring's read head behind a
/// loop slot) stays near the loop.
const PREFETCH: i64 = 16_384;
/// Four slots: just the segments around the want frame, so the worker evicts as the deck moves.
const SLOTS: usize = 4;
const WAIT: Duration = Duration::from_secs(10);
/// Bus 3 ("other") muted: fallback plays 3/4 of the mix, separated audio 0.5 + 0.3 + 0.1.
const FALLBACK_LEVEL: f32 = 0.75;
const SEPARATED_LEVEL: f32 = 0.9;

/// The track: three tones and a slow ramp, so a frame off anywhere shows.
fn mix(n: usize) -> [f32; 2] {
    let t = n as f32 / RATE as f32;
    let tau = std::f32::consts::TAU;
    let tones = 0.3 * (tau * 110.0 * t).sin() + 0.2 * (tau * 1_234.0 * t).sin();
    let ramp = 0.2 * n as f32 / FRAMES as f32;
    [
        tones + ramp,
        0.8 * tones - ramp + 0.1 * (tau * 440.0 * t).sin(),
    ]
}

fn write_track(path: &Path) -> Vec<[f32; 2]> {
    let frames: Vec<[f32; 2]> = (0..FRAMES).map(mix).collect();
    write_float_wav(path, 2, RATE as u32, frames.as_flattened());
    frames
}

/// Segments of 32,768 frames every 24,576 (8,192 frames of overlap).
fn window() -> Arc<StemWindow> {
    let grid = SegmentGrid::new(32_768, 24_576, RATE as u32, RATE as u32).expect("grid");
    Arc::new(StemWindow::new(grid, SLOTS, Arc::new(StemWake::new())).expect("window"))
}

/// Stands in for the separation worker: publishes the segments around the decoder's want frame
/// (one behind, two ahead) as a fixed split of the mix. Serves nothing until enabled.
struct Worker {
    window: Arc<StemWindow>,
    enabled: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl Worker {
    fn spawn(window: Arc<StemWindow>, track: Vec<[f32; 2]>) -> Self {
        let enabled = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let handle = {
            let (window, enabled, stop) = (window.clone(), enabled.clone(), stop.clone());
            std::thread::spawn(move || {
                let mut seen = window.wake().count();
                while !stop.load(SeqCst) {
                    if enabled.load(SeqCst) {
                        serve(&window, &track);
                    }
                    seen = window.wake().wait(seen, Duration::from_millis(20));
                }
            })
        };
        Self {
            window,
            enabled,
            stop,
            handle: Some(handle),
        }
    }

    fn enable(&self) {
        self.enabled.store(true, SeqCst);
        self.window.wake().notify();
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop.store(true, SeqCst);
        self.window.wake().notify();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn serve(window: &StemWindow, track: &[[f32; 2]]) {
    let grid = *window.grid();
    let c = grid.segment_at(window.want().frame);
    for s in c.saturating_sub(1)..=c + 2 {
        if grid.start(s) >= track.len() as i64 || window.contains(s) {
            continue;
        }
        let Some(mut writer) = window.begin_write(s) else {
            continue;
        };
        let frames: Vec<[f32; 6]> = (grid.start(s)..grid.end(s))
            .map(|f| {
                let [l, r] = track.get(f as usize).copied().unwrap_or([0.0; 2]);
                [0.5 * l, 0.5 * r, 0.3 * l, 0.3 * r, 0.1 * l, 0.1 * r]
            })
            .collect();
        writer.write_frames(0, &frames);
        writer.publish();
    }
}

struct Player {
    deck: Deck,
    audio: DeckAudio,
}

impl Player {
    fn new(track: &Path) -> Self {
        let (deck, mut audio) = Deck::with_prefetch(1 << 16, PREFETCH);
        audio.prepare(RATE, BLOCK);
        deck.load(track).expect("track loads");
        Self { deck, audio }
    }

    /// Renders paused blocks until the deck sits at `position` with audio buffered.
    fn settle(&mut self, position: i64) {
        let (mut l, mut r) = ([0.0_f32; 64], [0.0_f32; 64]);
        let settled = wait_until(WAIT, DEFAULT_POLL, || {
            self.audio.render_stereo(&mut l, &mut r);
            self.deck.position_frames() == position && self.deck.buffered_frames() >= BLOCK * 4
        });
        assert!(settled, "deck did not settle at {position}");
    }

    /// Renders one device-paced block of the left channel.
    fn block(&mut self) -> Vec<f32> {
        assert!(
            wait_until(WAIT, DEFAULT_POLL, || self.deck.buffered_frames()
                >= BLOCK * 3),
            "decoder stalled"
        );
        let (mut l, mut r) = (vec![0.0_f32; BLOCK], vec![0.0_f32; BLOCK]);
        self.audio.render_stereo(&mut l, &mut r);
        assert!(l.iter().chain(&r).all(|v| v.is_finite()));
        l.extend_from_slice(&r);
        l
    }

    fn render(&mut self, blocks: usize, mut before: impl FnMut(&Deck, usize)) -> Vec<f32> {
        let mut out = Vec::new();
        for b in 0..blocks {
            before(&self.deck, b);
            out.extend(self.block());
        }
        out
    }

    fn seek(&mut self, position: i64) {
        self.deck.pause();
        self.deck.seek(position);
        self.settle(position);
    }
}

fn assert_close(a: &[f32], b: &[f32], what: &str) {
    assert_eq!(a.len(), b.len(), "{what}: length");
    for (i, (x, y)) in a.iter().zip(b).enumerate() {
        assert!((x - y).abs() <= 1e-4, "{what}: sample {i}: {x} vs {y}");
    }
}

fn scaled(x: &[f32], gain: f32) -> Vec<f32> {
    x.iter().map(|v| v * gain).collect()
}

fn matches(live: &[f32], plain: &[f32], gain: f32) -> bool {
    live.iter()
        .zip(plain)
        .all(|(x, y)| (x - y * gain).abs() <= 1e-4)
}

/// Seeks, a loop, a hotcue and rate changes; `at_block` runs before every block with a running
/// count, so a live run can let stems arrive in the middle.
fn transport_script(p: &mut Player, mut at_block: impl FnMut(usize)) -> Vec<f32> {
    let mut count = 0;
    let mut tick = |_: &Deck, _: usize| {
        at_block(count);
        count += 1;
    };
    let mut out = Vec::new();
    p.deck.play();
    out.extend(p.render(60, &mut tick));
    p.seek(70_000);
    p.deck.play();
    out.extend(p.render(30, &mut tick));
    p.deck.pause();
    p.deck.set_hotcue(0, 100_000);
    assert!(p.deck.set_loop(Loop {
        start: 30_000,
        end: 34_096,
    }));
    p.seek(31_000);
    assert!(wait_until(WAIT, DEFAULT_POLL, || p
        .deck
        .is_loop_prefetched()));
    p.deck.play();
    out.extend(p.render(64, &mut tick));
    p.deck.pause();
    p.deck.exit_loop();
    p.deck.trigger_hotcue(0);
    p.settle(100_000);
    p.deck.play();
    out.extend(p.render(30, |deck, b| {
        tick(deck, b);
        deck.set_rate(1.0 + 0.2 * (b as f64 * 0.37).sin());
    }));
    out
}

#[test]
fn live_deck_matches_the_plain_deck_through_fallback_stems_seeks_loops_and_rate_changes() {
    let dir = TempDir::new("om_engine_live_m4");
    let path = dir.file("track.wav");
    let track = write_track(&path);

    let mut plain = Player::new(&path);
    plain.settle(0);
    let expected = transport_script(&mut plain, |_| {});

    let mut live = Player::new(&path);
    let window = window();
    let worker = Worker::spawn(window.clone(), track);
    live.deck
        .load_live_stems(&path, window)
        .expect("live stems");
    live.settle(0);
    assert_eq!(live.deck.live_stems().state, LiveStemState::Pending);
    let got = transport_script(&mut live, |b| {
        if b == 4 {
            worker.enable();
        }
    });
    assert_close(&got, &expected, "live vs plain");

    let status = live.deck.live_stems();
    assert!(status.fallback_frames > 0, "{status:?}");
    assert!(status.separated_frames > 0, "{status:?}");
    assert_eq!(
        status.hard_switches, 0,
        "the worker never evicts a segment in use"
    );
    assert_eq!(live.deck.underrun_count(), 0);
}

/// Renders the plain and live players in lockstep until `blocks` consecutive live blocks are the
/// plain ones at `gain`, giving up after 400 blocks.
fn lockstep_until(plain: &mut Player, live: &mut Player, gain: f32, blocks: usize) -> bool {
    let mut run = 0;
    for _ in 0..400 {
        let (p, l) = (plain.block(), live.block());
        run = if matches(&l, &p, gain) { run + 1 } else { 0 };
        if run == blocks {
            return true;
        }
    }
    false
}

/// A pair of decks on one track: plain, and live with "other" muted and the worker disabled.
fn muted_pair(dir: &TempDir) -> (Player, Player, Worker) {
    let path = dir.file("track.wav");
    let track = write_track(&path);
    let plain = Player::new(&path);
    let live = Player::new(&path);
    live.deck.stem_control().set_muted(3, true);
    let window = window();
    let worker = Worker::spawn(window.clone(), track);
    live.deck
        .load_live_stems(&path, window)
        .expect("live stems");
    (plain, live, worker)
}

#[test]
fn separated_stems_reach_the_ear_after_the_fallback() {
    let dir = TempDir::new("om_engine_live_ear");
    let (mut plain, mut live, worker) = muted_pair(&dir);
    plain.settle(0);
    live.settle(0);
    plain.deck.play();
    live.deck.play();
    let (p, l) = (plain.render(8, |_, _| {}), live.render(8, |_, _| {}));
    assert_close(
        &l,
        &scaled(&p, FALLBACK_LEVEL),
        "fallback: a quarter per stem",
    );

    worker.enable();
    assert!(
        lockstep_until(&mut plain, &mut live, SEPARATED_LEVEL, 16),
        "separated stems never reached the output: {:?}",
        live.deck.live_stems()
    );
    let status = live.deck.live_stems();
    assert_eq!(status.state, LiveStemState::Ready);
    let first = status.first_full_frame.expect("a separated frame");
    assert!(live.deck.position_frames() > first);
    assert_eq!(status.hard_switches, 0);
}

#[test]
fn a_loop_set_before_stems_were_ready_plays_separated_stems_once_they_are() {
    let dir = TempDir::new("om_engine_live_loop");
    let (mut plain, mut live, worker) = muted_pair(&dir);
    for p in [&mut plain, &mut live] {
        p.settle(0);
        assert!(p.deck.set_loop(Loop {
            start: 30_000,
            end: 34_096,
        }));
        p.seek(31_000);
        assert!(wait_until(WAIT, DEFAULT_POLL, || p
            .deck
            .is_loop_prefetched()));
        p.deck.play();
    }
    // Two passes through the loop, the second from its fallback-filled prefetch slot.
    let (p, l) = (plain.render(32, |_, _| {}), live.render(32, |_, _| {}));
    assert_close(&l, &scaled(&p, FALLBACK_LEVEL), "fallback in the loop");

    worker.enable();
    assert!(
        lockstep_until(&mut plain, &mut live, SEPARATED_LEVEL, 32),
        "the loop never played separated stems: {:?}",
        live.deck.live_stems()
    );
    assert!(live.deck.is_looping());
    assert!((30_000..34_096).contains(&live.deck.position_frames()));
}

#[test]
fn load_stems_command_attaches_a_live_set_and_the_snapshot_reports_it() {
    let dir = TempDir::new("om_engine_live_cmd");
    let path = dir.file("track.wav");
    let track = write_track(&path);
    let (engine, mut audio) = DjEngine::new(2);
    audio.prepare(RATE, BLOCK);
    engine.deck(0).load(&path).unwrap();
    let window = window();
    let worker = Worker::spawn(window.clone(), track);
    let set = engine.register_live_stem_set(&path, window);
    let sink = engine.command_sink(None);
    assert_eq!(engine.snapshot().decks[0].stems_live, LiveStemState::Off);

    sink.send(Command::LoadStems { deck: 0, set }).unwrap();
    let snap = engine.snapshot();
    assert_eq!(snap.decks[0].stems_live, LiveStemState::Pending);
    assert!(snap.stems[0].iter().all(|s| s.available));
    assert_eq!(snap.decks[1].stems_live, LiveStemState::Off);
    // Deck 1 has no track: the deck's own error comes back.
    assert!(sink.send(Command::LoadStems { deck: 1, set }).is_err());

    worker.enable();
    let mut bufs = [[0.0_f32; BLOCK]; 4];
    assert!(wait_until(WAIT, DEFAULT_POLL, || {
        let [a, b, c, d] = &mut bufs;
        let mut outs: [&mut [f32]; 4] = [a, b, c, d];
        audio.process(&[], &mut outs);
        engine.snapshot().decks[0].stems_live == LiveStemState::Ready
    }));
}
