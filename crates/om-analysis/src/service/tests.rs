//! Service cases on real threads (the cases are fast on short clips).

use super::*;
use crate::test_signals::{silence, TempFile, RATE};
use crate::{
    hash_file_content, AnalysisContext, Analyzer, AudioClip, FileClipSource, JobStatus,
    MemoryClipSource, PartialWaveform, SqliteResultCache, WaveformData, WaveformLevel,
    WaveformPoint, PARTIAL_WAVEFORM_VERSION,
};
use om_testing::wait::{wait_until, DEFAULT_POLL};
use om_testing::wav::write_float_wav;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(10);

/// Reports the clip length and counts how often it actually ran.
struct CountingAnalyzer {
    name: &'static str,
    calls: AtomicUsize,
}

impl CountingAnalyzer {
    fn new(name: &'static str) -> Arc<Self> {
        Arc::new(Self {
            name,
            calls: AtomicUsize::new(0),
        })
    }
}

impl Analyzer for CountingAnalyzer {
    fn id(&self) -> &str {
        self.name
    }

    fn version(&self) -> i32 {
        1
    }

    fn analyze(&self, clip: &AudioClip, context: &dyn AnalysisContext) -> Option<String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        context.set_progress(0.5);
        Some(clip.samples.len().to_string())
    }
}

/// Spins until cancelled, so tests control exactly when it ends.
#[derive(Default)]
struct BlockingAnalyzer {
    started: AtomicBool,
}

impl Analyzer for BlockingAnalyzer {
    fn id(&self) -> &str {
        "block"
    }

    fn version(&self) -> i32 {
        1
    }

    fn analyze(&self, _clip: &AudioClip, context: &dyn AnalysisContext) -> Option<String> {
        self.started.store(true, Ordering::SeqCst);
        while !context.is_cancelled() {
            std::thread::sleep(Duration::from_millis(1));
        }
        None
    }
}

struct FailingAnalyzer;

impl Analyzer for FailingAnalyzer {
    fn id(&self) -> &str {
        "fail"
    }

    fn version(&self) -> i32 {
        1
    }

    fn analyze(&self, _clip: &AudioClip, _context: &dyn AnalysisContext) -> Option<String> {
        None
    }
}

fn clip_source(seconds: f64) -> Option<Box<dyn ClipSource>> {
    Some(Box::new(MemoryClipSource::new(
        silence(seconds, RATE),
        "silence",
    )))
}

fn ids(names: &[&str]) -> Vec<String> {
    names.iter().map(|s| (*s).to_owned()).collect()
}

fn partial_waveform(revision: u64, points: usize) -> PartialWaveform {
    let base = WaveformLevel {
        samples_per_point: 128,
        points: vec![WaveformPoint::default(); points],
    };
    PartialWaveform {
        version: PARTIAL_WAVEFORM_VERSION,
        attempt: 0,
        revision,
        progress: 0.5,
        data: Arc::new(WaveformData::new(44_100.0, 128 * 8, base)),
    }
}

/// Publishes partial waveform snapshots, then waits until released or cancelled.
struct PausingWaveform {
    started: AtomicBool,
    release: AtomicBool,
    wants: AtomicBool,
}

impl Analyzer for PausingWaveform {
    fn id(&self) -> &str {
        "waveform"
    }

    fn version(&self) -> i32 {
        1
    }

    fn analyze(&self, _clip: &AudioClip, context: &dyn AnalysisContext) -> Option<String> {
        self.wants.store(context.wants_waveform(), Ordering::SeqCst);
        context.publish_waveform(partial_waveform(1, 2));
        context.publish_waveform(partial_waveform(2, 4));
        context.publish_waveform(partial_waveform(1, 8));
        self.started.store(true, Ordering::SeqCst);
        while !self.release.load(Ordering::SeqCst) && !context.is_cancelled() {
            std::thread::sleep(Duration::from_millis(1));
        }
        if context.is_cancelled() {
            return None;
        }
        Some(
            WaveformData::new(
                44_100.0,
                128 * 8,
                WaveformLevel {
                    samples_per_point: 128,
                    points: vec![WaveformPoint::default(); 8],
                },
            )
            .to_json(),
        )
    }
}

fn pausing_waveform() -> Arc<PausingWaveform> {
    Arc::new(PausingWaveform {
        started: AtomicBool::new(false),
        release: AtomicBool::new(false),
        wants: AtomicBool::new(false),
    })
}

/// Publishes a partial, then panics to prove the drop guard clears the slot and the worker lives.
struct PanicAfterPartial;

impl Analyzer for PanicAfterPartial {
    fn id(&self) -> &str {
        "waveform"
    }

    fn version(&self) -> i32 {
        1
    }

    fn analyze(&self, _clip: &AudioClip, context: &dyn AnalysisContext) -> Option<String> {
        context.publish_waveform(partial_waveform(1, 2));
        panic!("boom after partial");
    }
}

struct Fixture {
    registry: Arc<AnalyzerRegistry>,
    counting: Arc<CountingAnalyzer>,
    other: Arc<CountingAnalyzer>,
    blocking: Arc<BlockingAnalyzer>,
    cache: Arc<dyn ResultCache>,
}

impl Fixture {
    fn new() -> Self {
        let registry = AnalyzerRegistry::new();
        let counting = CountingAnalyzer::new("count");
        let other = CountingAnalyzer::new("other");
        let blocking = Arc::new(BlockingAnalyzer::default());
        registry.add(counting.clone()).expect("count");
        registry.add(other.clone()).expect("other");
        registry.add(blocking.clone()).expect("block");
        registry.add(Arc::new(FailingAnalyzer)).expect("fail");
        Self {
            registry: Arc::new(registry),
            counting,
            other,
            blocking,
            cache: Arc::new(SqliteResultCache::open(":memory:").expect("cache")),
        }
    }
}

/// Polls `flag` for up to the test timeout.
fn wait_flag(flag: &AtomicBool) {
    wait_until(WAIT, DEFAULT_POLL, || flag.load(Ordering::SeqCst));
}

#[test]
fn runs_analysers_and_reports_results() {
    let f = Fixture::new();
    let listener_calls = Arc::new(AtomicUsize::new(0));
    let service = AnalysisService::new(f.registry.clone(), Some(f.cache.clone()), 2);

    let counter = Arc::clone(&listener_calls);
    let job = service.submit(
        clip_source(0.1),
        ids(&["count", "other"]),
        Some(Box::new(move |_| {
            counter.fetch_add(1, Ordering::SeqCst);
        })),
    );
    assert!(job.wait_until_finished(WAIT));

    assert_eq!(job.status(), JobStatus::Done);
    assert_eq!(job.progress(), 1.0);
    let results = job.results();
    assert_eq!(results["count"], "4410");
    assert_eq!(results["other"], "4410");
    assert_eq!(job.content_hash().len(), 64);
    service.cancel_all();
    wait_until(WAIT, DEFAULT_POLL, || {
        listener_calls.load(Ordering::SeqCst) > 0
    });
    assert_eq!(listener_calls.load(Ordering::SeqCst), 1);
}

#[test]
fn partial_waveforms_are_live_bounded_and_never_cached_until_the_job_finishes() {
    let f = Fixture::new();
    let analyzer = pausing_waveform();
    f.registry.add(analyzer.clone()).expect("waveform");
    let service = AnalysisService::new(f.registry.clone(), Some(f.cache.clone()), 1);
    let job = service.submit_watched(clip_source(0.1), ids(&["waveform"]), None);
    wait_flag(&analyzer.started);
    assert!(analyzer.wants.load(Ordering::SeqCst));
    let partial = job.partial_waveform().expect("live partial");
    assert_eq!(partial.version, PARTIAL_WAVEFORM_VERSION);
    assert_eq!(partial.attempt, job.attempt());
    assert_eq!(
        partial.revision, 2,
        "a stale revision cannot replace the newer one"
    );
    assert_eq!(partial.coverage(), 0.5);
    let hash = job.content_hash();
    assert!(
        f.cache.find(&hash, "waveform", 1).is_none(),
        "an unfinished job never writes the cache"
    );
    assert_eq!(job.status(), JobStatus::Running);

    analyzer.release.store(true, Ordering::SeqCst);
    assert!(job.wait_until_finished(WAIT));
    assert_eq!(job.status(), JobStatus::Done);
    assert!(
        job.partial_waveform().is_none(),
        "finished jobs drop their partial"
    );
    let cached = f.cache.find(&hash, "waveform", 1).expect("cached result");
    let data = WaveformData::from_json(&cached).expect("full payload");
    assert_eq!(data.levels()[0].points.len(), 8);
    assert_eq!(data.num_samples(), 128 * 8);
}

#[test]
fn cancelling_a_job_clears_its_partial_and_leaves_the_cache_untouched() {
    let f = Fixture::new();
    let analyzer = pausing_waveform();
    f.registry.add(analyzer.clone()).expect("waveform");
    let service = AnalysisService::new(f.registry.clone(), Some(f.cache.clone()), 1);
    let job = service.submit_watched(clip_source(0.1), ids(&["waveform"]), None);
    wait_flag(&analyzer.started);
    assert!(job.partial_waveform().is_some());
    job.cancel();
    assert!(job.wait_until_finished(WAIT));
    assert_eq!(job.status(), JobStatus::Cancelled);
    assert!(job.partial_waveform().is_none());
    let hash = job.content_hash();
    assert!(f.cache.find(&hash, "waveform", 1).is_none());
}

#[test]
fn background_jobs_do_no_partial_waveform_work() {
    let f = Fixture::new();
    let analyzer = pausing_waveform();
    f.registry.add(analyzer.clone()).expect("waveform");
    let service = AnalysisService::new(f.registry.clone(), Some(f.cache.clone()), 1);
    let job = service.submit(clip_source(0.1), ids(&["waveform"]), None);
    wait_flag(&analyzer.started);
    assert!(
        !analyzer.wants.load(Ordering::SeqCst),
        "a library job refuses partial snapshots"
    );
    assert!(job.partial_waveform().is_none());
    analyzer.release.store(true, Ordering::SeqCst);
    assert!(job.wait_until_finished(WAIT));
    assert_eq!(job.status(), JobStatus::Done);
    assert!(job.partial_waveform().is_none());
}

#[test]
fn a_panic_after_a_partial_clears_it_and_leaves_the_cache_and_worker_alive() {
    let f = Fixture::new();
    f.registry
        .add(Arc::new(PanicAfterPartial))
        .expect("waveform");
    let service = AnalysisService::new(f.registry.clone(), Some(f.cache.clone()), 1);
    let job = service.submit_watched(clip_source(0.1), ids(&["waveform"]), None);
    assert!(job.wait_until_finished(WAIT));
    assert_eq!(job.status(), JobStatus::Failed);
    assert!(
        job.partial_waveform().is_none(),
        "the drop guard cleared it"
    );
    let hash = job.content_hash();
    assert!(f.cache.find(&hash, "waveform", 1).is_none());
    let survivor = service.submit(clip_source(0.1), ids(&["count"]), None);
    assert!(survivor.wait_until_finished(WAIT));
    assert_eq!(survivor.status(), JobStatus::Done);
    assert_eq!(survivor.results()["count"], "4410");
}

#[test]
fn a_second_job_for_same_content_is_served_from_cache() {
    let f = Fixture::new();
    let service = AnalysisService::new(f.registry.clone(), Some(f.cache.clone()), 1);

    let first = service.submit(clip_source(0.1), ids(&["count"]), None);
    assert!(first.wait_until_finished(WAIT));
    let second = service.submit(clip_source(0.1), ids(&["count", "other"]), None);
    assert!(second.wait_until_finished(WAIT));

    assert_eq!(f.counting.calls.load(Ordering::SeqCst), 1);
    assert_eq!(f.other.calls.load(Ordering::SeqCst), 1);
    assert_eq!(second.cached_ids(), ids(&["count"]));
    assert_eq!(second.results()["count"], "4410");
}

#[test]
fn works_without_cache() {
    let f = Fixture::new();
    let service = AnalysisService::new(f.registry.clone(), None, 1);
    let job = service.submit(clip_source(0.1), ids(&["count"]), None);
    assert!(job.wait_until_finished(WAIT));
    assert_eq!(job.status(), JobStatus::Done);
}

#[test]
fn cancel_stops_running_and_queued_jobs() {
    let f = Fixture::new();
    let service = AnalysisService::new(f.registry.clone(), Some(f.cache.clone()), 1);

    let running = service.submit(clip_source(0.1), ids(&["block"]), None);
    let queued = service.submit(clip_source(0.2), ids(&["count"]), None);
    wait_flag(&f.blocking.started);
    assert_eq!(service.queued_count(), 1);

    queued.cancel();
    running.cancel();
    assert!(running.wait_until_finished(WAIT));
    assert!(queued.wait_until_finished(WAIT));
    assert_eq!(running.status(), JobStatus::Cancelled);
    assert_eq!(queued.status(), JobStatus::Cancelled);
    assert_eq!(f.counting.calls.load(Ordering::SeqCst), 0);
    assert!(f.cache.find(&running.content_hash(), "block", 1).is_none());
}

#[test]
fn failures_are_reported() {
    let f = Fixture::new();
    let service = AnalysisService::new(f.registry.clone(), Some(f.cache.clone()), 1);

    let unknown = service.submit(clip_source(0.1), ids(&["nope"]), None);
    let failing = service.submit(clip_source(0.1), ids(&["fail"]), None);
    let unreadable = service.submit(
        Some(Box::new(FileClipSource::new("/nonexistent.wav"))),
        ids(&["count"]),
        None,
    );
    let null = service.submit(None, ids(&["count"]), None);

    for job in [&unknown, &failing, &unreadable, &null] {
        assert!(job.wait_until_finished(WAIT));
        assert_eq!(job.status(), JobStatus::Failed);
        assert!(!job.error().is_empty());
    }
}

#[test]
fn destructor_cancels_outstanding_jobs() {
    let f = Fixture::new();
    let (running, queued) = {
        let service = AnalysisService::new(f.registry.clone(), Some(f.cache.clone()), 1);
        let running = service.submit(clip_source(0.1), ids(&["block"]), None);
        let queued = service.submit(clip_source(0.1), ids(&["count"]), None);
        wait_flag(&f.blocking.started);
        (running, queued)
    };
    assert_eq!(running.status(), JobStatus::Cancelled);
    assert_eq!(queued.status(), JobStatus::Cancelled);
}

#[test]
fn analyses_wav_files_with_progress() {
    let f = Fixture::new();
    let temp = TempFile::new("wav");
    write_float_wav(temp.path(), 1, 44_100, &vec![0.0f32; 44_100]);

    let service = AnalysisService::new(f.registry.clone(), Some(f.cache.clone()), 1);
    let job = service.submit(
        Some(Box::new(FileClipSource::new(temp.path()))),
        ids(&["count"]),
        None,
    );
    assert!(job.wait_until_finished(WAIT));
    assert_eq!(job.results()["count"], "44100");
    assert_eq!(
        job.content_hash(),
        hash_file_content(temp.path()).expect("hashable")
    );
}

/// Panics inside the analysis, as a buggy third-party analyser might.
struct PanickingAnalyzer;

impl Analyzer for PanickingAnalyzer {
    fn id(&self) -> &str {
        "boom"
    }

    fn version(&self) -> i32 {
        1
    }

    fn analyze(&self, _clip: &AudioClip, _context: &dyn AnalysisContext) -> Option<String> {
        panic!("analyser exploded");
    }
}

#[test]
fn a_panicking_analyser_fails_its_job_and_the_single_worker_carries_on() {
    let registry = AnalyzerRegistry::new();
    registry.add(Arc::new(PanickingAnalyzer)).expect("boom");
    registry.add(CountingAnalyzer::new("count")).expect("count");
    let service = AnalysisService::new(Arc::new(registry), None, 1);

    let (tx, rx) = mpsc::channel();
    let listener: Listener = Box::new(move |job| {
        let _ = tx.send((job.status(), job.error()));
    });
    let first = service.submit(clip_source(0.1), ids(&["boom"]), Some(listener));
    assert!(first.wait_until_finished(WAIT), "the job must finish");
    assert_eq!(first.status(), JobStatus::Failed);
    assert!(
        first.error().contains("analyser exploded"),
        "{}",
        first.error()
    );
    let (status, error) = rx.recv_timeout(WAIT).expect("listener still fires");
    assert_eq!(status, JobStatus::Failed);
    assert!(error.contains("analyser exploded"));

    let second = service.submit(clip_source(0.1), ids(&["count"]), None);
    assert!(second.wait_until_finished(WAIT), "the worker must survive");
    assert_eq!(second.status(), JobStatus::Done);
}

#[test]
fn a_panicking_listener_does_not_stop_the_worker() {
    let registry = AnalyzerRegistry::new();
    registry.add(CountingAnalyzer::new("count")).expect("count");
    let service = AnalysisService::new(Arc::new(registry), None, 1);

    let panicking: Listener = Box::new(|_| panic!("listener exploded"));
    let first = service.submit(clip_source(0.1), ids(&["count"]), Some(panicking));
    assert!(first.wait_until_finished(WAIT));

    let (tx, rx) = mpsc::channel();
    let listener: Listener = Box::new(move |job| {
        let _ = tx.send(job.status());
    });
    let second = service.submit(clip_source(0.1), ids(&["count"]), Some(listener));
    assert!(second.wait_until_finished(WAIT));
    assert_eq!(
        rx.recv_timeout(WAIT).expect("second listener fires"),
        JobStatus::Done
    );
}

fn vocal_tone(seconds: f64, from: f64, to: f64) -> AudioClip {
    let rate = 44_100.0;
    let frames = (seconds * rate) as usize;
    let mut samples = vec![0.0f32; frames];
    let start = (from * rate) as usize;
    let end = ((to * rate) as usize).min(frames);
    for (i, sample) in samples.iter_mut().enumerate().take(end).skip(start) {
        let t = i as f64 / rate;
        let wave = (2.0 * std::f64::consts::PI * 440.0 * t).sin()
            + 0.5 * (2.0 * std::f64::consts::PI * 880.0 * t).sin();
        *sample = (0.35 * wave) as f32;
    }
    AudioClip::new(samples, rate)
}

#[test]
fn vocal_activity_prefers_a_stem_and_upgrades_a_cached_fallback() {
    use crate::{AnalysisInput, VocalActivityAnalyzer, VocalActivityResult, VocalActivitySource};

    let cache = Arc::new(SqliteResultCache::open(":memory:").expect("cache"));
    let registry = AnalyzerRegistry::new();
    registry
        .add(Arc::new(VocalActivityAnalyzer::default()))
        .expect("register");
    let service = AnalysisService::new(
        Arc::new(registry),
        Some(cache.clone() as Arc<dyn ResultCache>),
        1,
    );
    let mix = vocal_tone(2.0, 0.4, 1.6);
    let hash = crate::hash_clip(&mix);
    let stem = mix.clone();

    // No stem yet: the fallback is stored and marked.
    let first = service.submit(
        Some(Box::new(MemoryClipSource::new(mix.clone(), "mix"))),
        ids(&["vocal-activity"]),
        None,
    );
    assert!(first.wait_until_finished(WAIT));
    assert_eq!(first.status(), JobStatus::Done);
    let fallback = VocalActivityResult::from_json(&first.results()["vocal-activity"])
        .expect("fallback payload");
    assert_eq!(fallback.source, VocalActivitySource::FullMix);
    assert!(!fallback.regions.is_empty());
    assert_eq!(fallback.stem_id, None);
    assert!(first.cached_ids().is_empty());

    // Now the stem is on hand: the cached fallback is stale and gets replaced.
    let stem_id = format!("memory:{}", crate::hash_clip(&stem));
    let second = service.submit(
        Some(Box::new(
            MemoryClipSource::new(mix.clone(), "mix").with_vocal_stem(stem.clone()),
        )),
        ids(&["vocal-activity"]),
        None,
    );
    assert!(second.wait_until_finished(WAIT));
    assert_eq!(second.status(), JobStatus::Done);
    let upgraded =
        VocalActivityResult::from_json(&second.results()["vocal-activity"]).expect("stem payload");
    assert_eq!(upgraded.source, VocalActivitySource::SeparatedVocals);
    assert!(!upgraded.regions.is_empty());
    assert_eq!(upgraded.stem_id.as_deref(), Some(stem_id.as_str()));
    assert!(
        second.cached_ids().is_empty(),
        "the fallback entry was not served"
    );
    let stored = cache
        .find(
            &hash,
            "vocal-activity",
            crate::VOCAL_ACTIVITY_FORMAT_VERSION,
        )
        .expect("stored");
    assert_eq!(
        VocalActivityResult::from_json(&stored).map(|r| r.source),
        Some(VocalActivitySource::SeparatedVocals)
    );

    // Later runs without the stem keep the better stem result from the cache.
    let third = service.submit(
        Some(Box::new(MemoryClipSource::new(mix, "mix"))),
        ids(&["vocal-activity"]),
        None,
    );
    assert!(third.wait_until_finished(WAIT));
    assert_eq!(third.cached_ids(), vec!["vocal-activity".to_owned()]);
    assert_eq!(
        VocalActivityResult::from_json(&third.results()["vocal-activity"]).map(|r| r.source),
        Some(VocalActivitySource::SeparatedVocals)
    );

    // Direct analysis without the input type is the documented full-mix path.
    let short = vocal_tone(1.0, 0.2, 0.8);
    let direct = VocalActivityAnalyzer::default()
        .analyze(&short, &crate::NullAnalysisContext)
        .expect("direct");
    assert_eq!(
        VocalActivityResult::from_json(&direct).map(|r| r.source),
        Some(VocalActivitySource::FullMix)
    );
    let input = AnalysisInput {
        mix: &short,
        vocal_stem: None,
        vocal_stem_id: None,
    };
    assert!(VocalActivityAnalyzer::default()
        .analyze_with_input(&input, &crate::NullAnalysisContext)
        .is_some());
}

#[test]
fn vocal_activity_refreshes_for_a_new_stem_and_converges_after_a_bad_stem() {
    use crate::{VocalActivityAnalyzer, VocalActivityResult, VocalActivitySource};

    let cache = Arc::new(SqliteResultCache::open(":memory:").expect("cache"));
    let registry = AnalyzerRegistry::new();
    registry
        .add(Arc::new(VocalActivityAnalyzer::default()))
        .expect("register");
    let service = AnalysisService::new(
        Arc::new(registry),
        Some(cache.clone() as Arc<dyn ResultCache>),
        1,
    );
    let mix = vocal_tone(2.0, 0.4, 1.6);
    let stem = mix.clone();

    let first = service.submit(
        Some(Box::new(
            MemoryClipSource::new(mix.clone(), "mix").with_vocal_stem_id(stem.clone(), "sep-v1"),
        )),
        ids(&["vocal-activity"]),
        None,
    );
    assert!(first.wait_until_finished(WAIT));
    let one = VocalActivityResult::from_json(&first.results()["vocal-activity"]).expect("one");
    assert_eq!(one.source, VocalActivitySource::SeparatedVocals);
    assert_eq!(one.stem_id.as_deref(), Some("sep-v1"));

    // A newer separator's stem replaces the older stem result in the same cache row.
    let second = service.submit(
        Some(Box::new(
            MemoryClipSource::new(mix.clone(), "mix").with_vocal_stem_id(stem.clone(), "sep-v2"),
        )),
        ids(&["vocal-activity"]),
        None,
    );
    assert!(second.wait_until_finished(WAIT));
    assert!(second.cached_ids().is_empty());
    let two = VocalActivityResult::from_json(&second.results()["vocal-activity"]).expect("two");
    assert_eq!(two.source, VocalActivitySource::SeparatedVocals);
    assert_eq!(two.stem_id.as_deref(), Some("sep-v2"));

    // A misaligned stem is dropped by the runner; the fallback records the attempted id so the
    // same broken stem is not retried on every run.
    let bad_stem = AudioClip::new(stem.samples.clone(), 48_000.0);
    let third = service.submit(
        Some(Box::new(
            MemoryClipSource::new(mix.clone(), "mix")
                .with_vocal_stem_id(bad_stem.clone(), "sep-bad"),
        )),
        ids(&["vocal-activity"]),
        None,
    );
    assert!(third.wait_until_finished(WAIT));
    assert!(third.cached_ids().is_empty());
    let three = VocalActivityResult::from_json(&third.results()["vocal-activity"]).expect("three");
    assert_eq!(three.source, VocalActivitySource::FullMix);
    assert_eq!(three.stem_id.as_deref(), Some("sep-bad"));

    let fourth = service.submit(
        Some(Box::new(
            MemoryClipSource::new(mix, "mix").with_vocal_stem_id(bad_stem, "sep-bad"),
        )),
        ids(&["vocal-activity"]),
        None,
    );
    assert!(fourth.wait_until_finished(WAIT));
    assert_eq!(fourth.cached_ids(), vec!["vocal-activity".to_owned()]);
    let four = VocalActivityResult::from_json(&fourth.results()["vocal-activity"]).expect("four");
    assert_eq!(four.source, VocalActivitySource::FullMix);
}

struct OrderAnalyzer {
    name: &'static str,
    order: Arc<std::sync::Mutex<Vec<String>>>,
}

impl Analyzer for OrderAnalyzer {
    fn id(&self) -> &str {
        self.name
    }

    fn version(&self) -> i32 {
        1
    }

    fn analyze(&self, _clip: &AudioClip, _context: &dyn AnalysisContext) -> Option<String> {
        self.order.lock().expect("order").push(self.name.to_owned());
        Some("{}".to_owned())
    }
}

#[test]
fn watched_jobs_run_waveform_before_tempo_and_key() {
    let order = Arc::new(std::sync::Mutex::new(Vec::new()));
    let registry = AnalyzerRegistry::new();
    for name in ["bpm", "key", "waveform"] {
        registry
            .add(Arc::new(OrderAnalyzer {
                name,
                order: Arc::clone(&order),
            }))
            .expect("register");
    }
    let service = AnalysisService::new(Arc::new(registry), None, 1);
    let job = service.submit_watched(clip_source(0.1), ids(&["bpm", "key", "waveform"]), None);
    wait_until(WAIT, DEFAULT_POLL, || job.status() == JobStatus::Done);
    let order = order.lock().expect("order");
    assert_eq!(order.first().map(String::as_str), Some("waveform"));
    assert_eq!(order.len(), 3);
}
