//! Live stem mode on a deck: the decoder's lead cap, the status it reports, what it publishes to
//! the window, loading errors and switching between stem modes. A test worker thread stands in for
//! the separation service; the end-to-end transparency runs are in `tests/live_stems.rs`.

use super::stems::{stem_sample, write_stem_set};
use super::{pump_until_buffered, RATE};
use crate::deck::{Deck, DeckAudio, DeckError, SegmentGrid, StemWake, StemWindow, StemWindowError};
use crate::quantizer::Loop;
use om_core::LiveStemState;
use om_testing::fs::TempDir;
use om_testing::wait::{wait_until, DEFAULT_POLL};
use om_testing::wav::write_float_wav;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

const BLOCK: usize = 256;
pub(crate) const LIVE_FRAMES: usize = 120_000;
/// Segments of 32,768 frames every 24,576 (8,192 frames of overlap).
const SEG_LEN: usize = 32_768;
const HOP: usize = 24_576;
const WAIT: Duration = Duration::from_secs(10);

/// The mix `write_stem_set` writes to `main.wav`.
pub(crate) fn stem_set_mix(frames: usize) -> Vec<[f32; 2]> {
    (0..frames)
        .map(|n| [0, 1].map(|c| (0..4).fold(0.0, |acc, s| acc + stem_sample(s, c, n))))
        .collect()
}

pub(crate) fn live_grid() -> SegmentGrid {
    SegmentGrid::new(SEG_LEN, HOP, RATE as u32, RATE as u32).expect("grid")
}

pub(crate) fn live_window(slots: usize) -> Arc<StemWindow> {
    Arc::new(StemWindow::new(live_grid(), slots, Arc::new(StemWake::new())).expect("window"))
}

/// Stands in for the separation worker: on every wake-up it publishes the segments around the
/// decoder's want frame (one behind, two ahead) that the window lacks, as a fixed split of the mix
/// (drums 0.5, bass 0.3, vocals 0.1). Serves nothing until enabled.
pub(crate) struct TestWorker {
    window: Arc<StemWindow>,
    enabled: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl TestWorker {
    pub(crate) fn spawn(window: Arc<StemWindow>, mix: Vec<[f32; 2]>, enabled: bool) -> Self {
        let enabled = Arc::new(AtomicBool::new(enabled));
        let stop = Arc::new(AtomicBool::new(false));
        let handle = {
            let (window, enabled, stop) = (window.clone(), enabled.clone(), stop.clone());
            std::thread::spawn(move || {
                let mut seen = window.wake().count();
                while !stop.load(SeqCst) {
                    if enabled.load(SeqCst) {
                        serve(&window, &mix);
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

    pub(crate) fn enable(&self) {
        self.enabled.store(true, SeqCst);
        self.window.wake().notify();
    }
}

impl Drop for TestWorker {
    fn drop(&mut self) {
        self.stop.store(true, SeqCst);
        self.window.wake().notify();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn serve(window: &StemWindow, mix: &[[f32; 2]]) {
    let grid = *window.grid();
    let c = grid.segment_at(window.want().frame);
    for s in c.saturating_sub(1)..=c + 2 {
        if grid.start(s) < mix.len() as i64 && !window.contains(s) {
            publish_segment(window, mix, s);
        }
    }
}

/// Writes the fixed split of segment `s` into the window, if a slot is free.
pub(crate) fn publish_segment(window: &StemWindow, mix: &[[f32; 2]], s: u32) {
    let grid = *window.grid();
    let Some(mut writer) = window.begin_write(s) else {
        return;
    };
    let frames: Vec<[f32; 6]> = (grid.start(s)..grid.end(s))
        .map(|f| {
            let [l, r] = mix.get(f as usize).copied().unwrap_or([0.0; 2]);
            [0.5 * l, 0.5 * r, 0.3 * l, 0.3 * r, 0.1 * l, 0.1 * r]
        })
        .collect();
    writer.write_frames(0, &frames);
    writer.publish();
}

struct Rig {
    dir: TempDir,
    deck: Deck,
    audio: DeckAudio,
    window: Arc<StemWindow>,
    worker: TestWorker,
}

/// A paused deck in live stem mode at frame 0, with the worker disabled.
fn rig(slots: usize) -> Rig {
    rig_with_ring(slots, 1 << 16)
}

fn rig_with_ring(slots: usize, ring_frames: usize) -> Rig {
    let dir = TempDir::new("om_engine_live_stems");
    write_stem_set(dir.path(), LIVE_FRAMES);
    let (deck, mut audio) = Deck::new(ring_frames);
    audio.prepare(RATE, BLOCK);
    deck.load(&dir.file("main.wav")).expect("track loads");
    let window = live_window(slots);
    let worker = TestWorker::spawn(window.clone(), stem_set_mix(LIVE_FRAMES), false);
    deck.load_live_stems(&dir.file("main.wav"), window.clone())
        .expect("live stems load");
    assert!(pump_until_buffered(&deck, &mut audio, BLOCK * 4, 0));
    Rig {
        dir,
        deck,
        audio,
        window,
        worker,
    }
}

/// True when `cond` holds on every one of `polls` checks.
fn holds(polls: usize, cond: impl Fn() -> bool) -> bool {
    (0..polls).all(|_| {
        std::thread::sleep(DEFAULT_POLL);
        cond()
    })
}

#[test]
fn pending_stems_cap_the_ring_lead_and_ready_stems_lift_it() {
    let r = rig(4);
    assert!(r.deck.has_stems());
    let lead = 8192;
    assert!(wait_until(WAIT, DEFAULT_POLL, || r.deck.buffered_frames() == lead));
    // Stays capped while nothing is separated; a plain deck would fill 64 Ki frames.
    assert!(holds(25, || r.deck.buffered_frames() == lead));
    let status = r.deck.live_stems();
    assert_eq!(status.state, LiveStemState::Pending);
    assert_eq!(status.first_full_frame, None);
    assert_eq!(status.fallback_frames, lead as u64);
    // The worker is told where the ring reads, not where a prefetch reads.
    assert_eq!(r.window.want().frame, lead as i64);

    r.worker.enable();
    assert!(wait_until(WAIT, DEFAULT_POLL, || r.deck.buffered_frames() > lead * 2));
    let status = r.deck.live_stems();
    assert_eq!(status.state, LiveStemState::Ready);
    assert!(status.first_full_frame.is_some_and(|f| f >= lead as i64));
    assert!(status.separated_frames > 0);
    assert_eq!(status.hard_switches, 0);
}

#[test]
fn separated_audio_stops_one_crossfade_before_the_ready_horizon() {
    // A 128 Ki-frame ring, so its depth is not what stops the decoder.
    let r = rig_with_ring(4, 1 << 17);
    let mix = stem_set_mix(LIVE_FRAMES);
    for s in 0..=2 {
        publish_segment(&r.window, &mix, s);
    }
    // Separated audio lasts to the end of segment 2; the decoder stops a crossfade before it,
    // or less than a minimum chunk earlier.
    let stop = live_grid().end(2) - crate::deck::CROSSFADE_FRAMES as i64;
    let near = || {
        let at = r.window.want().frame;
        at <= stop && at > stop - 256
    };
    assert!(
        wait_until(WAIT, DEFAULT_POLL, near),
        "want {:?}",
        r.window.want()
    );
    let at = r.window.want().frame;
    assert!(holds(25, || r.window.want().frame == at));
    assert_eq!(r.deck.buffered_frames(), at as usize);
    assert_eq!(r.deck.live_stems().state, LiveStemState::Ready);
}

#[test]
fn seeks_publish_a_reposition_at_the_new_ring_position() {
    let mut r = rig(4);
    let before = r.window.want().seq;
    r.deck.seek(50_000);
    assert!(pump_until_buffered(
        &r.deck,
        &mut r.audio,
        BLOCK * 4,
        50_000
    ));
    let want = r.window.want();
    assert!(want.seq > before, "a reposition is counted");
    assert!(want.frame >= 50_000);
    r.deck.set_rate(1.25);
    assert!(wait_until(WAIT, DEFAULT_POLL, || r.window.want().rate == 1.25));
    // The decoder's lead cap follows the rate.
    assert!(wait_until(WAIT, DEFAULT_POLL, || r.deck.buffered_frames() == 10_240));
}

#[test]
fn failed_live_loads_leave_the_deck_untouched() {
    let r = rig(4);
    r.deck.clear_stems();
    let main = r.dir.file("main.wav");
    assert!(matches!(
        Deck::new(1 << 12).0.load_live_stems(&main, live_window(4)),
        Err(DeckError::NotLoaded)
    ));
    let wrong_rate = SegmentGrid::new(SEG_LEN, HOP, 44_100, 48_000).unwrap();
    let window = Arc::new(StemWindow::new(wrong_rate, 4, Arc::new(StemWake::new())).unwrap());
    assert!(matches!(
        r.deck.load_live_stems(&main, window),
        Err(DeckError::RateMismatch {
            name: "stem window",
            ..
        })
    ));
    assert!(matches!(
        r.deck
            .load_live_stems(&r.dir.file("missing.wav"), live_window(4)),
        Err(DeckError::Source { name: "track", .. })
    ));
    let other = r.dir.file("short.wav");
    write_float_wav(&other, 2, RATE as u32, &[0.0; 2 * 1000]);
    assert!(matches!(
        r.deck.load_live_stems(&other, live_window(4)),
        Err(DeckError::LengthMismatch { name: "track", .. })
    ));
    // An overlap shorter than the crossfade.
    let tight = SegmentGrid::new(4096, 3584, 44_100, 44_100).unwrap();
    let window = Arc::new(StemWindow::new(tight, 4, Arc::new(StemWake::new())).unwrap());
    assert!(matches!(
        r.deck.load_live_stems(&main, window),
        Err(DeckError::LiveStems(StemWindowError::Crossfade { .. }))
    ));
    assert!(!r.deck.has_stems());
    assert_eq!(r.deck.live_stems().state, LiveStemState::Off);
}

#[test]
fn stem_modes_switch_through_the_hand_over() {
    let mut r = rig(4);
    let main = r.dir.file("main.wav");
    assert_ne!(r.deck.live_stems().state, LiveStemState::Off);

    r.deck.load_stems(r.dir.path()).expect("file stems");
    assert!(r.deck.has_stems());
    assert_eq!(r.deck.live_stems().state, LiveStemState::Off);
    assert!(pump_until_buffered(&r.deck, &mut r.audio, BLOCK * 4, 0));
    // File stems fill the whole ring: no lead cap.
    assert!(wait_until(WAIT, DEFAULT_POLL, || r.deck.buffered_frames() > 16_384));

    r.deck.load_live_stems(&main, r.window.clone()).unwrap();
    assert_eq!(r.deck.live_stems().state, LiveStemState::Pending);
    assert!(pump_until_buffered(&r.deck, &mut r.audio, BLOCK * 4, 0));
    // Counts start again with the new source.
    assert!(wait_until(WAIT, DEFAULT_POLL, || r
        .deck
        .live_stems()
        .fallback_frames
        == 8192));

    r.deck.clear_stems();
    assert!(!r.deck.has_stems());
    assert_eq!(r.deck.live_stems().state, LiveStemState::Off);

    r.deck.load_live_stems(&main, r.window.clone()).unwrap();
    r.deck.load(&main).unwrap();
    assert!(!r.deck.has_stems());
    assert_eq!(r.deck.live_stems().state, LiveStemState::Off);
}

#[test]
fn the_deck_closes_a_live_window_it_stops_using_for_good() {
    let r = rig(4);
    let main = r.dir.file("main.wav");
    r.deck.clear_stems();
    assert!(
        !r.window.is_closed(),
        "leaving live mode keeps the set attachable"
    );
    r.deck.load_live_stems(&main, r.window.clone()).unwrap();
    let second = live_window(4);
    r.deck.load_live_stems(&main, second.clone()).unwrap();
    assert!(r.window.is_closed(), "replaced by another live window");
    assert!(matches!(
        r.deck.load_live_stems(&main, r.window.clone()),
        Err(DeckError::LiveStems(StemWindowError::Closed))
    ));
    r.deck.load_stems(r.dir.path()).expect("file stems");
    assert!(!second.is_closed(), "file stems on the same track");
    r.deck.load(&main).unwrap();
    assert!(second.is_closed(), "another track");
    let third = live_window(4);
    r.deck.load_live_stems(&main, third.clone()).unwrap();
    drop(r);
    assert!(third.is_closed(), "the deck dropped");
}

#[test]
fn an_active_loop_tells_the_worker_what_it_plays_from_its_slot() {
    let r = rig(4);
    assert_eq!(r.window.hold(), None);
    assert!(r.deck.set_loop(Loop {
        start: 30_000,
        end: 34_096,
    }));
    // Segments of 32,768 frames every 24,576: the loop touches segments 0 and 1.
    assert!(wait_until(WAIT, DEFAULT_POLL, || r.window.hold() == Some((0, 1))));
    r.deck.exit_loop();
    assert!(wait_until(WAIT, DEFAULT_POLL, || r.window.hold().is_none()));
    // A loop longer than the 64 Ki-frame prefetch slot holds the slot's part only.
    assert!(r.deck.set_loop(Loop {
        start: 1_000,
        end: 110_000,
    }));
    assert!(wait_until(WAIT, DEFAULT_POLL, || r.window.hold() == Some((0, 2))));
    r.deck.clear_stems();
    assert!(wait_until(WAIT, DEFAULT_POLL, || r.window.hold().is_none()));
}

#[test]
fn a_ring_frozen_in_fallback_inside_an_overlap_keeps_the_fallback_lead() {
    let mut r = rig(4);
    // Overlap 2 is [49152, 57344); the fallback lead from 45152 ends inside it.
    r.deck.seek(45_152);
    assert!(pump_until_buffered(
        &r.deck,
        &mut r.audio,
        BLOCK * 4,
        45_152
    ));
    assert!(wait_until(WAIT, DEFAULT_POLL, || r.deck.buffered_frames() == 8192));
    let mix = stem_set_mix(LIVE_FRAMES);
    publish_segment(&r.window, &mix, 1);
    publish_segment(&r.window, &mix, 2);
    // The reader entered the overlap without stems and stays in fallback to its end, so the
    // window's horizon does not lift the cap.
    assert!(holds(25, || r.deck.buffered_frames() == 8192));
}
