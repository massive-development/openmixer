//! Live stems with the real htdemucs graph (Task 8 of the real-time stems design): segment time
//! per thread count, the start-up tier benchmark, seek-to-stems gaps (M1) with one and two decks,
//! a soak, and a short render to listen to. All `#[ignore]`d: they need `--features onnx` and an
//! exported model, and run in real time for minutes. Nothing is played: decks render to buffers on
//! a paced stand-in device. Measurements are printed, not asserted. Run one at a time, in release:
//!
//! ```text
//! OPENMIXER_HTDEMUCS_MODEL=htdemucs.onnx cargo test --release -p om-stems --features onnx \
//!     --test live_bench -- --ignored --nocapture --test-threads=1 <test name>
//! ```
//!
//! A shorter-segment export (`tools/export_htdemucs.py --segment N`) also needs
//! `OPENMIXER_HTDEMUCS_SEGMENT=N`. Each test names its other settings (`OPENMIXER_LIVE_*`);
//! `OPENMIXER_STEMS_ORT` changes the ONNX Runtime session options (`OrtOptions`) of every session.
#![cfg(feature = "onnx")]

use om_analysis::NullAnalysisContext;
use om_engine::deck::{Deck, DeckAudio, Direction, StemWindow};
use om_stems::{
    bench_signal, bench_tiers, default_threads, effective_ort_options, select_tier, BenchCancel,
    BenchConfig, Device, LiveServiceState, LiveStemConfig, LiveStemDeck, LiveStemService, LiveTier,
    LiveTierCatalog, ModelContract, ModelManifest, OrtInference, OrtOptions, SegmentCore,
    SegmentGrid, SegmentScratch, StemKind, TierModel, TierPolicy, TierPreference,
    HTDEMUCS_LICENSE_NAME, HTDEMUCS_LICENSE_TEXT,
};
use om_testing::fs::TempDir;
use om_testing::wait::{wait_until, DEFAULT_POLL};
use om_testing::wav::write_float_wav;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

const RATE: f64 = 44_100.0;
const BLOCK: usize = 256;
const LOAD_WAIT: Duration = Duration::from_secs(120);

/// The tests compete for the CPU, so they take turns.
static TURN: Mutex<()> = Mutex::new(());

fn turn() -> MutexGuard<'static, ()> {
    TURN.lock().unwrap_or_else(PoisonError::into_inner)
}

fn env_or<T: FromStr>(name: &str, default: T) -> T {
    std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(default)
}

/// The model under test and its contract (`OPENMIXER_HTDEMUCS_SEGMENT` for a shorter export).
fn model() -> Option<(PathBuf, ModelContract)> {
    let Some(path) = std::env::var_os("OPENMIXER_HTDEMUCS_MODEL") else {
        eprintln!("OPENMIXER_HTDEMUCS_MODEL is not set; skipping");
        return None;
    };
    Some((
        PathBuf::from(path),
        contract_for(env_segment("OPENMIXER_HTDEMUCS_SEGMENT")),
    ))
}

fn env_segment(name: &str) -> usize {
    env_or(name, ModelContract::htdemucs_split().segment_samples)
}

fn contract_for(segment: usize) -> ModelContract {
    ModelContract {
        segment_samples: segment,
        ..ModelContract::htdemucs_split()
    }
}

fn hop_s(contract: &ModelContract) -> f64 {
    SegmentGrid::new(contract).hop as f64 / f64::from(contract.sample_rate)
}

/// The worker's ORT thread count (`OPENMIXER_LIVE_WORKER_THREADS`, default half the cores).
fn worker_threads() -> usize {
    env_or("OPENMIXER_LIVE_WORKER_THREADS", default_threads())
}

/// Session options: `threads` threads, then the `OPENMIXER_STEMS_ORT` overrides.
fn ort_options(threads: usize) -> OrtOptions {
    effective_ort_options(OrtOptions {
        threads: Some(threads),
        ..OrtOptions::default()
    })
}

fn start_service(path: &Path, contract: &ModelContract) -> LiveStemService {
    let (path, net_contract) = (path.to_path_buf(), contract.clone());
    let options = ort_options(worker_threads());
    let service = LiveStemService::start(
        move || OrtInference::load_with(&path, net_contract, &options, Device::Cpu),
        contract.clone(),
        LiveStemConfig::default(),
    );
    assert!(
        wait_until(LOAD_WAIT, DEFAULT_POLL, || service.state()
            == LiveServiceState::Ready),
        "the service never became ready: {:?}",
        service.state()
    );
    service
}

/// A `/proc/self/status` field in MB (Linux only).
fn status_mb(key: &str) -> f64 {
    let text = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    text.lines()
        .find_map(|l| {
            l.strip_prefix(key)?
                .trim()
                .strip_suffix("kB")?
                .trim()
                .parse::<f64>()
                .ok()
        })
        .map_or(f64::NAN, |kb| kb / 1024.0)
}

/// User plus system CPU time of this process, in seconds (Linux only).
fn cpu_seconds() -> f64 {
    let stat = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
    let ticks = stat.rsplit_once(')').and_then(|(_, rest)| {
        let f: Vec<&str> = rest.split_whitespace().collect();
        Some(f.get(11)?.parse::<u64>().ok()? + f.get(12)?.parse::<u64>().ok()?)
    });
    ticks.map_or(f64::NAN, |t| t as f64 / 100.0)
}

fn sorted(mut v: Vec<f64>) -> Vec<f64> {
    v.sort_by(f64::total_cmp);
    v
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return f64::NAN;
    }
    let rank = ((p * sorted.len() as f64).ceil() as usize).clamp(1, sorted.len());
    sorted[rank - 1]
}

/// Per segment: load, median run time T, CPU seconds, real-time factor, duty and memory, for each
/// thread count in `OPENMIXER_LIVE_BENCH_THREADS` (default `1,4,6,8`), with
/// `OPENMIXER_LIVE_BENCH_RUNS` timed runs after one warm-up (default 5).
#[test]
#[ignore = "real model: set OPENMIXER_HTDEMUCS_MODEL"]
fn segment_time_per_thread_count() {
    let _turn = turn();
    let Some((path, contract)) = model() else {
        return;
    };
    let threads: Vec<usize> = std::env::var("OPENMIXER_LIVE_BENCH_THREADS")
        .unwrap_or_else(|_| "1,4,6,8".into())
        .split(',')
        .filter_map(|t| t.trim().parse().ok())
        .collect();
    let runs = env_or("OPENMIXER_LIVE_BENCH_RUNS", 5_usize).max(1);
    let hop = hop_s(&contract);
    let (left, right) = bench_signal(contract.segment_samples, contract.sample_rate);
    println!(
        "segment {} frames ({:.2} s), hop {:.2} s, {} cores, baseline RSS {:.0} MB",
        contract.segment_samples,
        contract.segment_samples as f64 / RATE,
        hop,
        std::thread::available_parallelism().map_or(0, |n| n.get()),
        status_mb("VmRSS:")
    );
    for t in threads {
        let rss_before = status_mb("VmRSS:");
        let started = Instant::now();
        let net = OrtInference::load_with(&path, contract.clone(), &ort_options(t), Device::Cpu)
            .expect("the graph loads");
        let load_ms = started.elapsed().as_secs_f64() * 1e3;
        let rss_loaded = status_mb("VmRSS:");
        let mut core = SegmentCore::new(net, contract.clone()).expect("segment core");
        let mut scratch = SegmentScratch::default();
        let (mut times, mut cpu) = (Vec::new(), Vec::new());
        let mut warmup_ms = 0.0;
        for run in 0..=runs {
            let (c0, t0) = (cpu_seconds(), Instant::now());
            let ok = core
                .run(&left, &right, &mut scratch, &NullAnalysisContext)
                .map(|_| ());
            ok.expect("a finite separation");
            let took = t0.elapsed().as_secs_f64();
            if run == 0 {
                warmup_ms = took * 1e3;
            } else {
                times.push(took);
                cpu.push(cpu_seconds() - c0);
            }
        }
        let rss_running = status_mb("VmRSS:");
        drop(core);
        let times = sorted(times);
        let t_s = percentile(&times, 0.5);
        let cpu_s = percentile(&sorted(cpu), 0.5);
        println!(
            "threads {t:>2}: load {load_ms:.0} ms, warm-up {warmup_ms:.0} ms, T median {:.0} ms \
             (min {:.0}, max {:.0}, {runs} runs), CPU {cpu_s:.2} s/run ({:.1} cores busy), \
             RTF {:.3}, duty 1 deck@1.0 {:.2}, 2 decks@1.08 {:.2}, gap est {:.2} s; \
             RSS +{:.0} MB loaded, +{:.0} MB running, peak {:.0} MB",
            t_s * 1e3,
            times[0] * 1e3,
            times[times.len() - 1] * 1e3,
            cpu_s / t_s,
            t_s / hop,
            TierPolicy::duty(1, 1.0, t_s, hop),
            TierPolicy::duty(2, 1.08, t_s, hop),
            TierPolicy::default().expected_gap_s(t_s),
            rss_loaded - rss_before,
            rss_running - rss_before,
            status_mb("VmHWM:")
        );
    }
}

fn tier(id: &str, rank: u32, path: &Path, contract: ModelContract) -> LiveTier {
    let manifest = ModelManifest {
        id: format!("{id}.onnx"),
        url: format!("file://{}", path.display()),
        sha256: "0".repeat(64),
        size_bytes: 0,
        license_name: HTDEMUCS_LICENSE_NAME.into(),
        license_text: HTDEMUCS_LICENSE_TEXT.into(),
        contract: Some(contract),
    };
    LiveTier {
        id: id.into(),
        rank,
        model: TierModel::Hosted(Box::new(manifest)),
    }
}

/// The T5 start-up benchmark (`bench_tiers`, default `BenchConfig`, worker threads) on the full
/// model and, with `OPENMIXER_HTDEMUCS_SHORT_MODEL` and `OPENMIXER_HTDEMUCS_SHORT_SEGMENT`, a
/// shorter-segment export; then the tier each candidate policy would pick.
#[test]
#[ignore = "real model: set OPENMIXER_HTDEMUCS_MODEL"]
fn t5_bench_tiers_with_the_real_model() {
    let _turn = turn();
    let Some((full, contract)) = model() else {
        return;
    };
    let mut tiers = vec![tier("full", 3, &full, contract)];
    let mut paths = vec![("full".to_owned(), full)];
    if let Some(short) = std::env::var_os("OPENMIXER_HTDEMUCS_SHORT_MODEL").map(PathBuf::from) {
        let segment = env_segment("OPENMIXER_HTDEMUCS_SHORT_SEGMENT");
        tiers.push(tier("short-segment", 2, &short, contract_for(segment)));
        paths.push(("short-segment".to_owned(), short));
    }
    let catalog = LiveTierCatalog::new(tiers).expect("catalogue");
    // A policy no tier passes makes the benchmark measure every tier.
    let measure_all = TierPolicy {
        max_gap_s: 0.0,
        ..TierPolicy::default()
    };
    let threads = worker_threads();
    let started = Instant::now();
    let outcome = bench_tiers(
        &catalog,
        &TierPreference::Automatic,
        &measure_all,
        &BenchConfig::default(),
        &BenchCancel::new(),
        |tier, manifest| {
            let path = &paths.iter().find(|(id, _)| *id == tier.id).expect("path").1;
            OrtInference::load_with(
                path,
                manifest.contract_or_default(),
                &ort_options(threads),
                Device::Cpu,
            )
        },
    )
    .expect("not cancelled");
    println!(
        "bench_tiers: {threads} threads, {:.1} s in all",
        started.elapsed().as_secs_f64()
    );
    for r in &outcome.results {
        println!(
            "  {} (rank {}): load {:.0} ms, T {:.0} ms, hop {:.0} ms, RTF {:.3}",
            r.tier,
            r.rank,
            r.load_ms,
            r.t_ms,
            r.hop_ms,
            r.real_time_factor()
        );
    }
    for (tier, why) in &outcome.failures {
        println!("  {tier} failed: {why}");
    }
    let candidates = [
        ("T5 placeholder", TierPolicy::default()),
        (
            "1 deck",
            TierPolicy {
                decks: 1,
                ..TierPolicy::default()
            },
        ),
        (
            "4 decks",
            TierPolicy {
                decks: 4,
                ..TierPolicy::default()
            },
        ),
        (
            "G_max 1.5 s",
            TierPolicy {
                max_gap_s: 1.5,
                ..TierPolicy::default()
            },
        ),
        (
            "G_max 1.0 s",
            TierPolicy {
                max_gap_s: 1.0,
                ..TierPolicy::default()
            },
        ),
    ];
    for (name, policy) in candidates {
        let pick = select_tier(&outcome.results, &policy, &TierPreference::Automatic);
        println!("  policy {name} {policy:?}:\n    {pick:?}");
    }
    assert!(
        !outcome.results.is_empty(),
        "nothing measured: {:?}",
        outcome.failures
    );
}

/// A synthetic track of `seconds`: kick, hats, a bass line and a sung-like line (see `song`).
fn write_song(path: &Path, seconds: f64) -> usize {
    let frames = (seconds * RATE) as usize;
    let samples: Vec<f32> = (0..frames).flat_map(song).collect();
    write_float_wav(path, 2, RATE as u32, &samples);
    frames
}

/// One stereo frame of a deterministic 120 BPM pattern: a kick on every beat, noise hats on the
/// off-beats, a four-note bass line (one note a bar) and a vibrato line with vowel-like
/// harmonics, panned a little. Synthetic, so separation quality on it says little about music.
fn song(n: usize) -> [f32; 2] {
    let t = n as f64 / RATE;
    let tau = std::f64::consts::TAU;
    let beat = 0.5;
    let tb = t % beat;
    let kick =
        (-tb / 0.12).exp() * (tau * (50.0 * tb + 100.0 * 0.04 * (1.0 - (-tb / 0.04).exp()))).sin();
    let th = (t + beat / 2.0) % beat;
    let noise = {
        let x = (n as u32)
            .wrapping_mul(1_664_525)
            .wrapping_add(1_013_904_223);
        f64::from(x.wrapping_mul(2_654_435_761) >> 8) / f64::from(1_u32 << 24) * 2.0 - 1.0
    };
    let hat = (-th / 0.03).exp() * noise;
    let bass_hz = [55.0, 65.41, 49.0, 43.65][((t / 2.0) as usize) % 4];
    let bass: f64 = (1..=5)
        .map(|k| (tau * bass_hz * k as f64 * t).sin() / k as f64)
        .sum::<f64>()
        * 0.25;
    let note =
        [440.0, 493.88, 523.25, 587.33, 523.25, 493.88, 440.0, 392.0][((t / 0.5) as usize) % 8];
    let hz = note * (1.0 + 0.006 * (tau * 5.5 * t).sin());
    let formant = |k: f64| {
        let f = hz * k;
        (-((f - 700.0) / 250.0).powi(2)).exp() + 0.6 * (-((f - 1_200.0) / 300.0).powi(2)).exp()
    };
    let voice: f64 = (1..=12)
        .map(|k| formant(k as f64) * (tau * hz * k as f64 * t).sin())
        .sum::<f64>()
        * if (t % 4.0) < 3.0 { 0.12 } else { 0.0 };
    let mid = 0.5 * kick + 0.3 * bass + voice;
    [(mid + 0.10 * hat) as f32, (mid + 0.14 * hat) as f32]
}

/// A deck playing live stems from the service.
struct LiveDeck {
    deck: Deck,
    audio: DeckAudio,
    registered: LiveStemDeck,
}

impl LiveDeck {
    fn open(
        track: &Path,
        service: Option<&LiveStemService>,
    ) -> (Deck, DeckAudio, Option<LiveStemDeck>) {
        let (deck, mut audio) = Deck::new(1 << 16);
        audio.prepare(RATE, BLOCK);
        deck.load(track).expect("track loads");
        let registered = service.map(|s| {
            let r = s.register(track).expect("register");
            deck.load_live_stems(track, Arc::clone(&r.window))
                .expect("live stems attach");
            r
        });
        (deck, audio, registered)
    }

    fn live(track: &Path, service: &LiveStemService) -> Self {
        let (deck, audio, registered) = Self::open(track, Some(service));
        Self {
            deck,
            audio,
            registered: registered.expect("registered"),
        }
    }

    fn window(&self) -> &StemWindow {
        &self.registered.window
    }
}

/// A stand-in device: one callback renders a block of every deck each `BLOCK / RATE` seconds.
/// An xrun is a callback that took longer than that; a late tick is one that started more than
/// a block late (the test thread was not scheduled in time).
struct Stage {
    start: Instant,
    blocks: u64,
    left: Vec<f32>,
    right: Vec<f32>,
    render_s: Vec<f64>,
    late: u64,
}

impl Stage {
    fn new() -> Self {
        Self {
            start: Instant::now(),
            blocks: 0,
            left: vec![0.0; BLOCK],
            right: vec![0.0; BLOCK],
            render_s: Vec::new(),
            late: 0,
        }
    }

    fn budget() -> Duration {
        Duration::from_secs_f64(BLOCK as f64 / RATE)
    }

    fn tick<'a>(&mut self, audios: impl Iterator<Item = &'a mut DeckAudio>) {
        let due = self.start + Self::budget() * self.blocks as u32;
        match due.checked_duration_since(Instant::now()) {
            Some(wait) => std::thread::sleep(wait),
            None if due.elapsed() > Self::budget() => self.late += 1,
            None => {}
        }
        let t0 = Instant::now();
        for audio in audios {
            audio.render_stereo(&mut self.left, &mut self.right);
            assert!(self.left.iter().chain(&self.right).all(|v| v.is_finite()));
        }
        self.render_s.push(t0.elapsed().as_secs_f64());
        self.blocks += 1;
    }

    fn report(&self) -> String {
        let budget = Self::budget().as_secs_f64();
        let xruns = self.render_s.iter().filter(|&&s| s > budget).count();
        let r = sorted(self.render_s.clone());
        format!(
            "{} callbacks, xruns {xruns}, late ticks {}, render p50 {:.0} us, p99 {:.0} us, max {:.0} us (budget {:.0} us)",
            r.len(),
            self.late,
            percentile(&r, 0.5) * 1e6,
            percentile(&r, 0.99) * 1e6,
            r.last().copied().unwrap_or(f64::NAN) * 1e6,
            budget * 1e6
        )
    }
}

fn tick_all(stage: &mut Stage, decks: &mut [LiveDeck]) {
    stage.tick(decks.iter_mut().map(|d| &mut d.audio));
}

/// A track long enough for 24 segments of `contract`.
fn long_track(dir: &TempDir, contract: &ModelContract) -> PathBuf {
    let grid = SegmentGrid::new(contract);
    let seconds = (grid.start(24) as usize + grid.len) as f64 / RATE;
    let path = dir.file("song.wav");
    write_song(&path, seconds);
    path
}

/// The body (single-segment region) of segment `c`, 1,000 frames in.
fn body(window: &StemWindow, c: u32) -> i64 {
    window.grid().end(c - 1) + 1_000
}

/// Seeks every deck in `seekers` at once into a segment its window does not hold, and measures
/// per deck, in device time, from the first block at the target to the first block at or after
/// its `first_full_frame`. `None` when no stems came within 20 s.
fn seek_once(
    stage: &mut Stage,
    decks: &mut [LiveDeck],
    seekers: &[usize],
    next: &mut usize,
) -> Vec<Option<f64>> {
    let mut targets = Vec::new();
    for (k, &i) in seekers.iter().enumerate() {
        let window = decks[i].window();
        let mut c;
        loop {
            c = 1 + (*next as u32 * 3 + 2 * k as u32) % 20;
            *next += 1;
            if !window.contains(c) {
                break;
            }
        }
        let target = body(window, c);
        decks[i].deck.seek(target);
        targets.push(target);
    }
    let (mut from, mut gaps) = (vec![None; seekers.len()], vec![None; seekers.len()]);
    let limit = (20.0 * RATE / BLOCK as f64) as u64;
    for _ in 0..limit {
        tick_all(stage, decks);
        for (k, &i) in seekers.iter().enumerate() {
            let pos = decks[i].deck.position_frames();
            match from[k] {
                None if (targets[k]..targets[k] + 8 * BLOCK as i64).contains(&pos) => {
                    from[k] = Some(stage.blocks);
                }
                Some(f) if gaps[k].is_none() => {
                    let first = decks[i].deck.live_stems().first_full_frame;
                    if first.is_some_and(|ff| ff >= targets[k] && pos >= ff) {
                        gaps[k] = Some((stage.blocks - f) as f64 * BLOCK as f64 / RATE);
                    }
                }
                _ => {}
            }
        }
        if gaps.iter().all(Option::is_some) {
            break;
        }
    }
    gaps
}

/// One M1 scenario: `decks` live decks at `rate`, the first `seekers` of them seeking together
/// `seeks` times, each playing on for `dwell` after its stems arrive.
fn m1_scenario(
    path: &Path,
    contract: &ModelContract,
    decks: usize,
    seekers: usize,
    rate: f64,
    seeks: usize,
    dwell: Duration,
) {
    let dir = TempDir::new("om_stems_live_bench_m1");
    let track = long_track(&dir, contract);
    let service = start_service(path, contract);
    let mut live: Vec<LiveDeck> = (0..decks)
        .map(|_| LiveDeck::live(&track, &service))
        .collect();
    // The first runs warm the session up; measure after them.
    assert!(
        wait_until(LOAD_WAIT, DEFAULT_POLL, || service.stats().separated
            >= decks as u64),
        "{:?}",
        service.stats()
    );
    for d in &live {
        d.deck.set_rate(rate);
        d.deck.play();
    }
    let mut stage = Stage::new();
    let dwell_blocks = (dwell.as_secs_f64() * RATE / BLOCK as f64) as usize;
    let seeking: Vec<usize> = (0..seekers).collect();
    let (mut gaps, mut missed, mut next) = (Vec::new(), 0, 0);
    while gaps.len() + missed < seeks * seekers {
        for g in seek_once(&mut stage, &mut live, &seeking, &mut next) {
            match g {
                Some(g) => gaps.push(g),
                None => missed += 1,
            }
        }
        for _ in 0..dwell_blocks {
            tick_all(&mut stage, &mut live);
        }
    }
    let gaps = sorted(gaps);
    let stats = service.stats();
    println!(
        "M1 real model: {decks} deck(s), {seekers} seeking, rate {rate}, dwell {} ms: gap P50 {:.0} ms, \
         P95 {:.0} ms, max {:.0} ms ({} seeks, {missed} without stems in 20 s)",
        dwell.as_millis(),
        percentile(&gaps, 0.5) * 1e3,
        percentile(&gaps, 0.95) * 1e3,
        gaps.last().copied().unwrap_or(f64::NAN) * 1e3,
        gaps.len()
    );
    println!("  device: {}", stage.report());
    for (i, d) in live.iter().enumerate() {
        println!(
            "  deck {i}: underruns {}, {:?}",
            d.deck.underrun_count(),
            d.deck.live_stems()
        );
    }
    println!(
        "  worker: separated {}, stopped runs {}, dropped {}, failed {}, estimate {:.0} ms",
        stats.separated, stats.stopped_runs, stats.dropped, stats.failed_runs, stats.estimate_ms
    );
}

/// M1 with the real model: one deck at rate 1.0 and 1.08, two decks with one seeking, and two
/// decks seeking together. `OPENMIXER_LIVE_SEEKS` seeks per scenario (default 20),
/// `OPENMIXER_LIVE_DWELL_MS` of play after each arrival (default 500).
#[test]
#[ignore = "real model: set OPENMIXER_HTDEMUCS_MODEL"]
fn m1_seek_gaps_with_the_real_model() {
    let _turn = turn();
    let Some((path, contract)) = model() else {
        return;
    };
    let seeks = env_or("OPENMIXER_LIVE_SEEKS", 20_usize).max(1);
    let dwell = Duration::from_millis(env_or("OPENMIXER_LIVE_DWELL_MS", 500_u64));
    println!("worker threads {}", worker_threads());
    for (decks, seekers, rate) in [(1, 1, 1.0), (1, 1, 1.08), (2, 1, 1.08), (2, 2, 1.08)] {
        m1_scenario(&path, &contract, decks, seekers, rate, seeks, dwell);
    }
}

/// Renders plain decks for `seconds` and reports the device, as the soak's baseline.
fn plain_baseline(track: &Path, decks: usize, seconds: f64) -> String {
    let mut plain: Vec<(Deck, DeckAudio)> = (0..decks)
        .map(|_| {
            let (deck, audio, _) = LiveDeck::open(track, None);
            deck.play();
            (deck, audio)
        })
        .collect();
    let mut stage = Stage::new();
    // Deck 0 jumps every 5 s, so its underruns can be told apart from those a live jump adds.
    let every = (5.0 * RATE / BLOCK as f64) as u64;
    let mut jumps = 0;
    while stage.start.elapsed().as_secs_f64() < seconds {
        if stage.blocks > 0 && stage.blocks.is_multiple_of(every) {
            jumps += 1;
            plain[0].0.seek(i64::from(jumps) * 1_000_000);
        }
        stage.tick(plain.iter_mut().map(|(_, a)| a));
    }
    let underruns: Vec<u32> = plain.iter().map(|(d, _)| d.underrun_count()).collect();
    format!(
        "{}, {jumps} jumps on deck 0, underruns {underruns:?}",
        stage.report()
    )
}

/// A soak with the real model: `OPENMIXER_LIVE_SOAK_DECKS` live decks (default 2) at rates 1.0
/// and 1.04 for `OPENMIXER_LIVE_SOAK_SECONDS` (default 150); deck 0 jumps every 20 s, deck 1
/// every 30 s. Prints xruns, late ticks and render times on the stand-in device against a
/// 20 s plain baseline, deck underruns, the share of separated frames and process CPU use.
#[test]
#[ignore = "real model: set OPENMIXER_HTDEMUCS_MODEL"]
fn live_soak_with_the_real_model() {
    let _turn = turn();
    let Some((path, contract)) = model() else {
        return;
    };
    let decks = env_or("OPENMIXER_LIVE_SOAK_DECKS", 2_usize).max(1);
    let seconds = env_or("OPENMIXER_LIVE_SOAK_SECONDS", 150.0_f64);
    let dir = TempDir::new("om_stems_live_bench_soak");
    let track = long_track(&dir, &contract);
    println!(
        "soak baseline, {decks} plain decks, 20 s: {}",
        plain_baseline(&track, decks, 20.0)
    );

    let service = start_service(&path, &contract);
    let mut live: Vec<LiveDeck> = (0..decks)
        .map(|_| LiveDeck::live(&track, &service))
        .collect();
    for (i, d) in live.iter().enumerate() {
        d.deck.set_rate(1.0 + 0.04 * i as f64);
        d.deck.play();
    }
    let (cpu0, mut stage) = (cpu_seconds(), Stage::new());
    let mut jumps = 0_u32;
    while stage.start.elapsed().as_secs_f64() < seconds {
        let block = stage.blocks;
        let at = |s: f64| (s * RATE / BLOCK as f64) as u64;
        for (i, period) in [(0, 20.0), (1, 30.0)] {
            if i < live.len() && block > 0 && block.is_multiple_of(at(period)) {
                jumps += 1;
                let c = 1 + (jumps * 5) % 12;
                let target = body(live[i].window(), c);
                live[i].deck.seek(target);
            }
        }
        tick_all(&mut stage, &mut live);
    }
    let wall = stage.start.elapsed().as_secs_f64();
    let cpu = cpu_seconds() - cpu0;
    let stats = service.stats();
    println!(
        "soak real model, {decks} live decks, {wall:.0} s, {} worker threads, {jumps} jumps: {}",
        worker_threads(),
        stage.report()
    );
    for (i, d) in live.iter().enumerate() {
        let s = d.deck.live_stems();
        let total = (s.separated_frames + s.fallback_frames).max(1);
        println!(
            "  deck {i}: underruns {}, separated {:.1}% of ring frames, {s:?}",
            d.deck.underrun_count(),
            100.0 * s.separated_frames as f64 / total as f64
        );
    }
    println!(
        "  worker: separated {} segments ({:.2} per s), busy about {:.0}% (estimate {:.0} ms), \
         stopped {}, dropped {}, failed {}; process CPU {:.1} cores on average",
        stats.separated,
        stats.separated as f64 / wall,
        100.0 * stats.separated as f64 * stats.estimate_ms / 1e3 / wall,
        stats.estimate_ms,
        stats.stopped_runs,
        stats.dropped,
        stats.failed_runs,
        cpu / wall
    );
}

/// Renders up to `OPENMIXER_LIVE_LISTEN_SECONDS` (default 20) of live-separated output, as much as
/// the window holds ahead of a paused deck (17.5 s for the full model), to
/// `OPENMIXER_LIVE_LISTEN_DIR`: the deck at unity (`mix.wav`) and each bus solo (`drums.wav`,
/// `bass.wav`, `vocals.wav`, `other.wav`, the residual). The input is
/// `OPENMIXER_LIVE_LISTEN_INPUT`, or the synthetic `song` (`input.wav`).
#[test]
#[ignore = "real model: set OPENMIXER_HTDEMUCS_MODEL and OPENMIXER_LIVE_LISTEN_DIR"]
fn render_live_stems_to_listen() {
    let _turn = turn();
    let Some((path, contract)) = model() else {
        return;
    };
    let Some(out) = std::env::var_os("OPENMIXER_LIVE_LISTEN_DIR").map(PathBuf::from) else {
        eprintln!("OPENMIXER_LIVE_LISTEN_DIR is not set; skipping");
        return;
    };
    std::fs::create_dir_all(&out).expect("output folder");
    let seconds = env_or("OPENMIXER_LIVE_LISTEN_SECONDS", 20.0_f64).min(20.0);
    let input = std::env::var_os("OPENMIXER_LIVE_LISTEN_INPUT").map_or_else(
        || {
            let p = out.join("input.wav");
            write_song(&p, seconds + 8.0);
            p
        },
        PathBuf::from,
    );
    let service = start_service(&path, &contract);
    let mut d = LiveDeck::live(&input, &service);
    // Paused at 0, the worker fills all but one slot ahead; the reader crossfades to the
    // fallback before the first segment it lacks, so only the frames before it are rendered.
    let ahead = LiveStemConfig::default().slots as u32 - 1;
    let grid = *d.window().grid();
    let frames = ((seconds * RATE) as usize).min((grid.start(ahead) - 4_096).max(0) as usize);
    for (name, solo) in [
        ("mix", None),
        ("drums", Some(0)),
        ("bass", Some(1)),
        ("vocals", Some(2)),
        ("other", Some(3)),
    ] {
        for bus in 0..4 {
            d.deck
                .stem_control()
                .set_muted(bus, solo.is_some_and(|s| s != bus));
        }
        d.deck.pause();
        d.deck.seek(0);
        assert!(
            wait_until(LOAD_WAIT, DEFAULT_POLL, || (0..ahead)
                .all(|c| d.window().contains(c))),
            "the window never held segments 0..{ahead}: {:?}",
            service.stats()
        );
        // Again, so the ring holds separated frames from the start.
        d.deck.seek(1);
        d.deck.seek(0);
        let (mut l, mut r) = (vec![0.0_f32; BLOCK], vec![0.0_f32; BLOCK]);
        // Let the mute smoothers settle while paused at 0.
        assert!(wait_until(LOAD_WAIT, DEFAULT_POLL, || {
            d.audio.render_stereo(&mut l, &mut r);
            d.deck.position_frames() == 0 && d.deck.buffered_frames() >= BLOCK * 64
        }));
        d.deck.play();
        let mut samples = Vec::with_capacity(frames * 2);
        while samples.len() < frames * 2 {
            assert!(wait_until(LOAD_WAIT, DEFAULT_POLL, || d
                .deck
                .buffered_frames()
                >= BLOCK * 2));
            d.audio.render_stereo(&mut l, &mut r);
            samples.extend(l.iter().zip(&r).flat_map(|(a, b)| [*a, *b]));
        }
        samples.truncate(frames * 2);
        let file = out.join(format!("{name}.wav"));
        write_float_wav(&file, 2, RATE as u32, &samples);
        println!("wrote {} ({:?})", file.display(), d.deck.live_stems());
    }
}

/// The four stems of one segment, planar, in a fixed order.
fn stems_of(core: &mut SegmentCore<OrtInference>, left: &[f32], right: &[f32]) -> Vec<f32> {
    let mut scratch = SegmentScratch::default();
    let stems = core
        .run(left, right, &mut scratch, &NullAnalysisContext)
        .expect("a finite separation");
    let kinds = [
        StemKind::Drums,
        StemKind::Bass,
        StemKind::Vocals,
        StemKind::Other,
    ];
    let mut out = Vec::new();
    for kind in kinds {
        for ch in 0..2 {
            out.extend_from_slice(stems.channel(kind, ch));
        }
    }
    out
}

/// With `OPENMIXER_LIVE_MEM_COMPARE`: writes `stems` there when the file is missing, else
/// returns the largest absolute difference from what it holds.
fn compare_stems(stems: &[f32]) -> Option<f64> {
    let file = PathBuf::from(std::env::var_os("OPENMIXER_LIVE_MEM_COMPARE")?);
    let Ok(bytes) = std::fs::read(&file) else {
        let raw: Vec<u8> = stems.iter().flat_map(|v| v.to_le_bytes()).collect();
        std::fs::write(&file, raw).expect("write the reference stems");
        println!("wrote reference stems to {}", file.display());
        return None;
    };
    let want: Vec<f32> = bytes
        .chunks_exact(4)
        .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .collect();
    assert_eq!(want.len(), stems.len(), "reference length");
    Some(
        want.iter()
            .zip(stems)
            .map(|(a, b)| f64::from((a - b).abs()))
            .fold(0.0, f64::max),
    )
}

/// Memory and time of one session with the `OPENMIXER_STEMS_ORT` options: resident memory
/// after load, after the warm-up run, after `OPENMIXER_LIVE_BENCH_RUNS` timed runs (default 5) and
/// after one idle second, the high-water mark, and the median run time T, at
/// `OPENMIXER_LIVE_WORKER_THREADS` threads. `OPENMIXER_LIVE_MEM_COMPARE` names a file to compare
/// the first run's stems with (written when missing). The high-water mark is per process, so run
/// one configuration per process.
#[test]
#[ignore = "real model: set OPENMIXER_HTDEMUCS_MODEL"]
fn session_memory() {
    let _turn = turn();
    let Some((path, contract)) = model() else {
        return;
    };
    let runs = env_or("OPENMIXER_LIVE_BENCH_RUNS", 5_usize).max(1);
    let options = ort_options(worker_threads());
    let (left, right) = bench_signal(contract.segment_samples, contract.sample_rate);
    let base = status_mb("VmRSS:");
    let started = Instant::now();
    let net =
        OrtInference::load_with(&path, contract.clone(), &options, Device::Cpu).expect("loads");
    let load_ms = started.elapsed().as_secs_f64() * 1e3;
    let loaded = status_mb("VmRSS:");
    let mut core = SegmentCore::new(net, contract.clone()).expect("segment core");
    let t0 = Instant::now();
    let first = stems_of(&mut core, &left, &right);
    let warmup_ms = t0.elapsed().as_secs_f64() * 1e3;
    let after_first = status_mb("VmRSS:");
    let mut times = Vec::new();
    for _ in 0..runs {
        let t0 = Instant::now();
        let again = stems_of(&mut core, &left, &right);
        times.push(t0.elapsed().as_secs_f64());
        assert_eq!(again.len(), first.len());
    }
    let after_runs = status_mb("VmRSS:");
    std::thread::sleep(Duration::from_secs(1));
    let idle = status_mb("VmRSS:");
    let diff = compare_stems(&first);
    let times = sorted(times);
    println!(
        "session memory [{options}]: load {load_ms:.0} ms, warm-up {warmup_ms:.0} ms, T median \
         {:.0} ms (min {:.0}, max {:.0}, {runs} runs); RSS base {base:.0} MB, +{:.0} loaded, \
         +{:.0} after first run, +{:.0} after runs, +{:.0} idle; peak {:.0} MB (+{:.0}); \
         max |stems - reference| {diff:?}",
        percentile(&times, 0.5) * 1e3,
        times[0] * 1e3,
        times[times.len() - 1] * 1e3,
        loaded - base,
        after_first - base,
        after_runs - base,
        idle - base,
        status_mb("VmHWM:"),
        status_mb("VmHWM:") - base,
    );
    drop(core);
    println!(
        "  after dropping the session: RSS +{:.0} MB",
        status_mb("VmRSS:") - base
    );
}

/// The app's memory with live stems on: an offline session that has separated one segment and
/// sits idle (`OPENMIXER_LIVE_MEM_OFFLINE=idle`, the default), was dropped after it (`released`,
/// as the stem service now does when its queue runs empty), keeps separating on its own thread
/// (`running`) or never existed (`none`), beside a live service with `OPENMIXER_LIVE_SOAK_DECKS`
/// decks (default 2) playing for `OPENMIXER_LIVE_MEM_SECONDS` (default 30), deck 0 jumping every
/// 10 s. Prints resident memory each phase, its median and maximum while playing, after 5 idle
/// seconds with the decks paused, and the high-water mark. One configuration per process.
#[test]
#[ignore = "real model: set OPENMIXER_HTDEMUCS_MODEL"]
fn app_memory_with_live_decks() {
    let _turn = turn();
    let Some((path, contract)) = model() else {
        return;
    };
    let decks = env_or("OPENMIXER_LIVE_SOAK_DECKS", 2_usize).max(1);
    let seconds = env_or("OPENMIXER_LIVE_MEM_SECONDS", 30.0_f64);
    let offline_mode =
        std::env::var("OPENMIXER_LIVE_MEM_OFFLINE").unwrap_or_else(|_| "idle".into());
    let options = ort_options(worker_threads());
    let dir = TempDir::new("om_stems_live_bench_memory");
    let track = long_track(&dir, &contract);
    let base = status_mb("VmRSS:");
    let stop_offline = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let offline = (offline_mode != "none").then(|| {
        let net = OrtInference::load_with(&path, contract.clone(), &options, Device::Cpu)
            .expect("offline session loads");
        let mut core = SegmentCore::new(net, contract.clone()).expect("segment core");
        let (left, right) = bench_signal(contract.segment_samples, contract.sample_rate);
        stems_of(&mut core, &left, &right);
        (core, left, right)
    });
    println!(
        "app memory [{options}], offline {offline_mode}: RSS base {base:.0} MB, +{:.0} with the \
         offline session after one segment",
        status_mb("VmRSS:") - base
    );
    // An idle offline session stays alive, as the app's offline separator does, until the end.
    let mut idle_offline = None;
    let offline_thread = match (offline, offline_mode.as_str()) {
        (Some((mut core, left, right)), "running") => {
            let stop = Arc::clone(&stop_offline);
            Some(std::thread::spawn(move || {
                let mut n = 0_u32;
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    stems_of(&mut core, &left, &right);
                    n += 1;
                }
                n
            }))
        }
        (_, "released") => None,
        (kept, _) => {
            idle_offline = kept.map(|(core, _, _)| core);
            None
        }
    };
    let service = start_service(&path, &contract);
    let mut live: Vec<LiveDeck> = (0..decks)
        .map(|_| LiveDeck::live(&track, &service))
        .collect();
    assert!(wait_until(LOAD_WAIT, DEFAULT_POLL, || service
        .stats()
        .separated
        >= decks as u64));
    println!(
        "  live service with {decks} decks, after their first segments: RSS +{:.0} MB",
        status_mb("VmRSS:") - base
    );
    for (i, d) in live.iter().enumerate() {
        d.deck.set_rate(1.0 + 0.04 * i as f64);
        d.deck.play();
    }
    let mut stage = Stage::new();
    let (mut samples, mut next_sample, mut jumps) = (Vec::new(), 1.0, 0_u32);
    let every = (10.0 * RATE / BLOCK as f64) as u64;
    while stage.start.elapsed().as_secs_f64() < seconds {
        if stage.blocks > 0 && stage.blocks.is_multiple_of(every) {
            jumps += 1;
            let target = body(live[0].window(), 1 + (jumps * 5) % 12);
            live[0].deck.seek(target);
        }
        tick_all(&mut stage, &mut live);
        if stage.start.elapsed().as_secs_f64() >= next_sample {
            samples.push(status_mb("VmRSS:") - base);
            next_sample += 1.0;
        }
    }
    let samples = sorted(samples);
    println!(
        "  playing {seconds:.0} s: RSS median +{:.0} MB, max +{:.0} MB; separated {}; {}",
        percentile(&samples, 0.5),
        samples.last().copied().unwrap_or(f64::NAN),
        service.stats().separated,
        stage.report()
    );
    stop_offline.store(true, std::sync::atomic::Ordering::Relaxed);
    if let Some(handle) = offline_thread {
        let n = handle.join().expect("offline thread");
        println!("  offline thread separated {n} segments meanwhile");
    }
    for d in &live {
        d.deck.pause();
    }
    std::thread::sleep(Duration::from_secs(5));
    println!(
        "  paused 5 s: RSS +{:.0} MB; peak {:.0} MB (+{:.0})",
        status_mb("VmRSS:") - base,
        status_mb("VmHWM:"),
        status_mb("VmHWM:") - base
    );
    drop(idle_offline);
}

/// Seconds until `done` holds, polled every millisecond.
fn time_until(done: impl Fn() -> bool) -> f64 {
    let started = Instant::now();
    assert!(wait_until(LOAD_WAIT, Duration::from_millis(1), done));
    started.elapsed().as_secs_f64()
}

/// Session lifetime with the real model: a service that can build its session again, asleep
/// after `OPENMIXER_LIVE_SLEEP_MS` (default 3,000) with nothing to separate. Prints how long a
/// registered deck waits for its first segment on a fresh service, for a segment after a seek
/// while awake and after a seek while asleep (the wake-up loads the session again), and resident
/// memory awake, asleep and woken.
#[test]
#[ignore = "real model: set OPENMIXER_HTDEMUCS_MODEL"]
fn sleep_and_wake_with_the_real_model() {
    let _turn = turn();
    let Some((path, contract)) = model() else {
        return;
    };
    let sleep_ms = env_or("OPENMIXER_LIVE_SLEEP_MS", 3_000_u64);
    let dir = TempDir::new("om_stems_live_bench_sleep");
    let track = long_track(&dir, &contract);
    let options = ort_options(worker_threads());
    let base = status_mb("VmRSS:");
    let (net_path, net_contract, net_options) = (path.clone(), contract.clone(), options.clone());
    let config = LiveStemConfig {
        sleep_after: Some(Duration::from_millis(sleep_ms)),
        ..LiveStemConfig::default()
    };
    let service = LiveStemService::start_on(
        Device::Cpu,
        move |d| OrtInference::load_with(&net_path, net_contract.clone(), &net_options, d),
        contract.clone(),
        config,
    );
    let ready = time_until(|| service.state() == LiveServiceState::Ready);
    let deck = service.register(&track).expect("register");
    let window = Arc::clone(&deck.window);
    let first = time_until(|| window.contains(0));
    time_until(|| (0..3).all(|c| window.contains(c)));
    let awake_mb = status_mb("VmRSS:") - base;
    window.publish_reposition(body(&window, 10), Direction::Forward);
    let seek_awake = time_until(|| window.contains(10));
    time_until(|| (10..13).all(|c| window.contains(c)));
    let fell_asleep = time_until(|| service.state() == LiveServiceState::Asleep);
    let asleep_mb = status_mb("VmRSS:") - base;
    window.publish_reposition(body(&window, 16), Direction::Forward);
    let seek_asleep = time_until(|| window.contains(16));
    println!(
        "sleep and wake [{options}], sleep after {sleep_ms} ms: service ready {:.2} s after start, \
         first segment {first:.2} s after registering; seek awake {seek_awake:.2} s, seek asleep \
         {seek_asleep:.2} s (asleep {fell_asleep:.1} s after the window filled); RSS +{awake_mb:.0} MB \
         awake, +{asleep_mb:.0} MB asleep, +{:.0} MB woken; {:?}",
        ready,
        status_mb("VmRSS:") - base,
        service.stats()
    );
}
