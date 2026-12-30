use super::*;
use om_core::{Namespace, ParameterTarget};
use om_dvs::TimecodeGenerator;
use om_engine::{AudioCallback, DjEngineAudio};
use om_testing::wav::write_float_wav;
use std::sync::atomic::AtomicUsize;

const RATE: u32 = 48_000;
/// Frames per simulated 10 ms.
const BLOCK: usize = 480;
const TRACK_SECONDS: usize = 30;

/// Engine, router, service and a fake input that hands the test the capture handler.
struct Rig {
    engine: Arc<DjEngine>,
    audio: DjEngineAudio,
    router: Arc<ParameterRouter>,
    service: Arc<DvsService>,
    handler: Arc<Mutex<Option<InputHandler>>>,
    opens: Arc<AtomicUsize>,
    lost: Arc<AtomicBool>,
    vinyl: TimecodeGenerator,
    master_peak: f32,
    _dir: tempfile::TempDir,
}

fn prefs(mode: &str) -> DvsPrefs {
    DvsPrefs {
        enabled: true,
        mode: mode.to_owned(),
        ..DvsPrefs::default()
    }
}

impl Rig {
    fn new(prefs: &DvsPrefs) -> Self {
        let (engine, mut audio) = DjEngine::new(2);
        audio.prepare(f64::from(RATE), 256);
        let engine = Arc::new(engine);
        let router = Arc::new(ParameterRouter::new());
        engine.register(&router);
        let service = DvsService::new(Arc::clone(&engine), &router, prefs);
        router.register_typed(Namespace::Dvs, service.clone());
        let handler: Arc<Mutex<Option<InputHandler>>> = Arc::default();
        let opens = Arc::new(AtomicUsize::new(0));
        let lost = Arc::new(AtomicBool::new(false));
        let (slot, count, gone) = (handler.clone(), opens.clone(), lost.clone());
        service.attach_input(Box::new(move |_, _, rate, h| {
            assert_eq!(rate, Some(RATE), "asked for the output rate");
            count.fetch_add(1, Ordering::Relaxed);
            gone.store(false, Ordering::Relaxed);
            *slot.lock_unpoisoned() = Some(h);
            let (slot, gone) = (slot.clone(), gone.clone());
            let stream = DropHandler(slot);
            Ok(OpenedInput {
                name: "fake".into(),
                sample_rate: RATE,
                lost: Box::new(move || {
                    let _keep = &stream;
                    gone.load(Ordering::Relaxed)
                }),
            })
        }));
        let dir = tempfile::tempdir().unwrap();
        let track = dir.path().join("track.wav");
        write_float_wav(
            &track,
            2,
            RATE,
            &vec![0.0; TRACK_SECONDS * RATE as usize * 2],
        );
        engine.deck(0).load(&track).unwrap();
        Self {
            engine,
            audio,
            router,
            service,
            handler,
            opens,
            lost,
            vinyl: TimecodeGenerator::new(f64::from(RATE), 900.0).unwrap(),
            master_peak: 0.0,
            _dir: dir,
        }
    }

    /// One simulated 10 ms: the input delivers `frames`, the worker runs, the output renders.
    fn tick(&mut self, frames: Option<&[f32]>) {
        if let (Some(frames), Some(h)) = (frames, self.handler.lock_unpoisoned().as_mut()) {
            h(frames);
        }
        self.service.step(0.01);
        let mut pump = [[0.0_f32; BLOCK]; 2];
        let [l, r] = &mut pump;
        let mut outs: [&mut [f32]; 2] = [l, r];
        self.audio.process(&[], &mut outs);
        self.master_peak = outs[0].iter().fold(0.0, |m, v| m.max(v.abs()));
        // Lets the deck's decoder thread answer seeks.
        std::thread::sleep(Duration::from_micros(500));
    }

    fn play_vinyl(&mut self, speed: f64, seconds: f64) {
        for _ in 0..(seconds * 100.0).round() as usize {
            let frames = self.vinyl.render_vec(speed, BLOCK);
            self.tick(Some(&frames));
        }
    }

    fn deck_seconds(&self) -> f64 {
        self.engine.deck(0).position_frames() as f64 / f64::from(RATE)
    }

    fn playing(&self) -> bool {
        self.engine.deck(0).is_playing()
    }
}

/// Stands in for the stream: dropping it drops the capture handler, as cpal does.
struct DropHandler(Arc<Mutex<Option<InputHandler>>>);

impl Drop for DropHandler {
    fn drop(&mut self) {
        self.0.lock_unpoisoned().take();
    }
}

fn near(actual: f64, expected: f64, tolerance: f64) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "{actual} is not {expected} ± {tolerance}"
    );
}

#[test]
fn absolute_mode_follows_position_speed_needle_drops_and_reverse() {
    let mut rig = Rig::new(&prefs("absolute"));
    rig.tick(None);
    rig.vinyl.set_position(5.0);
    rig.play_vinyl(1.0, 1.5);

    let status = rig.service.status();
    assert!(status.locked, "{status:?}");
    assert_eq!(status.input, "fake");
    near(status.speed, 1.0, 0.02);
    near(status.position_s, 6.5, 0.1);
    near(status.remaining_s, 893.5, 0.1);
    assert!(rig.playing());
    near(rig.deck_seconds(), 6.5, 0.2);
    near(rig.engine.deck(0).rate(), 1.0, 0.02);

    rig.vinyl.set_position(15.0);
    rig.play_vinyl(1.0, 1.0);
    near(rig.deck_seconds(), 16.0, 0.25);

    rig.play_vinyl(1.5, 1.0);
    near(rig.engine.deck(0).rate(), 1.5, 0.03);

    let before = rig.deck_seconds();
    rig.play_vinyl(-1.0, 1.0);
    assert!(
        rig.playing() && rig.engine.deck(0).is_reverse(),
        "plays backwards"
    );
    near(rig.deck_seconds(), before - 1.0, 0.3);

    rig.play_vinyl(1.0, 0.5);
    assert!(rig.playing(), "forward again resumes");
    assert!(!rig.engine.deck(0).is_reverse());
    rig.play_vinyl(0.0, 0.5);
    assert!(!rig.playing(), "a stopped record pauses the deck");
}

#[test]
fn a_backspin_is_heard_and_dvs_off_sets_the_deck_forwards_again() {
    let mut rig = Rig::new(&prefs("absolute"));
    let track = rig._dir.path().join("tone.wav");
    write_float_wav(
        &track,
        2,
        RATE,
        &vec![0.25; TRACK_SECONDS * RATE as usize * 2],
    );
    rig.engine.deck(0).load(&track).unwrap();
    rig.tick(None);
    rig.vinyl.set_position(5.0);
    rig.play_vinyl(1.0, 1.5);
    rig.play_vinyl(-2.0, 0.5);
    assert!(rig.engine.deck(0).is_reverse());
    assert!(rig.master_peak > 0.1, "{}", rig.master_peak);

    rig.router.set_parameter("dvs.enable", 0.0);
    rig.tick(None);
    assert!(!rig.engine.deck(0).is_reverse());
}

#[test]
fn the_deck_leads_the_needle_by_the_latency() {
    for (offset_ms, lead) in [(0, 0.02), (150, 0.17)] {
        let mut rig = Rig::new(&DvsPrefs {
            latency_offset_ms: offset_ms,
            ..prefs("absolute")
        });
        rig.tick(None);
        rig.vinyl.set_position(5.0);
        // Long enough for drift corrections to close what the first seek left.
        rig.play_vinyl(1.0, 4.0);
        near(rig.deck_seconds() - rig.vinyl.position(), lead, 0.03);
    }
}

#[test]
fn a_stalled_input_pauses_the_deck_and_reports_no_signal() {
    let mut rig = Rig::new(&prefs("absolute"));
    rig.tick(None);
    rig.play_vinyl(1.0, 1.0);
    assert!(rig.playing());
    for _ in 0..50 {
        rig.tick(None);
    }
    assert!(!rig.playing());
    let status = rig.service.status();
    assert_eq!(status.state, SignalState::NoSignal);
    assert!(!status.locked);
    assert!(status
        .issues
        .contains(&CalibrationIssue::NoSignal(Channel::Left)));
}

#[test]
fn a_deck_stopped_behind_the_record_is_started_again() {
    let mut rig = Rig::new(&prefs("absolute"));
    rig.tick(None);
    rig.play_vinyl(1.0, 1.0);
    rig.engine.deck(0).pause();
    rig.play_vinyl(1.0, 0.1);
    assert!(rig.playing());
}

#[test]
fn relative_mode_follows_speed_without_jumping_to_the_needle() {
    let mut rig = Rig::new(&prefs("relative"));
    rig.tick(None);
    rig.vinyl.set_position(100.0);
    rig.play_vinyl(1.0, 1.5);
    assert!(rig.playing());
    assert!(rig.deck_seconds() < 2.0, "{}", rig.deck_seconds());
    rig.vinyl.set_position(300.0);
    rig.play_vinyl(1.25, 1.0);
    assert!(rig.deck_seconds() < 4.0, "{}", rig.deck_seconds());
    near(rig.engine.deck(0).rate(), 1.25, 0.03);
}

#[test]
fn internal_mode_reads_the_record_but_leaves_the_deck_alone() {
    let mut rig = Rig::new(&prefs("internal"));
    rig.tick(None);
    rig.vinyl.set_position(10.0);
    rig.play_vinyl(1.0, 1.0);
    assert!(rig.service.status().locked);
    assert!(!rig.playing());
    assert_eq!(rig.deck_seconds(), 0.0);
    near(rig.engine.deck(0).rate(), 1.0, 1e-9);
}

#[test]
fn leaving_absolute_mode_stops_holding_the_deck() {
    let mut rig = Rig::new(&prefs("absolute"));
    rig.tick(None);
    rig.play_vinyl(1.0, 1.0);
    assert!(rig.router.set_parameter("dvs.mode", 2.0));
    rig.play_vinyl(1.0, 0.1);
    rig.engine.deck(0).pause();
    rig.play_vinyl(1.0, 0.5);
    assert!(!rig.playing());
}

#[test]
fn thru_puts_the_input_on_master_only_while_selected() {
    let mut rig = Rig::new(&DvsPrefs {
        input_device: "Phono".into(),
        ..prefs("thru")
    });
    let tone = [0.25_f32; BLOCK * 2];
    rig.tick(None);
    for _ in 0..10 {
        rig.tick(Some(&tone));
    }
    near(f64::from(rig.master_peak), 0.25, 1e-6);
    assert!(!rig.playing());
    assert!(rig.service.status().issues.is_empty());

    assert!(rig.router.set_parameter("dvs.mode", 2.0));
    rig.tick(Some(&tone));
    assert_eq!(rig.master_peak, 0.0);

    // A new stream gets the same thru producer back.
    assert!(rig.router.set_parameter("dvs.mode", 3.0));
    assert!(rig.router.set_parameter("dvs.enable", 0.0));
    rig.tick(None);
    assert!(rig.handler.lock_unpoisoned().is_none(), "stream closed");
    assert!(rig.router.set_parameter("dvs.enable", 1.0));
    rig.tick(None);
    for _ in 0..10 {
        rig.tick(Some(&tone));
    }
    near(f64::from(rig.master_peak), 0.25, 1e-6);
    assert_eq!(rig.opens.load(Ordering::Relaxed), 2);
}

#[test]
fn disabled_opens_nothing_and_ids_switch_it_on_and_off() {
    let mut rig = Rig::new(&DvsPrefs::default());
    rig.play_vinyl(1.0, 0.2);
    assert_eq!(rig.opens.load(Ordering::Relaxed), 0);
    assert!(!rig.playing());
    assert!(!rig.engine.snapshot().dvs.enabled);

    for ignored in [0.49, f64::NAN, -3.0] {
        assert!(rig.router.set_parameter("dvs.enable", ignored));
        rig.tick(None);
    }
    assert_eq!(rig.opens.load(Ordering::Relaxed), 0);
    assert!(!rig.service.set_param(&"record.start".parse().unwrap(), 1.0));

    assert!(rig.router.set_parameter("dvs.enable", 1.0));
    rig.play_vinyl(1.0, 0.5);
    let snap = rig.engine.snapshot();
    assert!(snap.dvs.enabled && snap.dvs.locked, "{:?}", snap.dvs);
    near(snap.read(&"dvs.speed".parse().unwrap()).unwrap(), 1.0, 0.02);

    assert!(rig.router.set_parameter("dvs.enable", 0.0));
    rig.tick(None);
    assert_eq!(rig.engine.snapshot().dvs, DvsSnapshot::default());
    assert!(!rig.service.status().enabled);
}

#[test]
fn mode_values_are_rounded_and_clamped() {
    let rig = Rig::new(&DvsPrefs::default());
    for (value, mode) in [
        (1.4, DvsMode::Relative),
        (99.0, DvsMode::Thru),
        (-5.0, DvsMode::Absolute),
        (1.6, DvsMode::Internal),
        (f64::NAN, DvsMode::Internal),
    ] {
        assert!(rig.router.set_parameter("dvs.mode", value));
        assert_eq!(rig.service.live_prefs().mode(), mode, "{value}");
    }
}

#[test]
fn saving_one_setting_keeps_what_a_controller_switched() {
    let rig = Rig::new(&DvsPrefs::default());
    rig.router.set_parameter("dvs.enable", 1.0);
    rig.service.set_prefs(&DvsPrefs {
        deck: 1,
        ..DvsPrefs::default()
    });
    let live = rig.service.live_prefs();
    assert!(live.enabled);
    assert_eq!(live.deck, 1);
}

#[test]
fn the_other_deck_can_be_chosen_live() {
    let mut rig = Rig::new(&prefs("absolute"));
    rig.tick(None);
    rig.service.set_prefs(&DvsPrefs {
        deck: 1,
        ..prefs("absolute")
    });
    rig.play_vinyl(1.0, 0.5);
    assert_eq!(rig.service.status().deck, 1);
    assert!(!rig.playing(), "deck A is not driven");
}

#[test]
fn calibration_names_swapped_channels_and_clears_with_a_good_signal() {
    let mut rig = Rig::new(&prefs("internal"));
    rig.tick(None);
    for _ in 0..120 {
        let mut frames = rig.vinyl.render_vec(1.0, BLOCK);
        for frame in frames.chunks_exact_mut(2) {
            frame.swap(0, 1);
        }
        rig.tick(Some(&frames));
    }
    let issues = rig.service.status().issues;
    assert!(
        issues.contains(&CalibrationIssue::LeftRightSwapped),
        "{issues:?}"
    );
    rig.play_vinyl(1.0, 1.2);
    assert_eq!(rig.service.status().issues, []);
}

#[test]
fn a_missing_device_stays_enabled_with_the_reason_and_retries() {
    let rig = Rig::new(&prefs("absolute"));
    let attempts = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&attempts);
    rig.service.attach_input(Box::new(move |_, _, _, _| {
        count.fetch_add(1, Ordering::Relaxed);
        Err("no audio input device is available".into())
    }));
    for _ in 0..100 {
        rig.service.step(0.01);
    }
    let status = rig.service.status();
    assert!(status.enabled);
    assert_eq!(status.error, "no audio input device is available");
    assert!(status.input.is_empty());
    assert_eq!(attempts.load(Ordering::Relaxed), 1, "no retry storm");
    for _ in 0..150 {
        rig.service.step(0.01);
    }
    assert_eq!(attempts.load(Ordering::Relaxed), 2);
    rig.service.set_prefs(&DvsPrefs {
        input_device: "Other".into(),
        ..prefs("absolute")
    });
    rig.service.step(0.01);
    assert_eq!(
        attempts.load(Ordering::Relaxed),
        3,
        "another device at once"
    );
    rig.router.set_parameter("dvs.enable", 0.0);
    rig.service.step(0.01);
    assert_eq!(rig.service.status().error, "");
}

#[test]
fn a_lost_device_is_reported_and_reopened() {
    let mut rig = Rig::new(&prefs("absolute"));
    rig.tick(None);
    rig.lost.store(true, Ordering::Relaxed);
    rig.tick(None);
    assert_eq!(rig.service.status().error, "the input device was lost");
    for _ in 0..250 {
        rig.tick(None);
    }
    assert_eq!(rig.opens.load(Ordering::Relaxed), 2);
    assert_eq!(rig.service.status().error, "");
}

#[test]
fn without_an_attached_input_it_says_so() {
    let (engine, _audio) = DjEngine::new(2);
    let router = Arc::new(ParameterRouter::new());
    let service = DvsService::new(Arc::new(engine), &router, &prefs("absolute"));
    service.step(0.01);
    assert_eq!(service.status().error, "audio input is not started yet");
    service.attach_input(no_input("off on the mock device"));
    service.step(0.01);
    assert_eq!(service.status().error, "off on the mock device");
}

#[test]
fn the_worker_thread_runs_and_ends_with_the_service() {
    let rig = Rig::new(&prefs("internal"));
    rig.service.start();
    rig.service.start();
    let opened = om_testing::wait::wait_until(
        Duration::from_secs(20),
        om_testing::wait::DEFAULT_POLL,
        || rig.opens.load(Ordering::Relaxed) == 1,
    );
    assert!(opened);
    let weak = Arc::downgrade(&rig.service);
    drop(rig);
    let gone = om_testing::wait::wait_until(
        Duration::from_secs(20),
        om_testing::wait::DEFAULT_POLL,
        || weak.upgrade().is_none(),
    );
    assert!(gone);
}

#[test]
fn thru_stays_silent_until_an_input_device_is_chosen() {
    let mut rig = Rig::new(&prefs("thru"));
    let tone = [0.25_f32; BLOCK * 2];
    rig.tick(None);
    for _ in 0..10 {
        rig.tick(Some(&tone));
    }
    assert_eq!(rig.master_peak, 0.0, "the default may be a microphone");
    assert_eq!(rig.service.status().error, THRU_NEEDS_DEVICE);

    rig.service.set_prefs(&DvsPrefs {
        input_device: "Phono".into(),
        ..prefs("thru")
    });
    rig.tick(None);
    for _ in 0..10 {
        rig.tick(Some(&tone));
    }
    near(f64::from(rig.master_peak), 0.25, 1e-6);
    assert_eq!(rig.service.status().error, "");
}

#[test]
fn another_input_pair_reopens_the_stream() {
    let mut rig = Rig::new(&prefs("internal"));
    rig.tick(None);
    rig.service.set_prefs(&DvsPrefs {
        input_pair: 1,
        ..prefs("internal")
    });
    rig.tick(None);
    assert_eq!(rig.opens.load(Ordering::Relaxed), 2);
}

#[test]
fn the_driven_deck_is_claimed_and_gets_its_steady_tempo_back() {
    let mut rig = Rig::new(&prefs("absolute"));
    rig.tick(None);
    let deck = |rig: &Rig| rig.engine.deck(0).is_externally_clocked();
    assert!(!deck(&rig), "nothing read yet");
    rig.play_vinyl(1.04, 1.5);
    assert!(deck(&rig));
    // The platter is stopped by hand, then DVS is switched off.
    for step in 0..20 {
        rig.play_vinyl(1.04 - f64::from(step) * 0.05, 0.02);
    }
    rig.play_vinyl(0.0, 0.3);
    assert!(rig.engine.deck(0).rate() < 0.9);
    rig.router.set_parameter("dvs.enable", 0.0);
    rig.tick(None);
    near(rig.engine.deck(0).rate(), 1.04, 0.01);
    assert!(!deck(&rig));
}

#[test]
fn a_tempo_that_never_settled_gives_back_the_rate_from_before() {
    let mut rig = Rig::new(&prefs("relative"));
    rig.router.set_parameter("deck.0.rate", 0.97);
    rig.tick(None);
    rig.play_vinyl(1.3, 0.2);
    assert!(rig.engine.deck(0).rate() > 1.2);
    assert!(rig.router.set_parameter("dvs.mode", 2.0));
    rig.tick(None);
    near(rig.engine.deck(0).rate(), 0.97, 1e-9);
    assert!(!rig.engine.deck(0).is_externally_clocked());
}

#[test]
fn choosing_another_deck_releases_the_first() {
    let mut rig = Rig::new(&prefs("absolute"));
    rig.tick(None);
    rig.play_vinyl(1.0, 1.0);
    rig.service.set_prefs(&DvsPrefs {
        deck: 1,
        ..prefs("absolute")
    });
    rig.play_vinyl(1.0, 0.2);
    assert!(!rig.engine.deck(0).is_externally_clocked());
}
