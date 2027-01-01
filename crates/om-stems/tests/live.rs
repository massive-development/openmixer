//! The live separation service with a controlled network (metrics M1, M2 and M10 of the real-time
//! stems design). Against bare windows, where the test plays the decoder: which segment runs
//! first across decks, reverse play, loops, stale runs, unregistering, failures and a missing
//! model. Against real decks: the seek-to-stems gap and transparency. Signals are rendered to
//! buffers only; nothing is played.

use om_core::LiveStemState;
use om_engine::deck::{Deck, DeckAudio, Direction, StemWindow};
use om_engine::quantizer::Loop;
use om_stems::{
    ControlledInference, InferenceControl, Latency, LiveServiceState, LiveStemConfig, LiveStemDeck,
    LiveStemError, LiveStemService, MemorySource, ModelContract, StemError,
};
use om_testing::fs::TempDir;
use om_testing::wait::{wait_until, DEFAULT_POLL};
use om_testing::wav::write_float_wav;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

const RATE: f64 = 44_100.0;
const WAIT: Duration = Duration::from_secs(10);
/// Window-level segments: 8,192 model frames every 6,144 (2,048 of overlap).
const SEG: usize = 8_192;
const HOP: usize = 6_144;
const SEGMENTS: u32 = 12;

fn contract(segment: usize) -> ModelContract {
    ModelContract {
        segment_samples: segment,
        ..ModelContract::htdemucs()
    }
}

/// The tests that render in real time or measure wall-clock gaps take turns, so they do not
/// starve each other's workers.
static REAL_TIME: Mutex<()> = Mutex::new(());

fn real_time() -> MutexGuard<'static, ()> {
    REAL_TIME.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Two high tones: a segment's mean stays near zero, so the network's normalisation leaves the
/// fixed split exact to well under 1e-4.
fn tones(n: usize, rate: f64) -> [f32; 2] {
    let t = n as f64 / rate;
    let tau = std::f64::consts::TAU;
    let a = 0.3 * (tau * 1_000.0 * t).sin() + 0.2 * (tau * 2_345.0 * t).sin();
    let b = 0.8 * a + 0.1 * (tau * 3_210.0 * t).sin();
    [a as f32, b as f32]
}

fn frames_for(segments: u32) -> usize {
    SEG + (segments as usize - 1) * HOP
}

fn memory_track(segments: u32) -> MemorySource {
    let frames: Vec<[f32; 2]> = (0..frames_for(segments)).map(|n| tones(n, RATE)).collect();
    MemorySource::new(frames, RATE)
}

/// A service on one controlled network; it opens the gate when dropped, so a failing test never
/// leaves the worker stuck in a run.
struct Rig {
    service: LiveStemService,
    control: InferenceControl,
}

impl Rig {
    /// A worker that predicts nothing (zero run time and margin): plans follow the want exactly.
    fn new(latency: Latency, stoppable: bool, max_retries: u32) -> Self {
        Self::with_segment(SEG, latency, stoppable, max_retries)
    }

    fn with_segment(segment: usize, latency: Latency, stoppable: bool, max_retries: u32) -> Self {
        let (inference, control) = ControlledInference::new(latency);
        let inference = if stoppable {
            inference
        } else {
            inference.unstoppable()
        };
        let config = LiveStemConfig {
            fixed_estimate: Some(Duration::ZERO),
            predict_margin: Duration::ZERO,
            max_retries,
            ..LiveStemConfig::default()
        };
        let service = LiveStemService::start(move || Ok(inference), contract(segment), config);
        assert!(
            wait_until(WAIT, DEFAULT_POLL, || service.state()
                == LiveServiceState::Ready),
            "the service never became ready: {:?}",
            service.state()
        );
        Self { service, control }
    }

    fn register(&self) -> LiveStemDeck {
        match self
            .service
            .register_source(Box::new(memory_track(SEGMENTS)))
        {
            Ok(deck) => deck,
            Err(e) => panic!("register: {e}"),
        }
    }

    fn wait_separated(&self, n: u64) {
        assert!(
            wait_until(WAIT, DEFAULT_POLL, || self.service.stats().separated >= n),
            "expected {n} separated segments: {:?}",
            self.service.stats()
        );
        assert_eq!(self.service.stats().separated, n, "one run too many");
    }

    /// Lets the next gated run finish and waits for it to land in a window.
    fn release_one(&self, separated: u64) {
        self.control.release(1);
        self.wait_separated(separated);
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.control.open();
    }
}

fn held(window: &StemWindow) -> Vec<u32> {
    (0..SEGMENTS).filter(|&c| window.contains(c)).collect()
}

fn wait_holding(window: &StemWindow, segments: &[u32]) {
    assert!(
        wait_until(WAIT, DEFAULT_POLL, || segments
            .iter()
            .all(|&c| window.contains(c))),
        "the window never held {segments:?}: it holds {:?}",
        held(window)
    );
}

/// The body (single-segment region) of segment `c`, 1,000 frames in.
fn body(window: &StemWindow, c: u32) -> i64 {
    window.grid().end(c - 1) + 1_000
}

#[test]
fn m2_the_deck_whose_reader_needs_a_segment_first_is_served_first() {
    let rig = Rig::new(Latency::Gate, false, 2);
    let (a, b) = (rig.register(), rig.register());
    // Both decks start at frame 0 and get their first three segments.
    rig.control.release(6);
    rig.wait_separated(6);
    assert_eq!(held(&a.window), [0, 1, 2]);
    assert_eq!(held(&b.window), [0, 1, 2]);

    // A seeks first, and its run is held at the gate while B seeks too. Both wants sit 3,096
    // frames before their next segment; B plays twice as fast.
    b.window.set_rate(2.0);
    a.window
        .publish_reposition(body(&a.window, 5), Direction::Forward);
    assert!(rig.control.wait_started(7, WAIT));
    b.window
        .publish_reposition(body(&b.window, 3), Direction::Forward);
    rig.release_one(7);
    assert!(a.window.contains(5), "the run in progress lands");
    // B's reader is inside segment 3 already; A needs segment 6 in 70 ms.
    rig.release_one(8);
    assert!(b.window.contains(3));
    assert!(
        !a.window.contains(6),
        "A went first although B needs its segment now"
    );
    // B reaches segment 4 in 35 ms at rate 2, A segment 6 in 70 ms: A's earlier seek does not
    // matter.
    rig.release_one(9);
    assert!(b.window.contains(4));
    assert!(!a.window.contains(6));
    rig.release_one(10);
    assert!(
        a.window.contains(6),
        "then A: 70 ms against B's segment 5 at 105 ms"
    );
    rig.release_one(11);
    assert!(b.window.contains(5));
}

#[test]
fn m10_a_deck_playing_backward_is_filled_behind_its_want() {
    let rig = Rig::new(Latency::Gate, false, 2);
    let d = rig.register();
    rig.control.release(3);
    rig.wait_separated(3);
    d.window
        .publish_reposition(body(&d.window, 8), Direction::Backward);
    for (n, c) in [(4, 8), (5, 7), (6, 6)] {
        rig.release_one(n);
        assert!(
            d.window.contains(c),
            "segment {c} next: {:?}",
            held(&d.window)
        );
    }
    // Nothing ahead of a deck that plays backward.
    rig.control.open();
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(rig.control.started(), 6);
    assert!(!d.window.contains(9));
}

#[test]
fn a_loop_keeps_the_segments_its_slot_plays_while_the_want_moves_on() {
    let rig = Rig::new(Latency::Gate, false, 2);
    let d = rig.register();
    rig.control.release(3);
    rig.wait_separated(3);
    // The deck loops inside segment 4 from its prefetch slot while its ring, and so its want,
    // sits beyond the loop.
    let g = *d.window.grid();
    d.window
        .publish_hold(Some((g.end(3) + 100, g.start(5) - 100)));
    assert_eq!(d.window.hold(), Some((4, 4)));
    d.window
        .publish_reposition(body(&d.window, 8), Direction::Forward);
    // The slot's segment first, then the ring's.
    rig.release_one(4);
    assert!(d.window.contains(4), "{:?}", held(&d.window));
    rig.control.open();
    wait_holding(&d.window, &[4, 8, 9]);
    // The ring moves on; the loop's segment is never evicted for it.
    d.window
        .publish_want(body(&d.window, 10), Direction::Forward);
    wait_holding(&d.window, &[10, 11]);
    assert!(d.window.contains(4), "{:?}", held(&d.window));
}

#[test]
fn a_run_that_went_stale_is_stopped_and_the_new_target_served() {
    let rig = Rig::new(Latency::Gate, true, 2);
    let d = rig.register();
    // Segment 0 runs, held at the gate; the deck seeks far away.
    assert!(rig.control.wait_started(1, WAIT));
    d.window
        .publish_reposition(body(&d.window, 8), Direction::Forward);
    assert!(
        wait_until(WAIT, DEFAULT_POLL, || rig.service.stats().stopped_runs == 1),
        "{:?}",
        rig.service.stats()
    );
    assert_eq!(rig.control.stopped(), 1, "the network was told to stop");
    rig.control.open();
    wait_holding(&d.window, &[8, 9, 10]);
    assert!(!d.window.contains(0));
    assert_eq!(
        rig.service.stats().failed_runs,
        0,
        "a stop is not a failure"
    );
}

#[test]
fn a_stale_run_that_cannot_be_stopped_finishes_and_is_dropped() {
    let rig = Rig::new(Latency::Gate, false, 2);
    let d = rig.register();
    assert!(rig.control.wait_started(1, WAIT));
    d.window
        .publish_reposition(body(&d.window, 8), Direction::Forward);
    rig.control.release(1);
    assert!(
        wait_until(WAIT, DEFAULT_POLL, || rig.service.stats().dropped == 1),
        "{:?}",
        rig.service.stats()
    );
    rig.control.open();
    wait_holding(&d.window, &[8, 9, 10]);
    assert!(
        !d.window.contains(0),
        "the stale segment never reached the window"
    );
    assert_eq!(rig.service.stats().stopped_runs, 0);
}

#[test]
fn unregistering_a_deck_stops_its_run_and_serves_it_no_more() {
    let rig = Rig::new(Latency::Gate, true, 2);
    let d = rig.register();
    assert_eq!(rig.service.stats().decks, 1);
    assert!(rig.control.wait_started(1, WAIT));
    rig.service.unregister(d.id);
    assert_eq!(rig.service.stats().decks, 0);
    assert!(
        wait_until(WAIT, DEFAULT_POLL, || rig.service.stats().stopped_runs == 1),
        "{:?}",
        rig.service.stats()
    );
    rig.control.open();
    d.window
        .publish_reposition(body(&d.window, 4), Direction::Forward);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(rig.control.started(), 1);
    assert!(held(&d.window).is_empty());
    // Unknown and repeated ids are ignored.
    rig.service.unregister(d.id);
}

#[test]
fn a_deck_that_closes_its_window_is_dropped_and_the_others_still_served() {
    let rig = Rig::new(Latency::Gate, true, 2);
    rig.control.open();
    let (a, b) = (rig.register(), rig.register());
    wait_holding(&a.window, &[0, 1, 2]);
    wait_holding(&b.window, &[0, 1, 2]);
    // What `Deck::load` does when the deck moves on to another track.
    a.window.close();
    assert!(
        wait_until(WAIT, DEFAULT_POLL, || rig.service.stats().decks == 1),
        "{:?}",
        rig.service.stats()
    );
    a.window
        .publish_reposition(body(&a.window, 8), Direction::Forward);
    b.window
        .publish_reposition(body(&b.window, 8), Direction::Forward);
    wait_holding(&b.window, &[8, 9, 10]);
    std::thread::sleep(Duration::from_millis(50));
    assert!(!a.window.contains(8));
    assert_eq!(rig.service.stats().separated, 9);
}

#[test]
fn a_failing_segment_is_retried_and_then_left_to_the_fallback() {
    let rig = Rig::new(Latency::Gate, true, 2);
    rig.control.open();
    rig.control.fail_next(2);
    let d = rig.register();
    wait_holding(&d.window, &[0, 1, 2]);
    let stats = rig.service.stats();
    assert_eq!(rig.control.failed(), 2);
    assert_eq!((stats.failed_runs, stats.abandoned), (2, 0), "{stats:?}");
    assert!(stats
        .last_error
        .is_some_and(|e| e.contains("injected failure")));

    // A segment that keeps failing gets its retries and no more; the deck keeps its fallback.
    rig.control.fail_always(true);
    d.window
        .publish_reposition(body(&d.window, 8), Direction::Forward);
    assert!(
        wait_until(WAIT, DEFAULT_POLL, || rig.service.stats().abandoned == 3),
        "{:?}",
        rig.service.stats()
    );
    // Three given up in a row mean the network is broken: the service says so and stops.
    assert!(
        wait_until(WAIT, DEFAULT_POLL, || matches!(
            rig.service.state(),
            LiveServiceState::Unavailable(why) if why.contains("injected failure")
        )),
        "{:?}",
        rig.service.state()
    );
    let stats = rig.service.stats();
    assert_eq!(stats.failed_runs, 2 + 3 * 3, "three runs each: {stats:?}");
    assert!(![8, 9, 10].iter().any(|&c| d.window.contains(c)));
}

#[test]
fn a_graphics_device_that_keeps_failing_is_rebuilt_on_cpu() {
    let built = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = Arc::clone(&built);
    let factory = move |device: om_stems::Device| {
        let (inference, control) = ControlledInference::new(Latency::Delay(Duration::ZERO));
        control.fail_always(device != om_stems::Device::Cpu);
        seen.lock().unwrap().push(device);
        Ok(inference)
    };
    let config = LiveStemConfig {
        fixed_estimate: Some(Duration::ZERO),
        predict_margin: Duration::ZERO,
        max_retries: 0,
        ..LiveStemConfig::default()
    };
    let service = LiveStemService::start_on(om_stems::Device::Cuda, factory, contract(SEG), config);
    let d = service
        .register_source(Box::new(memory_track(SEGMENTS)))
        .expect("register");
    wait_holding(&d.window, &[0, 1, 2]);
    assert_eq!(
        *built.lock().unwrap(),
        [om_stems::Device::Cuda, om_stems::Device::Cpu]
    );
    assert_eq!(service.state(), LiveServiceState::Ready);
    let outcome = service.device().expect("device");
    assert_eq!(
        (outcome.requested, outcome.used),
        (om_stems::Device::Cuda, om_stems::Device::Cpu)
    );
    assert!(outcome
        .fallback_reason
        .is_some_and(|why| why.contains("injected failure")));
}

#[test]
fn a_held_offline_run_rests_its_network_and_finishes_once_released() {
    let (inference, control) = ControlledInference::new(Latency::Delay(Duration::ZERO));
    let held = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let hold = Arc::clone(&held);
    let separator = om_stems::HtDemucsSeparator::new("held", 1, inference, contract(SEG))
        .expect("separator")
        .pausing_while(Arc::new(move || {
            hold.load(std::sync::atomic::Ordering::SeqCst)
        }));
    let job = std::thread::spawn(move || {
        let audio = vec![0.25_f32; SEG * 2];
        let mut input = om_stems::SliceSource::stereo(&audio, &audio, 44_100.0);
        let mut sink = om_stems::StemSetSink::new(44_100.0);
        om_stems::StemSeparator::separate_to(
            &separator,
            &mut input,
            &mut sink,
            &om_analysis::NullAnalysisContext,
        )
    });
    assert!(wait_until(WAIT, DEFAULT_POLL, || control.rested() == 1));
    assert_eq!(control.started(), 0, "no segment runs while held");
    held.store(false, std::sync::atomic::Ordering::SeqCst);
    job.join().expect("job").expect("separates");
    assert!(control.started() > 0);
}

#[test]
fn a_model_that_cannot_be_loaded_leaves_the_service_unavailable() {
    let service = LiveStemService::start(
        || {
            Err::<ControlledInference, _>(StemError::Source(
                "no model file at models/htdemucs.onnx".into(),
            ))
        },
        contract(SEG),
        LiveStemConfig::default(),
    );
    assert!(wait_until(WAIT, DEFAULT_POLL, || matches!(
        service.state(),
        LiveServiceState::Unavailable(_)
    )));
    let LiveServiceState::Unavailable(why) = service.state() else {
        unreachable!()
    };
    assert!(why.contains("no model file"), "{why}");
    match service.register_source(Box::new(memory_track(3))) {
        Err(LiveStemError::Unavailable(_)) => {}
        Err(e) => panic!("wrong error: {e}"),
        Ok(_) => panic!("registered without a model"),
    }
    assert!(service.register(Path::new("missing.wav")).is_err());
}

#[test]
fn a_panicking_loader_or_an_unusable_contract_leaves_the_service_unavailable() {
    let panicking = LiveStemService::start(
        || -> Result<ControlledInference, StemError> {
            panic!("loader bug (expected by the test)")
        },
        contract(SEG),
        LiveStemConfig::default(),
    );
    let broken = LiveStemService::start(
        || Ok(ControlledInference::new(Latency::Gate).0),
        contract(0),
        LiveStemConfig::default(),
    );
    for (service, reason) in [(&panicking, "panicked"), (&broken, "contract")] {
        assert!(wait_until(WAIT, DEFAULT_POLL, || matches!(
            service.state(),
            LiveServiceState::Unavailable(_)
        )));
        let LiveServiceState::Unavailable(why) = service.state() else {
            unreachable!()
        };
        assert!(why.contains(reason), "{why}");
    }
}

#[test]
fn a_48k_track_gets_drums_bass_and_vocals_at_its_own_rate() {
    let (inference, control) = ControlledInference::new(Latency::Gate);
    control.open();
    // The model's "other" (0.3) never reaches the window.
    let inference = inference.with_gains([0.1, 0.2, 0.3, 0.4]);
    let service = LiveStemService::start(
        move || Ok(inference),
        contract(SEG),
        LiveStemConfig::default(),
    );
    let rate = 48_000.0;
    let tone = |n: usize| {
        let x = (std::f64::consts::TAU * 3_000.0 * n as f64 / rate).sin() as f32;
        [0.5 * x, -0.25 * x]
    };
    let mix: Vec<[f32; 2]> = (0..40_000).map(tone).collect();
    let deck = match service.register_source(Box::new(MemorySource::new(mix.clone(), rate))) {
        Ok(deck) => deck,
        Err(e) => panic!("register: {e}"),
    };
    let g = *deck.window.grid();
    assert_eq!((g.model_rate(), g.file_rate()), (44_100, 48_000));
    wait_holding(&deck.window, &[1]);
    let pin = deck.window.pin(1).expect("segment 1");
    assert_eq!(pin.frames(), g.frames(1));
    // Away from the segment's edges, where resampling it alone rings: a frame off would show.
    for f in (g.start(1) + 500..g.end(1) - 500).step_by(7) {
        let [l, r] = mix[f as usize];
        let expected = [0.1 * l, 0.1 * r, 0.2 * l, 0.2 * r, 0.4 * l, 0.4 * r];
        let got = pin.frame(f);
        for (x, y) in got.iter().zip(expected) {
            assert!((x - y).abs() < 2e-3, "frame {f}: {got:?} vs {expected:?}");
        }
    }
}

// ---- Real decks ----

const BLOCK: usize = 256;
/// Deck-level segments, as in the engine's live tests.
const DECK_SEG: usize = 32_768;
const DECK_FRAMES: usize = 150_000;
/// "Other" muted: fallback plays 3/4 of the mix, separated audio drums + bass + vocals.
const FALLBACK_LEVEL: f32 = 0.75;
const SEPARATED_LEVEL: f32 = 0.9;

fn write_track(path: &Path, frames: usize) {
    let samples: Vec<[f32; 2]> = (0..frames).map(|n| tones(n, RATE)).collect();
    write_float_wav(path, 2, RATE as u32, samples.as_flattened());
}

fn deck_service(segment: usize, latency: Duration) -> LiveStemService {
    let (inference, _) = ControlledInference::new(Latency::Delay(latency));
    let service = LiveStemService::start(
        move || Ok(inference),
        contract(segment),
        LiveStemConfig::default(),
    );
    assert!(wait_until(WAIT, DEFAULT_POLL, || service.state()
        == LiveServiceState::Ready));
    service
}

struct Player {
    deck: Deck,
    audio: DeckAudio,
}

impl Player {
    fn new(track: &Path) -> Self {
        let (deck, mut audio) = Deck::new(1 << 16);
        audio.prepare(RATE, BLOCK);
        deck.load(track).expect("track loads");
        Self { deck, audio }
    }

    fn live(track: &Path, service: &LiveStemService) -> (Self, LiveStemDeck) {
        let player = Self::new(track);
        let registered = match service.register(track) {
            Ok(deck) => deck,
            Err(e) => panic!("register: {e}"),
        };
        player
            .deck
            .load_live_stems(track, Arc::clone(&registered.window))
            .expect("live stems attach");
        (player, registered)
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

    /// One block of both channels, once the decoder has a few blocks ready.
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

/// Plays, seeks, loops, jumps to a hotcue and bends the rate; each block is rendered in real
/// time, so the worker separates while the deck moves.
fn transport_script(p: &mut Player) -> Vec<f32> {
    let pace = Duration::from_secs_f64(BLOCK as f64 / RATE);
    let paced = |_: &Deck, _: usize| std::thread::sleep(pace);
    let mut out = Vec::new();
    p.deck.play();
    out.extend(p.render(60, paced));
    p.seek(70_000);
    p.deck.play();
    out.extend(p.render(60, paced));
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
    out.extend(p.render(64, paced));
    p.deck.pause();
    p.deck.exit_loop();
    p.deck.trigger_hotcue(0);
    p.settle(100_000);
    p.deck.play();
    out.extend(p.render(60, |deck, b| {
        paced(deck, b);
        deck.set_rate(1.0 + 0.2 * (b as f64 * 0.37).sin());
    }));
    out
}

fn matches(live: &[f32], plain: &[f32], gain: f32, tolerance: f32) -> bool {
    live.len() == plain.len()
        && live
            .iter()
            .zip(plain)
            .all(|(x, y)| (x - y * gain).abs() <= tolerance)
}

/// Renders both players in real time until `blocks` consecutive live blocks are the plain ones
/// at `gain`, giving up after 2,000 blocks.
fn lockstep_until(plain: &mut Player, live: &mut Player, gain: f32, blocks: usize) -> bool {
    let pace = Duration::from_secs_f64(BLOCK as f64 / RATE);
    let mut run = 0;
    for _ in 0..2_000 {
        let (p, l) = (plain.block(), live.block());
        run = if matches(&l, &p, gain, 5e-4) {
            run + 1
        } else {
            0
        };
        if run == blocks {
            return true;
        }
        std::thread::sleep(pace);
    }
    false
}

#[test]
fn a_live_deck_on_the_service_sounds_like_the_plain_deck_at_unity() {
    let _turn = real_time();
    let dir = TempDir::new("om_stems_live_unity");
    let path = dir.file("track.wav");
    write_track(&path, DECK_FRAMES);
    let service = deck_service(DECK_SEG, Duration::from_millis(5));

    let mut plain = Player::new(&path);
    plain.settle(0);
    let expected = transport_script(&mut plain);
    let (mut live, registered) = Player::live(&path, &service);
    live.settle(0);
    let got = transport_script(&mut live);
    assert_eq!(got.len(), expected.len());
    for (i, (x, y)) in got.iter().zip(&expected).enumerate() {
        assert!((x - y).abs() <= 1e-4, "sample {i}: {x} vs {y}");
    }

    let status = live.deck.live_stems();
    assert!(status.separated_frames > 0, "{status:?}");
    assert_eq!(status.hard_switches, 0, "{status:?}");
    assert_eq!(live.deck.underrun_count(), 0);
    assert!(service.stats().separated > 0);

    // Another track: the deck closes the window and the worker lets the registration go.
    live.deck.load(&path).expect("reload");
    assert!(registered.window.is_closed());
    assert!(
        wait_until(WAIT, DEFAULT_POLL, || service.stats().decks == 0),
        "{:?}",
        service.stats()
    );
}

#[test]
fn separated_stems_reach_the_ear() {
    let _turn = real_time();
    let dir = TempDir::new("om_stems_live_ear");
    let path = dir.file("track.wav");
    write_track(&path, DECK_FRAMES);
    let service = deck_service(DECK_SEG, Duration::from_millis(5));
    let mut plain = Player::new(&path);
    let (mut live, _registered) = Player::live(&path, &service);
    live.deck.stem_control().set_muted(3, true);
    for p in [&mut plain, &mut live] {
        p.settle(0);
        p.deck.play();
    }
    assert!(
        lockstep_until(&mut plain, &mut live, SEPARATED_LEVEL, 64),
        "separated stems never reached the output: {:?}",
        live.deck.live_stems()
    );
    let status = live.deck.live_stems();
    assert_eq!(status.state, LiveStemState::Ready);
    assert_eq!(status.hard_switches, 0, "{status:?}");
    assert_eq!(live.deck.underrun_count(), 0);
}

#[test]
fn a_long_loop_set_before_stems_were_ready_plays_them_from_its_slot() {
    let _turn = real_time();
    let dir = TempDir::new("om_stems_live_loop");
    let path = dir.file("track.wav");
    write_track(&path, DECK_FRAMES);
    // Nothing is separated until the gate opens.
    let rig = Rig::with_segment(DECK_SEG, Latency::Gate, true, 2);
    let mut plain = Player::new(&path);
    let (mut live, registered) = Player::live(&path, &rig.service);
    live.deck.stem_control().set_muted(3, true);
    // A loop of 60,000 frames inside the default 64 Ki prefetch: after the first pass the deck
    // plays it from the slot while its ring, and so its want, waits at the loop's end in segment
    // 3 or 4. Only the hold makes the worker separate segments 1 and 2 for the slot.
    let window = &registered.window;
    let g = *window.grid();
    let (start, end) = (g.end(0) + 100, g.end(0) + 60_100);
    for p in [&mut plain, &mut live] {
        p.settle(0);
        assert!(p.deck.set_loop(Loop { start, end }));
        p.seek(start + 1_000);
        assert!(wait_until(WAIT, DEFAULT_POLL, || p
            .deck
            .is_loop_prefetched()));
        p.deck.play();
    }
    assert!(
        wait_until(WAIT, DEFAULT_POLL, || window.hold() == Some((1, 3))),
        "{:?}",
        window.hold()
    );
    // The first pass, from the ring, and the wrap into the slot.
    let (p, l) = (plain.render(256, |_, _| {}), live.render(256, |_, _| {}));
    assert!(
        matches(&l, &p, FALLBACK_LEVEL, 1e-4),
        "fallback in the loop"
    );
    assert!(window.want().frame >= g.end(2), "{:?}", window.want());

    rig.control.open();
    assert!(
        lockstep_until(&mut plain, &mut live, SEPARATED_LEVEL, 300),
        "the loop never played separated stems: {:?}, window holds {:?}",
        live.deck.live_stems(),
        (0..6).filter(|&c| window.contains(c)).collect::<Vec<_>>()
    );
    assert!(live.deck.is_looping());
    assert!((start..end).contains(&live.deck.position_frames()));
    let status = live.deck.live_stems();
    assert_eq!(status.hard_switches, 0, "{status:?}");
    assert_eq!(live.deck.underrun_count(), 0);
}

/// A device: renders one block every `BLOCK / RATE` seconds of wall time.
struct Device {
    start: Instant,
    blocks: u64,
    left: Vec<f32>,
    right: Vec<f32>,
}

impl Device {
    fn new() -> Self {
        Self {
            start: Instant::now(),
            blocks: 0,
            left: vec![0.0; BLOCK],
            right: vec![0.0; BLOCK],
        }
    }

    fn tick(&mut self, audio: &mut DeckAudio) {
        let due = self.start + Duration::from_secs_f64(self.blocks as f64 * BLOCK as f64 / RATE);
        if let Some(wait) = due.checked_duration_since(Instant::now()) {
            std::thread::sleep(wait);
        }
        audio.render_stereo(&mut self.left, &mut self.right);
        self.blocks += 1;
    }
}

/// M1 on one playing deck: seeks into segment bodies the window does not hold and measures, in
/// device time, from the first block at the seek target to the first block at or after the
/// deck's `first_full_frame`. Returns the gaps in seconds, sorted.
fn seek_gaps(segment: usize, latency: Duration, rate: f64, seeks: usize) -> Vec<f64> {
    let model = om_stems::SegmentGrid::new(&contract(segment));
    // Seek targets four segments apart, cycling, so the target is not separated yet.
    let targets: Vec<u32> = (0..6).map(|k| 1 + 4 * k).collect();
    let frames = model.start(u64::from(targets[5]) + 2) as usize + segment;
    let dir = TempDir::new("om_stems_live_m1");
    let path = dir.file("track.wav");
    write_track(&path, frames);
    let service = deck_service(segment, latency);
    let (mut player, registered) = Player::live(&path, &service);
    let window = &registered.window;
    let g = *window.grid();
    player.deck.set_rate(rate);
    player.deck.play();
    let mut device = Device::new();
    let limit = ((latency.as_secs_f64() + 5.0) * RATE / BLOCK as f64) as u64;
    let mut gaps = Vec::new();
    let mut next = 0;
    while gaps.len() < seeks {
        let c = targets[next % targets.len()];
        next += 1;
        if window.contains(c) {
            continue;
        }
        let target = body(window, c);
        player.deck.seek(target);
        let mut took_effect = None;
        let mut gap = None;
        for _ in 0..limit {
            device.tick(&mut player.audio);
            let pos = player.deck.position_frames();
            let Some(from) = took_effect else {
                if (target..target + 8 * BLOCK as i64).contains(&pos) {
                    took_effect = Some(device.blocks);
                }
                continue;
            };
            let first = player.deck.live_stems().first_full_frame;
            if first.is_some_and(|f| f >= target && pos >= f) {
                gap = Some((device.blocks - from) as f64 * BLOCK as f64 / RATE);
                break;
            }
        }
        match gap {
            Some(gap) => gaps.push(gap),
            None => panic!(
                "no separated audio after the seek to {target} (segment {c}): {:?}, {:?}",
                player.deck.live_stems(),
                service.stats()
            ),
        }
        // Play on a little in the separated audio before the next seek.
        for _ in 0..8 {
            device.tick(&mut player.audio);
        }
    }
    let status = player.deck.live_stems();
    assert_eq!(status.hard_switches, 0, "{status:?}");
    assert_eq!(g.segment_len(), segment);
    gaps.sort_by(f64::total_cmp);
    gaps
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    let rank = ((p * sorted.len() as f64).ceil() as usize).clamp(1, sorted.len());
    sorted[rank - 1]
}

#[test]
fn m1_stems_follow_a_seek_within_one_run_and_the_decoders_lead() {
    let _turn = real_time();
    let latency = Duration::from_millis(50);
    let budget = latency.as_secs_f64() + 0.3;
    for rate in [1.0, 1.08] {
        let gaps = seek_gaps(65_536, latency, rate, 6);
        let (p50, p95) = (percentile(&gaps, 0.5), percentile(&gaps, 0.95));
        println!(
            "M1: L = 50 ms, rate {rate}: gap P50 {:.0} ms, P95 {:.0} ms ({} seeks)",
            p50 * 1e3,
            p95 * 1e3,
            gaps.len()
        );
        assert!(p95 <= budget, "rate {rate}: gaps {gaps:?} over {budget} s");
    }
}

/// The M1 sweep of the design: 20 seeks per latency and rate on the model's real segment length.
/// About three minutes of real time.
#[test]
#[ignore = "M1 sweep: cargo test -p om-stems --test live -- --ignored --nocapture"]
fn m1_sweep_over_latencies_and_rates() {
    let _turn = real_time();
    for ms in [50, 500, 1_500] {
        for rate in [1.0, 1.08] {
            let latency = Duration::from_millis(ms);
            let gaps = seek_gaps(ModelContract::htdemucs().segment_samples, latency, rate, 20);
            let (p50, p95) = (percentile(&gaps, 0.5), percentile(&gaps, 0.95));
            println!(
                "M1: L = {ms} ms, rate {rate}: gap P50 {:.0} ms, P95 {:.0} ms",
                p50 * 1e3,
                p95 * 1e3
            );
            assert!(p95 <= latency.as_secs_f64() + 0.3, "{gaps:?}");
        }
    }
}
