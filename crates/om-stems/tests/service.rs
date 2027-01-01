//! Stem service with the mock separator: the end-to-end job (cache and library row), cancel leaves
//! no partial directory, a second submit is a cache hit, the licence gate refuses without network
//! I/O, a panicking separator fails only its job, and the cap and forget paths.
//! No audio is played; the fixture WAVs are written by these tests.

use om_analysis::AnalysisContext;
use om_core::jobs::{JobHandle, JobStatus};
use om_library::{core_migrations, Library, OpenMode, TrackRecord};
use om_stems::{
    Downloader, MockSeparator, ModelGate, ModelManifest, StemError, StemRequest, StemSeparator,
    StemService, StemServiceConfig, StemSink, StereoSource, WeightError, WeightManager,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tempfile::TempDir;

const WAIT: Duration = Duration::from_secs(60);

/// Writes a 16-bit stereo WAV of `frames` frames (a 440 Hz tone on the left, quieter on the right).
fn write_wav(path: &Path, rate: u32, frames: usize) {
    let data = frames * 4;
    let mut out = Vec::with_capacity(44 + data);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&((36 + data) as u32).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 4).to_le_bytes());
    out.extend_from_slice(&4u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data as u32).to_le_bytes());
    for i in 0..frames {
        let phase = i as f32 * 440.0 * std::f32::consts::TAU / rate as f32;
        let l = (phase.sin() * 0.5 * 32767.0) as i16;
        let r = (phase.sin() * 0.25 * 32767.0) as i16;
        out.extend_from_slice(&l.to_le_bytes());
        out.extend_from_slice(&r.to_le_bytes());
    }
    fs::write(path, out).expect("write wav");
}

struct Fixture {
    dir: TempDir,
    library: String,
    tracks: Vec<(i64, PathBuf, String)>,
}

/// A library with `n` tracks, each a real 0.2 s WAV at 44.1 kHz with a distinct content hash.
fn fixture(n: usize) -> Fixture {
    let dir = TempDir::new().expect("tempdir");
    let library = dir.path().join("library.db").to_str().unwrap().to_owned();
    let lib = Library::open(&library, OpenMode::ReadWrite, core_migrations()).expect("library");
    let mut tracks = Vec::new();
    for i in 0..n {
        let path = dir.path().join(format!("track{i}.wav"));
        write_wav(&path, 44_100, 8820);
        let hash = format!("{:064x}", i + 1);
        let id = lib
            .tracks()
            .insert(&TrackRecord {
                path: path.to_string_lossy().into_owned(),
                content_hash: hash.clone(),
                ..Default::default()
            })
            .expect("insert track");
        tracks.push((id, path, hash));
    }
    Fixture {
        dir,
        library,
        tracks,
    }
}

fn service(
    fx: &Fixture,
    separator: Arc<dyn StemSeparator>,
    cap: Option<u64>,
    gate: Option<ModelGate>,
) -> StemService {
    StemService::new(StemServiceConfig {
        separator,
        cache_root: fx.dir.path().join("stems"),
        library_path: fx.library.clone(),
        max_cache_bytes: cap,
        gate,
    })
    .expect("service")
}

fn request(fx: &Fixture, i: usize) -> StemRequest {
    let (track_id, path, hash) = &fx.tracks[i];
    StemRequest {
        track_id: *track_id,
        path: path.clone(),
        content_hash: hash.clone(),
    }
}

fn finish(handle: &JobHandle) -> JobStatus {
    assert!(handle.wait(WAIT), "job did not finish");
    handle.status()
}

fn dir_names(root: &Path) -> Vec<String> {
    fs::read_dir(root)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default()
}

/// Counts calls and delegates to the mock.
struct Counting {
    inner: MockSeparator,
    calls: Arc<AtomicUsize>,
}

impl StemSeparator for Counting {
    fn id(&self) -> &str {
        self.inner.id()
    }
    fn version(&self) -> i32 {
        self.inner.version()
    }
    fn native_rate(&self) -> f64 {
        self.inner.native_rate()
    }
    fn separate_to(
        &self,
        input: &mut dyn StereoSource,
        sink: &mut dyn StemSink,
        ctx: &dyn AnalysisContext,
    ) -> Result<(), StemError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.inner.separate_to(input, sink, ctx)
    }
}

/// Writes one chunk, reports it, then waits for the job to be cancelled before returning.
struct BlockUntilCancelled {
    started: Mutex<Sender<()>>,
}

impl StemSeparator for BlockUntilCancelled {
    fn id(&self) -> &str {
        "blocking"
    }
    fn version(&self) -> i32 {
        1
    }
    fn native_rate(&self) -> f64 {
        44_100.0
    }
    fn separate_to(
        &self,
        input: &mut dyn StereoSource,
        sink: &mut dyn StemSink,
        ctx: &dyn AnalysisContext,
    ) -> Result<(), StemError> {
        let mut l = vec![0.0f32; 1000];
        let mut r = vec![0.0f32; 1000];
        let n = input.read(&mut l, &mut r)?;
        for kind in om_stems::StemKind::ALL {
            sink.write(kind, &l[..n], &r[..n])?;
        }
        let _ = self.started.lock().unwrap().send(());
        while !ctx.is_cancelled() {
            std::thread::yield_now();
        }
        Err(StemError::Cancelled)
    }
}

/// Panics on the first call, then behaves like the mock.
struct PanicOnce {
    armed: AtomicBool,
    inner: MockSeparator,
}

impl StemSeparator for PanicOnce {
    fn id(&self) -> &str {
        self.inner.id()
    }
    fn version(&self) -> i32 {
        self.inner.version()
    }
    fn native_rate(&self) -> f64 {
        self.inner.native_rate()
    }
    fn separate_to(
        &self,
        input: &mut dyn StereoSource,
        sink: &mut dyn StemSink,
        ctx: &dyn AnalysisContext,
    ) -> Result<(), StemError> {
        if self.armed.swap(false, Ordering::SeqCst) {
            panic!("separator exploded");
        }
        self.inner.separate_to(input, sink, ctx)
    }
}

struct NoNetwork(Arc<AtomicUsize>);

impl Downloader for NoNetwork {
    fn download(
        &self,
        _url: &str,
        _destination: &Path,
        _max_bytes: u64,
        _on_progress: &mut dyn FnMut(f32) -> bool,
    ) -> Result<(), WeightError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("the licence gate must not reach the network");
    }
}

fn gate(folder: &Path, downloads: Arc<AtomicUsize>, accepted: bool, installed: bool) -> ModelGate {
    let manifest = ModelManifest::htdemucs(
        "https://example.invalid/htdemucs.onnx",
        &"ab".repeat(32),
        1234,
    );
    fs::create_dir_all(folder).unwrap();
    if installed {
        fs::write(folder.join(&manifest.id), b"model").unwrap();
        fs::write(
            folder.join(format!("{}.sha256", manifest.id)),
            &manifest.sha256,
        )
        .unwrap();
    }
    if accepted {
        let digest = {
            use sha2::{Digest, Sha256};
            Sha256::digest(manifest.license_text.as_bytes())
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        };
        fs::write(folder.join(format!("{}.license", manifest.id)), digest).unwrap();
    }
    let weights = WeightManager::new(folder.to_path_buf(), Box::new(NoNetwork(downloads)));
    ModelGate::new(manifest, weights)
}

#[test]
fn end_to_end_job_writes_the_cache_and_the_library_row() {
    let fx = fixture(1);
    let svc = service(&fx, Arc::new(MockSeparator::new()), None, None);
    let handle = svc.submit(request(&fx, 0));
    assert_eq!(
        finish(&handle),
        JobStatus::Done,
        "error: {}",
        handle.error()
    );
    assert_eq!(handle.progress(), 1.0);

    let key = svc.key_for(&fx.tracks[0].2);
    let entry = svc.cache().lookup(&key).expect("cache entry");
    assert_eq!(entry.meta.frames, 8820);
    assert_eq!(
        entry.meta.source_rate, 44_100.0,
        "stems at the track's rate"
    );

    let lib = Library::open(&fx.library, OpenMode::ReadOnly, core_migrations()).unwrap();
    let rows = lib.track_stems().for_track(fx.tracks[0].0).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].dir, entry.dir_name);
    assert_eq!(rows[0].bytes as u64, entry.meta.bytes);
}

#[test]
fn cancel_mid_way_leaves_no_partial_directory() {
    let fx = fixture(1);
    let (tx, rx) = channel();
    let svc = service(
        &fx,
        Arc::new(BlockUntilCancelled {
            started: Mutex::new(tx),
        }),
        None,
        None,
    );
    let handle = svc.submit(request(&fx, 0));
    rx.recv_timeout(WAIT).expect("separator started");
    handle.cancel();
    assert_eq!(finish(&handle), JobStatus::Cancelled);

    assert!(
        dir_names(&fx.dir.path().join("stems")).is_empty(),
        "no tmp or final dir"
    );
    assert!(svc.cache().entries().unwrap().is_empty());
    let lib = Library::open(&fx.library, OpenMode::ReadOnly, core_migrations()).unwrap();
    assert!(lib
        .track_stems()
        .for_track(fx.tracks[0].0)
        .unwrap()
        .is_empty());
}

#[test]
fn a_second_submit_is_a_cache_hit() {
    let fx = fixture(1);
    let calls = Arc::new(AtomicUsize::new(0));
    let svc = service(
        &fx,
        Arc::new(Counting {
            inner: MockSeparator::new(),
            calls: Arc::clone(&calls),
        }),
        None,
        None,
    );
    assert_eq!(finish(&svc.submit(request(&fx, 0))), JobStatus::Done);
    assert_eq!(finish(&svc.submit(request(&fx, 0))), JobStatus::Done);
    assert_eq!(calls.load(Ordering::SeqCst), 1, "the separator ran once");
    assert_eq!(svc.cache().entries().unwrap().len(), 1);
}

#[test]
fn a_missing_model_fails_before_any_work_and_without_network() {
    let fx = fixture(1);
    let downloads = Arc::new(AtomicUsize::new(0));
    let calls = Arc::new(AtomicUsize::new(0));
    let g = gate(
        &fx.dir.path().join("models"),
        Arc::clone(&downloads),
        false,
        false,
    );
    let svc = service(
        &fx,
        Arc::new(Counting {
            inner: MockSeparator::new(),
            calls: Arc::clone(&calls),
        }),
        None,
        Some(g),
    );
    let handle = svc.submit(request(&fx, 0));
    assert_eq!(finish(&handle), JobStatus::Failed);
    assert!(
        handle.error().contains("not installed"),
        "{}",
        handle.error()
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(downloads.load(Ordering::SeqCst), 0);
}

#[test]
fn an_unaccepted_licence_fails_without_network() {
    let fx = fixture(1);
    let downloads = Arc::new(AtomicUsize::new(0));
    let g = gate(
        &fx.dir.path().join("models"),
        Arc::clone(&downloads),
        false,
        true,
    );
    let svc = service(&fx, Arc::new(MockSeparator::new()), None, Some(g));
    let handle = svc.submit(request(&fx, 0));
    assert_eq!(finish(&handle), JobStatus::Failed);
    assert!(handle.error().contains("licence"), "{}", handle.error());
    assert_eq!(downloads.load(Ordering::SeqCst), 0);
}

#[test]
fn an_installed_model_with_accepted_licence_runs() {
    let fx = fixture(1);
    let downloads = Arc::new(AtomicUsize::new(0));
    let g = gate(
        &fx.dir.path().join("models"),
        Arc::clone(&downloads),
        true,
        true,
    );
    let svc = service(&fx, Arc::new(MockSeparator::new()), None, Some(g));
    assert_eq!(finish(&svc.submit(request(&fx, 0))), JobStatus::Done);
    assert_eq!(downloads.load(Ordering::SeqCst), 0);
}

#[test]
fn a_panicking_separator_fails_its_job_and_the_worker_survives() {
    let fx = fixture(2);
    let sep = Arc::new(PanicOnce {
        armed: AtomicBool::new(true),
        inner: MockSeparator::new(),
    });
    let svc = service(&fx, sep, None, None);
    let first = svc.submit(request(&fx, 0));
    assert_eq!(finish(&first), JobStatus::Failed);
    assert!(
        first.error().contains("separator exploded"),
        "{}",
        first.error()
    );
    assert!(
        dir_names(&fx.dir.path().join("stems")).is_empty(),
        "panic leaves no tmp dir"
    );

    let second = svc.submit(request(&fx, 1));
    assert_eq!(
        finish(&second),
        JobStatus::Done,
        "error: {}",
        second.error()
    );
}

#[test]
fn the_cap_evicts_the_least_recent_stems_and_their_rows() {
    let fx = fixture(2);
    let one_entry = {
        // Measure one entry with an uncapped run in a scratch service.
        let probe = service(&fx, Arc::new(MockSeparator::new()), None, None);
        assert_eq!(finish(&probe.submit(request(&fx, 0))), JobStatus::Done);
        probe.cache().total_bytes().unwrap()
    };
    let fx2 = Fixture {
        dir: TempDir::new().unwrap(),
        library: fx.library.clone(),
        tracks: fx.tracks.clone(),
    };
    let svc = service(
        &fx2,
        Arc::new(MockSeparator::new()),
        Some(one_entry + 1),
        None,
    );
    assert_eq!(finish(&svc.submit(request(&fx2, 0))), JobStatus::Done);
    assert_eq!(finish(&svc.submit(request(&fx2, 1))), JobStatus::Done);

    let entries = svc.cache().entries().unwrap();
    assert_eq!(entries.len(), 1, "the older entry was evicted");
    assert_eq!(entries[0].meta.key.content_hash, fx.tracks[1].2);
    let lib = Library::open(&fx.library, OpenMode::ReadOnly, core_migrations()).unwrap();
    assert!(lib
        .track_stems()
        .for_track(fx.tracks[0].0)
        .unwrap()
        .is_empty());
    assert_eq!(
        lib.track_stems().for_track(fx.tracks[1].0).unwrap().len(),
        1
    );
}

#[test]
fn forgetting_a_track_removes_its_directories_and_rows() {
    let fx = fixture(1);
    let svc = service(&fx, Arc::new(MockSeparator::new()), None, None);
    assert_eq!(finish(&svc.submit(request(&fx, 0))), JobStatus::Done);
    assert_eq!(svc.forget_track(fx.tracks[0].0).unwrap(), 1);
    assert!(svc.cache().entries().unwrap().is_empty());
    let lib = Library::open(&fx.library, OpenMode::ReadOnly, core_migrations()).unwrap();
    assert!(lib.track_stems().list_all_bytes().unwrap().is_empty());
}

#[test]
fn a_row_whose_directory_is_gone_is_reconciled_away() {
    let fx = fixture(1);
    let svc = service(&fx, Arc::new(MockSeparator::new()), None, None);
    assert_eq!(finish(&svc.submit(request(&fx, 0))), JobStatus::Done);
    let entry = svc.cache().entries().unwrap().remove(0);
    fs::remove_dir_all(&entry.path).unwrap();
    assert_eq!(svc.reconcile().unwrap(), 1);
    let lib = Library::open(&fx.library, OpenMode::ReadOnly, core_migrations()).unwrap();
    assert!(lib.track_stems().list_all_bytes().unwrap().is_empty());
}

#[test]
fn clear_cache_removes_every_stem_set_and_index_row() {
    let fx = fixture(2);
    let svc = service(&fx, Arc::new(MockSeparator::new()), None, None);
    assert_eq!(finish(&svc.submit(request(&fx, 0))), JobStatus::Done);
    assert_eq!(finish(&svc.submit(request(&fx, 1))), JobStatus::Done);
    assert!(svc.cache_bytes().expect("bytes") > 0);
    assert_eq!(svc.clear_cache().expect("clear"), 2);
    assert_eq!(svc.cache_bytes().expect("bytes"), 0);
    let library = Library::open(&fx.library, OpenMode::ReadOnly, core_migrations()).expect("lib");
    assert!(library
        .track_stems()
        .list_all_bytes()
        .expect("rows")
        .is_empty());
}

#[test]
fn forgetting_one_of_two_tracks_that_share_a_hash_keeps_the_shared_directory() {
    let fx = fixture(1);
    let svc = service(&fx, Arc::new(MockSeparator::new()), None, None);
    assert_eq!(finish(&svc.submit(request(&fx, 0))), JobStatus::Done);
    // A duplicate file: another track row with the same content hash and a path of its own.
    let dup_path = fx.dir.path().join("duplicate.wav");
    write_wav(&dup_path, 44_100, 8820);
    let lib = Library::open(&fx.library, OpenMode::ReadWrite, core_migrations()).unwrap();
    let dup_id = lib
        .tracks()
        .insert(&TrackRecord {
            path: dup_path.to_string_lossy().into_owned(),
            content_hash: fx.tracks[0].2.clone(),
            ..Default::default()
        })
        .unwrap();
    let dup = StemRequest {
        track_id: dup_id,
        path: dup_path,
        content_hash: fx.tracks[0].2.clone(),
    };
    assert_eq!(finish(&svc.submit(dup)), JobStatus::Done, "a cache hit");
    assert_eq!(svc.cache().entries().unwrap().len(), 1);

    assert_eq!(svc.forget_track(fx.tracks[0].0).unwrap(), 1);
    assert_eq!(
        svc.cache().entries().unwrap().len(),
        1,
        "the duplicate still uses the directory"
    );
    assert_eq!(lib.track_stems().for_track(dup_id).unwrap().len(), 1);

    assert_eq!(svc.forget_track(dup_id).unwrap(), 1);
    assert!(svc.cache().entries().unwrap().is_empty());
}

#[test]
fn startup_removes_committed_directories_no_row_references() {
    let fx = fixture(1);
    {
        let svc = service(&fx, Arc::new(MockSeparator::new()), None, None);
        assert_eq!(finish(&svc.submit(request(&fx, 0))), JobStatus::Done);
        // The row goes away without its directory (an index loss, or a removal done elsewhere).
        let lib = Library::open(&fx.library, OpenMode::ReadWrite, core_migrations()).unwrap();
        let rows = lib.track_stems().list_all_bytes().unwrap();
        for row in rows {
            lib.track_stems().delete_by_dir(&row.dir).unwrap();
        }
    }
    let svc = service(&fx, Arc::new(MockSeparator::new()), None, None);
    assert!(svc.cache().entries().unwrap().is_empty());
}

#[test]
fn the_model_loads_inside_the_first_job_not_when_the_service_is_created() {
    let fx = fixture(1);
    let loads = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&loads);
    let lazy = om_stems::LazySeparator::new(
        "lazy-test",
        1,
        44_100.0,
        Box::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
            // A slow load, as an ONNX session is.
            std::thread::sleep(Duration::from_millis(400));
            Ok(Arc::new(MockSeparator::new()) as Arc<dyn StemSeparator>)
        }),
    );
    let started = std::time::Instant::now();
    let svc = service(&fx, Arc::new(lazy), None, None);
    let first = svc.submit(request(&fx, 0));
    let second = svc.submit(request(&fx, 0));
    assert!(
        started.elapsed() < Duration::from_millis(300),
        "creating the service and submitting must not wait for the model"
    );
    assert!(!svc.model_loaded(), "nothing has loaded yet");
    assert_eq!(finish(&first), JobStatus::Done);
    assert_eq!(finish(&second), JobStatus::Done);
    assert!(svc.model_loaded());
    assert_eq!(
        loads.load(Ordering::SeqCst),
        1,
        "loaded once, by the first job"
    );
}

#[test]
fn the_model_is_released_when_the_last_job_is_final_and_loaded_again_by_the_next() {
    use om_testing::wait::{wait_until, DEFAULT_POLL};
    let fx = fixture(2);
    let model = Arc::new(MockSeparator::new());
    let (held, loads) = (Arc::clone(&model), Arc::new(AtomicUsize::new(0)));
    let counter = Arc::clone(&loads);
    let lazy = om_stems::LazySeparator::new(
        "lazy-release-test",
        1,
        44_100.0,
        Box::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
            Ok(Arc::clone(&held) as Arc<dyn StemSeparator>)
        }),
    );
    let svc = service(&fx, Arc::new(lazy), None, None);
    // The test and the factory hold the model; a loaded separator holds a third reference.
    let released = || wait_until(WAIT, DEFAULT_POLL, || Arc::strong_count(&model) == 2);
    for (i, want_loads) in [(0, 1), (1, 2)] {
        assert_eq!(finish(&svc.submit(request(&fx, i))), JobStatus::Done);
        assert!(released(), "job {i}: the model was not released");
        assert_eq!(loads.load(Ordering::SeqCst), want_loads, "job {i}");
        assert!(
            svc.model_loaded(),
            "a release keeps the model known to load"
        );
    }
}

#[test]
fn a_failed_model_load_is_tried_again_by_the_next_prepare() {
    use om_testing::wait::{wait_until, DEFAULT_POLL};
    let fx = fixture(1);
    let loads = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&loads);
    let lazy = om_stems::LazySeparator::new(
        "lazy-retry-test",
        1,
        44_100.0,
        Box::new(move || match counter.fetch_add(1, Ordering::SeqCst) {
            0 => Err(StemError::Inference("out of memory".into())),
            _ => Ok(Arc::new(MockSeparator::new()) as Arc<dyn StemSeparator>),
        }),
    );
    let svc = service(&fx, Arc::new(lazy), None, None);
    assert_eq!(finish(&svc.submit(request(&fx, 0))), JobStatus::Failed);
    // The release after the last job runs just after it is final.
    assert!(wait_until(WAIT, DEFAULT_POLL, || {
        finish(&svc.submit(request(&fx, 0))) == JobStatus::Done
    }));
    assert_eq!(loads.load(Ordering::SeqCst), 2);
}

/// The app's real path with the real model: install from a `file://` URL (size and SHA-256 checked,
/// licence accepted), load it through `OrtInference` with the manifest's contract, and separate a
/// 48 kHz track through `StemService` into the cache and the library.
/// Needs the exported graph: `OPENMIXER_HTDEMUCS_MODEL=htdemucs.onnx cargo test -p om-stems
/// --features onnx --test service -- --ignored --nocapture` (see `tools/export_htdemucs.py`).
#[cfg(feature = "onnx")]
#[test]
#[ignore = "needs the exported model: set OPENMIXER_HTDEMUCS_MODEL"]
fn real_model_installs_and_separates_through_the_service() {
    use om_analysis::NullAnalysisContext;
    use om_stems::{default_threads, Device, HtDemucsSeparator, OrtInference, UrlDownloader};
    use sha2::{Digest, Sha256};

    let Some(model) = std::env::var_os("OPENMIXER_HTDEMUCS_MODEL").map(PathBuf::from) else {
        eprintln!("OPENMIXER_HTDEMUCS_MODEL is not set; skipping");
        return;
    };
    let bytes = fs::read(&model).expect("read the model");
    let sha: String = Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let manifest = ModelManifest::htdemucs(
        &format!("file://{}", model.display()),
        &sha,
        bytes.len() as u64,
    );
    drop(bytes);

    let fx = fixture(1);
    let weights = WeightManager::new(
        fx.dir.path().join("models"),
        Box::new(UrlDownloader::default()),
    );
    let accept = |_: &ModelManifest| true;
    weights
        .ensure_available(&manifest, Some(&accept), &NullAnalysisContext)
        .expect("installs: size and SHA-256 verified");
    assert!(weights.is_installed(&manifest));

    let contract = manifest.contract_or_default();
    let inference = OrtInference::load(
        &weights.model_file(&manifest),
        contract.clone(),
        Some(default_threads()),
        Device::Cpu,
    )
    .expect("the installed graph satisfies the manifest contract");
    let separator = HtDemucsSeparator::new("htdemucs", 1, inference, contract).expect("separator");
    let svc = service(&fx, Arc::new(separator), None, None);

    // 20 s at 48 kHz: resampled to 44.1 kHz for the model and back, three overlapping segments.
    write_wav(&fx.tracks[0].1, 48_000, 48_000 * 20);
    let started = std::time::Instant::now();
    assert_eq!(finish(&svc.submit(request(&fx, 0))), JobStatus::Done);
    let wall = started.elapsed();
    let cpu_ticks = fs::read_to_string("/proc/self/stat")
        .ok()
        .and_then(|s| {
            let rest = s.rsplit_once(')')?.1.split_whitespace().collect::<Vec<_>>();
            Some(rest.get(11)?.parse::<u64>().ok()? + rest.get(12)?.parse::<u64>().ok()?)
        })
        .unwrap_or(0);
    eprintln!(
        "20 s of audio in {wall:?} wall, {:.1} s process CPU ({} threads)",
        cpu_ticks as f64 / 100.0,
        default_threads()
    );
    let entries = svc.cache().entries().expect("cache entries");
    assert_eq!(entries.len(), 1, "one stem set in the cache");
    let lib = Library::open(&fx.library, OpenMode::ReadOnly, core_migrations()).unwrap();
    assert_eq!(
        lib.track_stems().for_track(fx.tracks[0].0).unwrap().len(),
        1
    );
}
