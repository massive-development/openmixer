#![forbid(unsafe_code)]

//! Headless engine soak: two or four decks through the mixer on a paced mock device while a
//! scripted DJ moves controls, loops, hotcues, key-lock, FX and seeks. Checks these invariants:
//!
//! - no NaN or Inf and no overflow (|sample| > 4) on the outputs;
//! - at most 5 xruns (callbacks over the buffer's time budget);
//! - no steady-state deck underruns (settle windows after seeks, loops, hotcues and key-lock);
//! - a sane latency monitor (callbacks ran at the configured rate, stats are finite);
//! - with live stems, every live deck played separated audio from the separation worker.
//!
//! The device is `MockAudioDevice`: nothing is rendered to a sound card, and the tracks are only
//! ever read by the engine. Run the short soaks with `cargo test -p om-audio --test soak`, the
//! weekly four-deck live-stem soaks (30 s and 10 minutes) with
//! `cargo test -p om-audio --test soak -- --ignored --nocapture`.

#[path = "soak/checker.rs"]
mod checker;
#[path = "soak/scenario.rs"]
mod scenario;
#[path = "soak/tone.rs"]
mod tone;

use checker::{OutputChecker, OutputReport};
use om_audio::{AudioDevice, DjEngine, LatencyStats, MockAudioDevice};
use om_core::{ParameterRouter, ParameterTarget};
use om_engine::deck::LiveStemReport;
use om_stems::{
    ControlledInference, Latency, LiveServiceState, LiveServiceStats, LiveStemConfig, LiveStemDeck,
    LiveStemService, ModelContract,
};
use om_testing::fs::TempDir;
use om_testing::wait::{wait_until, DEFAULT_POLL};
use scenario::{ActionCounts, Scenario, CONTROL_PERIOD};
use std::time::{Duration, Instant};

const RATE: u32 = 48_000;
const BLOCK: usize = 256;
const TONE_SECONDS: u32 = 6;
/// Xrun budget: shared runners hiccup, systemic xruns still fail.
const MAX_XRUNS: u64 = 5;
/// Underrun budget.
const MAX_STEADY_UNDERRUNS: u32 = 0;
/// Timeout for the fast deterministic live-stem test's condition waits.
const DETERMINISTIC_WAIT: Duration = Duration::from_secs(10);

/// What the stem decks play from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stems {
    Off,
    /// A generated four-stem set on disk.
    Files,
    /// Stems separated while they play, by one live worker on a stand-in network.
    Live,
}

/// One soak run's shape. `stem_decks` leading decks play from `stems`; the rest plain tones.
#[derive(Debug, Clone, Copy)]
struct SoakSpec {
    seconds: u32,
    decks: usize,
    stems: Stems,
    stem_decks: usize,
    record: bool,
    /// Short soaks retry once over the xrun budget; the 10-minute gate does not, to stay inside
    /// the weekly job timeout.
    xrun_retry: bool,
}

impl SoakSpec {
    fn two_decks(seconds: u32, stems: Stems, record: bool) -> Self {
        Self {
            seconds,
            decks: 2,
            stems,
            stem_decks: usize::from(stems != Stems::Off),
            record,
            xrun_retry: true,
        }
    }

    fn four_decks(seconds: u32, stems: Stems, record: bool) -> Self {
        Self {
            seconds,
            decks: 4,
            stems,
            stem_decks: usize::from(stems != Stems::Off) * 4,
            record,
            xrun_retry: true,
        }
    }

    fn without_xrun_retry(mut self) -> Self {
        self.xrun_retry = false;
        self
    }
}

struct LiveOutcome {
    reports: Vec<LiveStemReport>,
    stats: LiveServiceStats,
    state: LiveServiceState,
}

struct Outcome {
    seconds: u32,
    latency: LatencyStats,
    output: OutputReport,
    steady_underruns: u32,
    counts: ActionCounts,
    /// Sampler commands dropped because the ring was full (reported, not budgeted).
    sampler_dropped: u64,
    /// Frames written by the mid-run recordings, and frames the recorder dropped.
    recorded: Option<(u64, u64)>,
    /// Each live stem deck's report and the worker's counters, with live stems.
    live: Option<LiveOutcome>,
}

impl Outcome {
    /// Everything the soak asserts, as human-readable failures. Empty means pass.
    fn failures(&self) -> Vec<String> {
        let mut failed = Vec::new();
        let stats = &self.latency;
        let expected_callbacks = f64::from(self.seconds) * f64::from(RATE) / BLOCK as f64;
        if stats.callback_count == 0 {
            failed.push("no audio callbacks ran".to_owned());
        } else if (stats.callback_count as f64) < 0.9 * expected_callbacks {
            failed.push(format!(
                "device ran {} callbacks, expected about {expected_callbacks:.0}",
                stats.callback_count
            ));
        }
        if stats.sample_rate != f64::from(RATE) || stats.buffer_size != BLOCK {
            failed.push(format!(
                "latency monitor configured as {} Hz / {} frames",
                stats.sample_rate, stats.buffer_size
            ));
        }
        let finite = [
            stats.max_callback_us,
            stats.avg_callback_us,
            stats.cpu_load,
            stats.budget_us,
        ]
        .iter()
        .all(|v| v.is_finite() && *v >= 0.0);
        if !finite {
            failed.push(format!("latency stats not finite: {stats:?}"));
        }
        if self.steady_underruns > MAX_STEADY_UNDERRUNS {
            failed.push(format!(
                "{} steady-state underruns, budget {MAX_STEADY_UNDERRUNS}",
                self.steady_underruns
            ));
        }
        if self.output.non_finite > 0 {
            failed.push(format!(
                "{} non-finite output samples",
                self.output.non_finite
            ));
        }
        if self.output.overflow > 0 {
            failed.push(format!(
                "{} output samples over {}",
                self.output.overflow,
                checker::OVERFLOW_LIMIT
            ));
        }
        if let Some((frames, dropped)) = self.recorded {
            // Two windows of a quarter of the run each, at least; paced time varies a little.
            let expected = u64::from(self.seconds) * u64::from(RATE) / 2;
            if frames < expected * 8 / 10 {
                failed.push(format!(
                    "recorded {frames} frames, expected about {expected}"
                ));
            }
            if dropped > 0 {
                failed.push(format!("the recorder dropped {dropped} frames"));
            }
        }
        if let Some(live) = &self.live {
            for (deck, report) in live.reports.iter().enumerate() {
                if report.separated_frames == 0 {
                    failed.push(format!(
                        "live deck {deck} never played separated stems: {report:?}, {:?}",
                        live.stats
                    ));
                }
                if report.hard_switches > 0 {
                    failed.push(format!(
                        "live deck {deck} had {} hard switches: {report:?}, {:?}",
                        report.hard_switches, live.stats
                    ));
                }
            }
            if live.stats.failed_runs > 0 || live.stats.abandoned > 0 {
                failed.push(format!(
                    "live worker failed {} runs and abandoned {}: {:?}",
                    live.stats.failed_runs, live.stats.abandoned, live.stats
                ));
            }
            if live.stats.dropped > 0 {
                failed.push(format!(
                    "live worker dropped {} stale runs instead of stopping them: {:?}",
                    live.stats.dropped, live.stats
                ));
            }
            if live.stats.decks != live.reports.len() {
                failed.push(format!(
                    "live worker served {} decks, expected {}",
                    live.stats.decks,
                    live.reports.len()
                ));
            }
            if !matches!(live.state, LiveServiceState::Ready) {
                failed.push(format!("live service state {:?}", live.state));
            }
        }
        failed
    }

    /// The xrun budget verdict for this run, when it is over budget. Checked by [`check`], which
    /// runs the soak once more before failing on it.
    fn xrun_failure(&self) -> Option<String> {
        (self.latency.xrun_count > MAX_XRUNS)
            .then(|| format!("{} xruns, budget {MAX_XRUNS}", self.latency.xrun_count))
    }

    fn print(&self, label: &str) {
        let c = &self.counts;
        let s = &self.latency;
        println!("{label}:");
        println!(
            "soak: actions loops={} loop-exits={} hotcue-jumps={} keylock-toggles={} fx-changes={} seeks={} stem-mute-flips={}",
            c.loops, c.loop_exits, c.hotcue_jumps, c.keylock_toggles, c.fx_changes, c.seeks,
            c.stem_changes
        );
        println!(
            "soak: sampler pad-triggers={} gate-holds={} pad-replaces={} dropped-cmds={}",
            c.pad_triggers, c.gate_holds, c.pad_replaces, self.sampler_dropped
        );
        println!(
            "soak: {} callbacks, xruns={}, max callback {:.0} us (budget {:.0} us), avg cpu {:.1}%",
            s.callback_count,
            s.xrun_count,
            s.max_callback_us,
            s.budget_us,
            100.0 * s.cpu_load
        );
        println!(
            "soak: steady-state deck underruns={}, non-finite={}, overflow={}, peak={:.3}",
            self.steady_underruns, self.output.non_finite, self.output.overflow, self.output.peak
        );
        if let Some(live) = &self.live {
            for (deck, report) in live.reports.iter().enumerate() {
                println!(
                    "soak: live deck {deck} separated-frames={} fallback-frames={} hard-switches={}",
                    report.separated_frames, report.fallback_frames, report.hard_switches
                );
            }
            println!(
                "soak: live worker decks={} separated={} stopped-runs={} dropped={} failed={} abandoned={}",
                live.stats.decks,
                live.stats.separated,
                live.stats.stopped_runs,
                live.stats.dropped,
                live.stats.failed_runs,
                live.stats.abandoned
            );
        }
    }
}

/// The live separation worker on a stand-in network: 20 ms per segment of 1.5 s, at the model's
/// 44.1 kHz against the soak's 48 kHz, so every segment is resampled both ways.
fn live_service() -> LiveStemService {
    let (network, _) = ControlledInference::new(Latency::Delay(Duration::from_millis(20)));
    let contract = ModelContract {
        segment_samples: 65_536,
        ..ModelContract::htdemucs()
    };
    LiveStemService::start(move || Ok(network), contract, LiveStemConfig::default())
}

/// Runs the scripted soak for `spec.seconds` of paced (wall-clock) time and returns the outcome.
/// The leading `spec.stem_decks` decks play from generated four-stem sets (on disk, or separated
/// live from their mix) while the scripted DJ works their stem controls.
fn run_soak(spec: SoakSpec) -> Outcome {
    let SoakSpec {
        seconds,
        decks,
        stems,
        stem_decks,
        record,
        ..
    } = spec;
    assert!(decks > 0 && decks <= om_core::param_id::MAX_DECKS as usize);
    assert!(stem_decks <= decks);
    assert!(stems == Stems::Off || stem_decks > 0);
    let dir = TempDir::new("openmixer_soak");
    let service = (stems == Stems::Live).then(live_service);
    let (engine, audio) = DjEngine::new(decks);
    let router = ParameterRouter::new();
    engine.register(&router);
    let (checked, output) = OutputChecker::new(audio);
    let mut device = MockAudioDevice::new(f64::from(RATE), BLOCK, 0, 4);

    for d in 0..engine.num_decks() {
        let hz = 220.0 * (d + 1) as f64;
        if stems != Stems::Off && d < stem_decks {
            let stem_dir = dir.file(&format!("stems{d}"));
            std::fs::create_dir_all(&stem_dir).expect("soak: stem dir");
            let main = tone::write_stem_set(&stem_dir, hz, TONE_SECONDS, RATE);
            engine.deck(d).load(&main).expect("soak: load stem mix");
            match &service {
                None => engine
                    .deck(d)
                    .load_stems(&stem_dir)
                    .expect("soak: load stems"),
                Some(service) => {
                    let live = service.register(&main).expect("soak: register live stems");
                    engine
                        .deck(d)
                        .load_live_stems(&main, live.window)
                        .expect("soak: load live stems");
                }
            }
        } else {
            let file = dir.file(&format!("tone{d}.wav"));
            tone::write_tone(&file, hz, TONE_SECONDS, RATE);
            engine.deck(d).load(&file).expect("soak: load tone");
        }
        engine.deck(d).play();
        assert!(router.set_parameter(&format!("mixer.ch{d}.fader"), 0.8));
    }

    device.start(Box::new(checked)).expect("soak: start device");
    device.start_realtime();

    let mut scenario = Scenario::new(&engine, &router, stem_decks);
    let start = Instant::now();
    let mut last_tick = Duration::ZERO;
    scenario.begin(0);
    // With `record`, two recordings run mid-soak (a stop/start cycle) into a temp dir.
    let rec_folder = dir.file("recordings");
    let mut rec_settings = om_audio::RecordSettings::new(&rec_folder);
    rec_settings.free_space = std::sync::Arc::new(|_| Some(u64::MAX));
    let (mut recorded, mut dropped, mut started) = (0_u64, 0_u64, false);
    let windows = [
        (seconds / 4, seconds / 2),
        (seconds * 5 / 8, seconds * 7 / 8),
    ];
    while start.elapsed() < Duration::from_secs(u64::from(seconds)) {
        let elapsed = start.elapsed();
        engine.update_control((elapsed - last_tick).as_secs_f64());
        last_tick = elapsed;
        scenario.step(elapsed.as_millis() as u64, elapsed.as_secs_f64());
        if record {
            let t = elapsed.as_secs();
            let inside = windows
                .iter()
                .any(|&(a, b)| t >= u64::from(a) && t < u64::from(b));
            if inside && !started {
                engine
                    .recorder()
                    .start(&rec_settings)
                    .expect("soak: start recording");
                started = true;
            } else if !inside && started {
                let summary = engine.recorder().stop().expect("soak: stop recording");
                recorded += summary.frames;
                dropped += summary.dropped_frames;
                started = false;
            }
        }
        std::thread::sleep(CONTROL_PERIOD);
    }
    if started {
        let summary = engine.recorder().stop().expect("soak: stop recording");
        recorded += summary.frames;
        dropped += summary.dropped_frames;
    }

    device.stop_realtime();
    device.stop();
    Outcome {
        seconds,
        latency: device.latency_stats(),
        output: output.report(),
        steady_underruns: scenario.steady_underruns(),
        counts: scenario.counts(),
        sampler_dropped: engine.sampler().dropped_commands(),
        recorded: record.then_some((recorded, dropped)),
        live: service.map(|s| LiveOutcome {
            reports: (0..stem_decks)
                .map(|d| engine.deck(d).live_stems())
                .collect(),
            stats: s.stats(),
            state: s.state(),
        }),
    }
}

/// The soaks that pace callbacks in real time would starve each other and spend the xrun budget
/// on the test runner, not the engine; they take turns. The deterministic live-stem test renders
/// blocks directly and does not take this lock.
static ONE_SOAK_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Whether a soak passes its xrun budget, given the xrun count of the first run and, when the first
/// run was over budget, of the retry. Xruns are timing noise on a shared host, so one retry is
/// allowed; a second over-budget run is a systemic problem and fails.
fn xruns_pass(first: u64, retry: Option<u64>) -> bool {
    first <= MAX_XRUNS || retry.is_some_and(|r| r <= MAX_XRUNS)
}

/// Runs the soak. Non-finite samples, overflow and steady-state underruns fail on the first run
/// (zero tolerance). Short soaks over the xrun budget run once more and fail only if that run is
/// over the budget too; the long gate does not retry, so the weekly job stays inside its timeout.
/// Each run prints its own xruns and worst callback time.
fn check(spec: SoakSpec) {
    let _turn = ONE_SOAK_AT_A_TIME
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let first = run_soak(spec);
    if spec.stems != Stems::Off {
        assert!(
            first.counts.stem_changes > 0,
            "the stem soak never touched a stem mute"
        );
    }
    assert!(
        first.counts.pad_triggers > 0 && first.counts.gate_holds > 0,
        "the soak never played the sampler: {:?}",
        first.counts
    );
    assert_eq!(
        first.counts.pad_replaces, 1,
        "the mid-run replace did not happen"
    );
    first.print("soak run 1");
    let mut failed = first.failures();
    if let Some(over) = first.xrun_failure() {
        if spec.xrun_retry {
            println!("soak: over the xrun budget on run 1; running once more");
            let second = run_soak(spec);
            second.print("soak run 2");
            failed.extend(second.failures());
            if !xruns_pass(first.latency.xrun_count, Some(second.latency.xrun_count)) {
                failed.push(format!(
                    "xruns over budget in both runs: {} and {} (budget {MAX_XRUNS})",
                    first.latency.xrun_count, second.latency.xrun_count
                ));
            }
        } else {
            failed.push(over);
        }
    }
    assert!(failed.is_empty(), "soak failed:\n  {}", failed.join("\n  "));
}

#[test]
fn an_over_budget_first_run_passes_only_if_the_retry_is_within_budget() {
    assert!(xruns_pass(0, None));
    assert!(xruns_pass(MAX_XRUNS, None), "at the budget is allowed");
    assert!(!xruns_pass(MAX_XRUNS + 1, None), "no retry means a fail");
    assert!(xruns_pass(MAX_XRUNS + 1, Some(0)), "a clean retry passes");
    assert!(!xruns_pass(MAX_XRUNS + 1, Some(MAX_XRUNS + 1)));
}

#[test]
fn only_short_soaks_retry_over_the_xrun_budget() {
    assert!(SoakSpec::two_decks(30, Stems::Off, false).xrun_retry);
    assert!(SoakSpec::four_decks(30, Stems::Files, false).xrun_retry);
    assert!(SoakSpec::four_decks(30, Stems::Live, false).xrun_retry);
    assert!(
        !SoakSpec::four_decks(600, Stems::Live, false)
            .without_xrun_retry()
            .xrun_retry
    );
}

/// 30 s of paced simulated mix. Roughly 30 s of wall time.
#[test]
fn soak_short() {
    check(SoakSpec::two_decks(30, Stems::Off, false));
}

/// The same 30 s soak with all four decks in file-stem mode and the scripted DJ moving stem
/// volumes, filters and mutes on every deck. Same xrun and underrun budgets.
#[test]
fn soak_short_four_decks_with_stems() {
    check(SoakSpec::four_decks(30, Stems::Files, false));
}

/// The 30 s four-deck live-stem soak (metric M6 of the real-time stems design): one live worker
/// on a stand-in network follows the scripted seeks, loops and hotcues across all four decks.
/// Runs in the weekly soak job with the 10-minute gate, because its paced scheduling is the
/// heavier CI case; the fast deterministic live-stem test covers jobs and cancellation every PR.
#[test]
#[ignore = "live-stem soak: cargo test -p om-audio --test soak -- --ignored --nocapture"]
fn soak_short_four_decks_with_live_stems() {
    check(SoakSpec::four_decks(30, Stems::Live, false));
}

/// The 30 s soak with two mix recordings started and stopped mid-run (into a temp dir). Same xrun
/// and underrun budgets; the recorder must drop no frames.
#[test]
fn soak_short_with_recording_cycle() {
    check(SoakSpec::two_decks(30, Stems::Off, true));
}

/// Fast deterministic four-deck reliability test: all four decks play through the mixer with live
/// stems from one shared worker on a gated stand-in network. A seek cancels the stale job, the
/// released worker separates audio for every deck, and unregistering/reloading closes every
/// window and shuts the worker down cleanly. It renders blocks itself and takes no paced-soak
/// lock, so it cannot wait behind the 30 s wall-clock soaks.
#[test]
fn four_decks_with_live_stems_cancel_and_release_cleanly() {
    let dir = TempDir::new("openmixer_four_deck_stems");
    let (inference, control) = ControlledInference::new(Latency::Gate);
    let contract = ModelContract {
        segment_samples: 8_192,
        ..ModelContract::htdemucs()
    };
    let config = LiveStemConfig {
        fixed_estimate: Some(Duration::ZERO),
        predict_margin: Duration::ZERO,
        ..LiveStemConfig::default()
    };
    let service = LiveStemService::start(move || Ok(inference), contract, config);
    assert!(
        wait_until(DETERMINISTIC_WAIT, DEFAULT_POLL, || service.state()
            == LiveServiceState::Ready),
        "live service never became ready: {:?}",
        service.state()
    );

    let (engine, audio) = DjEngine::new(4);
    let router = ParameterRouter::new();
    engine.register(&router);
    let (checked, output) = OutputChecker::new(audio);
    let mut device = MockAudioDevice::new(f64::from(RATE), BLOCK, 0, 4);

    let mut paths = Vec::new();
    let mut live_decks: Vec<LiveStemDeck> = Vec::new();
    for d in 0..engine.num_decks() {
        let path = dir.file(&format!("deck{d}.wav"));
        tone::write_tone(&path, 220.0 * (d + 1) as f64, TONE_SECONDS, RATE);
        engine.deck(d).load(&path).expect("soak: load live track");
        let live = service.register(&path).expect("soak: register live deck");
        engine
            .deck(d)
            .load_live_stems(&path, live.window.clone())
            .expect("soak: attach live stems");
        assert!(router.set_parameter(&format!("mixer.ch{d}.fader"), 0.8));
        assert!(router.set_parameter(&format!("stem.{d}.{}.mute", d % 4), 0.0));
        assert!(router.set_parameter(&format!("stem.{d}.{}.volume", (d + 1) % 4), 0.8));
        engine.deck(d).play();
        paths.push(path);
        live_decks.push(live);
    }
    device.start(Box::new(checked)).expect("soak: start device");

    // One job is held at the gate. All four decks seek away, so it goes stale and is stopped.
    assert!(
        control.wait_started(1, DETERMINISTIC_WAIT),
        "the worker never started a stem job"
    );
    for d in 0..engine.num_decks() {
        assert!(router.set_parameter(&format!("deck.{d}.seek"), 0.5));
    }
    assert!(
        wait_until(DETERMINISTIC_WAIT, DEFAULT_POLL, || {
            let _ = device.render_block();
            service.stats().stopped_runs >= 1
        }),
        "seeking did not cancel the stale stem job: {:?}",
        service.stats()
    );
    assert!(control.stopped() >= 1, "the network was not told to stop");
    assert_eq!(service.stats().failed_runs, 0, "a cancel is not a failure");
    assert!(
        control.wait_started(2, DETERMINISTIC_WAIT),
        "the worker did not start the replacement job"
    );

    // Release the worker: all four decks must receive and play separated audio.
    control.open();
    assert!(
        wait_until(DETERMINISTIC_WAIT, DEFAULT_POLL, || {
            let _ = device.render_block();
            (0..4).all(|d| engine.deck(d).live_stems().separated_frames > 0)
        }),
        "not every deck played separated stems: {:?}, {:?}",
        service.stats(),
        (0..4)
            .map(|d| engine.deck(d).live_stems())
            .collect::<Vec<_>>()
    );
    let stats = service.stats();
    assert_eq!(stats.decks, 4, "{stats:?}");
    assert!(stats.separated >= 4, "{stats:?}");
    assert!(stats.stopped_runs >= 1, "{stats:?}");
    assert_eq!((stats.failed_runs, stats.abandoned), (0, 0), "{stats:?}");
    assert_eq!(service.state(), LiveServiceState::Ready);
    let output = output.report();
    assert_eq!(output.non_finite, 0, "{output:?}");
    assert_eq!(output.overflow, 0, "{output:?}");
    for d in 0..4 {
        let deck = engine.deck(d);
        let report = deck.live_stems();
        assert!(report.separated_frames > 0, "deck {d}: {report:?}");
        assert_eq!(report.hard_switches, 0, "deck {d}: {report:?}");
        assert!(!deck.is_errored(), "deck {d} decoder panicked");
    }

    // Unregistering stops serving them; loading another track closes and releases each window.
    for live in &live_decks {
        service.unregister(live.id);
    }
    assert_eq!(service.stats().decks, 0);
    for (d, path) in paths.iter().enumerate() {
        engine.deck(d).load(path).expect("soak: reload deck");
        assert!(!engine.deck(d).has_stems());
        assert!(!engine.deck(d).is_errored(), "deck {d} decoder panicked");
    }
    for (d, live) in live_decks.iter().enumerate() {
        assert!(live.window.is_closed(), "deck {d} kept its live window");
    }
    device.stop();
    drop(service);
}

/// The 10-minute four-deck live-stem soak gate. Four decks play through the mixer with live
/// stems from one worker while the scripted DJ seeks, loops, hotcues, changes stems, FX, pads
/// and restarts finished decks. Takes 10 minutes of wall time and does not retry the full run,
/// keeping the weekly job safely inside its 40-minute timeout. Runs with the ignored soak job.
#[test]
#[ignore = "10-minute soak: cargo test -p om-audio --test soak -- --ignored --nocapture"]
fn soak_10min_four_decks_with_stems() {
    check(SoakSpec::four_decks(600, Stems::Live, false).without_xrun_retry());
}
