use super::*;
use om_engine::grid::FixedTempoGrid;
use om_engine::quantizer::Loop;
use om_engine::{AudioCallback, DjEngineAudio};
use om_testing::wait::{wait_until, DEFAULT_POLL};

const RATE: f64 = 48_000.0;
const WAIT: Duration = Duration::from_secs(10);

struct Rig {
    engine: Arc<DjEngine>,
    audio: DjEngineAudio,
    _dir: om_testing::fs::TempDir,
}

/// Ten silent seconds on deck A at 128 BPM.
fn rig() -> Rig {
    let (engine, mut audio) = DjEngine::new(2);
    audio.prepare(RATE, 256);
    let dir = om_testing::fs::TempDir::new("om_link_service");
    let wav = dir.file("track.wav");
    om_testing::wav::write_float_wav(&wav, 2, 48_000, &vec![0.0; 960_000]);
    engine.deck(0).load(&wav).unwrap();
    engine.set_grid(0, Some(Arc::new(FixedTempoGrid::new(128.0, RATE, 0))));
    Rig {
        engine: Arc::new(engine),
        audio,
        _dir: dir,
    }
}

impl Rig {
    fn block(&mut self) {
        let (mut left, mut right) = ([0.0_f32; 256], [0.0_f32; 256]);
        self.audio.process(&[], &mut [&mut left, &mut right]);
    }
}

fn on() -> LinkPrefs {
    LinkPrefs {
        enabled: true,
        ..LinkPrefs::default()
    }
}

#[test]
fn nothing_is_joined_while_off() {
    let rig = rig();
    let prefs = LinkPrefs::default();
    let service = LinkService::with_session(Arc::clone(&rig.engine), &prefs, || {
        panic!("joined while off")
    });
    service.start_if_enabled();
    assert!(!service.is_enabled());
    assert_eq!(service.status(), LinkStatus::default());
    service.shutdown();
}

#[test]
fn the_playing_decks_tempo_leads_and_outlives_a_pause() {
    let mut rig = rig();
    let engine = Arc::clone(&rig.engine);
    let service = LinkService::with_session(Arc::clone(&engine), &on(), LinkOutput::offline);
    service.start_if_enabled();
    engine.deck(0).play();
    let leading = wait_until(WAIT, DEFAULT_POLL, || {
        rig.block();
        let status = service.status();
        status.deck == Some(1) && (status.bpm - 128.0).abs() < 0.05
    });
    assert!(leading, "{:?}", service.status());

    engine.deck(0).set_playing(false);
    let paused = wait_until(WAIT, DEFAULT_POLL, || {
        rig.block();
        service.status().deck.is_none()
    });
    assert!(paused, "{:?}", service.status());
    assert!((service.status().bpm - 128.0).abs() < 0.05);
    service.shutdown();
    assert_eq!(service.status(), LinkStatus::default());
}

#[test]
fn the_beat_follows_the_grid_and_the_tempo_fader() {
    let rig = rig();
    let beat = deck_beat(&rig.engine, 0, 3.0, 1.05).unwrap();
    assert!((beat.bpm - 134.4).abs() < 1e-6, "{}", beat.bpm);
    assert!((beat.beat - 6.4).abs() < 1e-6, "{}", beat.beat);
    assert_eq!((beat.beats_per_bar, beat.hold_phase), (4.0, false));
    // Playing backwards is nothing Link can carry.
    assert!(!deck_beat(&rig.engine, 0, 3.0, -1.0).unwrap().usable());
    assert!(deck_beat(&rig.engine, 1, 0.0, 1.0).is_none(), "no grid");
}

#[test]
fn only_loops_of_whole_bars_move_the_bar() {
    let rig = rig();
    let deck = rig.engine.deck(0);
    // 22 500 frames a beat.
    for (beats, held) in [(1, true), (2, true), (4, false), (6, true), (8, false)] {
        let end = beats * 22_500;
        assert!(deck.set_loop(Loop { start: 0, end }), "{beats}");
        let inside = deck_beat(&rig.engine, 0, 0.1, 1.0).unwrap();
        assert_eq!(inside.hold_phase, held, "{beats}");
        let after = deck_beat(&rig.engine, 0, 9.0, 1.0).unwrap();
        assert!(!after.hold_phase, "{beats}");
    }
}

#[test]
fn a_blocks_last_frame_is_heard_two_blocks_and_the_device_later() {
    let stats = AudioStats {
        sample_rate: RATE,
        buffer_size: 480,
        output_latency_ms: 5.0,
        ..AudioStats::default()
    };
    assert!((heard_after_ms(&stats) - 25.0).abs() < 1e-9);
    assert_eq!(heard_after_ms(&AudioStats::default()), 0.0);
}
