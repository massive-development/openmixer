//! Persisted folder list and background rescans.

mod common;

use common::{write_wav, Tags, TempDir};
use om_library::{
    core_migrations, Database, IngestSummary, Library, LibraryError, MetadataReaderRegistry,
    Migration, OpenMode, WatchBackend, WatchCallback, WatchErrorCallback, WatchFolderOptions,
    WatchFolders,
};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(10);

struct Fixture {
    /// Owns the folder tree; dropping it deletes the fixtures.
    _tmp: TempDir,
    db_file: PathBuf,
    music: PathBuf,
    fake_now: Arc<AtomicI64>,
}

impl Fixture {
    fn new() -> Self {
        let tmp = TempDir::new().unwrap();
        let music = tmp.path().join("music");
        std::fs::create_dir_all(&music).unwrap();
        Self {
            db_file: tmp.path().join("library.db"),
            music,
            _tmp: tmp,
            fake_now: Arc::new(AtomicI64::new(0)),
        }
    }

    fn db(&self) -> String {
        self.db_file.to_string_lossy().into_owned()
    }

    fn clock(&self) -> om_library::Clock {
        let now = Arc::clone(&self.fake_now);
        Arc::new(move || now.load(Ordering::SeqCst))
    }

    fn options(&self, interval_ms: i64, scan_on_start: bool) -> WatchFolderOptions {
        WatchFolderOptions {
            interval_ms,
            poll_ms: 20,
            scan_on_start,
            use_events: false,
            clock: Some(self.clock()),
            ..WatchFolderOptions::default()
        }
    }

    fn make(&self, interval_ms: i64, scan_on_start: bool) -> WatchFolders {
        WatchFolders::create(
            &self.db(),
            MetadataReaderRegistry::with_defaults(),
            self.options(interval_ms, scan_on_start),
        )
        .expect("create watch folders")
    }

    fn event_options(
        &self,
        backend: Arc<dyn WatchBackend>,
        interval_ms: i64,
        debounce_ms: i64,
    ) -> WatchFolderOptions {
        WatchFolderOptions {
            interval_ms,
            poll_ms: 20,
            scan_on_start: false,
            clock: Some(self.clock()),
            use_events: true,
            event_debounce_ms: debounce_ms,
            watch_backend: Some(backend),
            ..WatchFolderOptions::default()
        }
    }

    fn track_count(&self) -> i64 {
        Library::open(&self.db(), OpenMode::ReadOnly, core_migrations())
            .unwrap()
            .tracks()
            .count()
            .unwrap()
    }
}

#[test]
fn folder_list_persists_across_instances() {
    let f = Fixture::new();
    {
        let w = f.make(1000, false);
        w.add(&f.music).unwrap();
        w.add(&f.music).unwrap();
        assert_eq!(w.list().unwrap().len(), 1);
    }
    let again = f.make(1000, false);
    let list = again.list().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0], f.music.to_string_lossy());
    again.remove(&f.music).unwrap();
    assert!(again.list().unwrap().is_empty());
}

#[test]
fn add_rejects_non_folder() {
    let f = Fixture::new();
    let w = f.make(1000, false);
    assert!(w.add(&f.music.join("missing")).is_err());
    assert!(w.list().unwrap().is_empty());
}

#[test]
fn a_paused_watcher_keeps_triggers_queued_until_resumed() {
    let f = Fixture::new();
    let w = f.make(1000, false);
    w.pause();
    w.trigger_scan();

    assert!(!w.is_scan_running());
    assert!(w.is_scanning());
    assert!(!w.wait_for_scans(1, Duration::from_millis(80)));

    w.resume();
    assert!(w.wait_for_scans(1, WAIT));
}

#[test]
fn watched_folder_edits_fail_fast_while_a_bulk_write_is_held() {
    let f = Fixture::new();
    let w = f.make(1000, false);
    w.hold_writes();

    assert!(matches!(w.add(&f.music), Err(LibraryError::Busy)));
    assert!(matches!(w.remove(&f.music), Err(LibraryError::Busy)));
    assert!(w.list().unwrap().is_empty());

    w.release_writes();
    w.add(&f.music).unwrap();
    assert_eq!(w.list().unwrap().len(), 1);
}

#[test]
fn adding_a_folder_triggers_a_scan_on_the_background_thread() {
    let f = Fixture::new();
    write_wav(&f.music.join("a.wav"), 0.5, &Tags::default(), 440.0);
    let w = f.make(1000, false);
    w.add(&f.music).unwrap();
    assert!(w.wait_for_scans(1, WAIT));
    assert_eq!(f.track_count(), 1);
}

#[test]
fn nothing_scans_until_the_fake_clock_reaches_the_interval() {
    let f = Fixture::new();
    let w = f.make(1000, false);
    w.add(&f.music).unwrap();
    assert!(w.wait_for_scans(1, WAIT)); // the add itself triggers one pass

    write_wav(&f.music.join("late.wav"), 0.5, &Tags::default(), 440.0);
    f.fake_now.store(999, Ordering::SeqCst);
    w.poke();
    std::thread::sleep(Duration::from_millis(150)); // several poll periods: still no pass
    assert_eq!(w.scan_count(), 1);
    assert_eq!(f.track_count(), 0);

    f.fake_now.store(1000, Ordering::SeqCst);
    w.poke();
    assert!(w.wait_for_scans(2, WAIT));
    assert_eq!(f.track_count(), 1);
}

#[test]
fn a_changed_interval_applies_to_the_running_thread() {
    let f = Fixture::new();
    let w = f.make(10_000, false);
    w.add(&f.music).unwrap();
    assert!(w.wait_for_scans(1, WAIT));

    f.fake_now.store(500, Ordering::SeqCst);
    w.poke();
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(w.scan_count(), 1); // 500 ms into a 10 s interval

    w.set_interval_ms(400);
    assert!(w.wait_for_scans(2, WAIT)); // 500 ms is now past the interval
}

#[test]
fn manual_trigger_scans_immediately_and_reports_summary() {
    let f = Fixture::new();
    let added = Arc::new(AtomicUsize::new(0));
    let mut options = f.options(1_000_000, false);
    let sink = Arc::clone(&added);
    options.on_scan_done = Some(Arc::new(move |s: &IngestSummary| {
        sink.fetch_add(s.added, Ordering::SeqCst);
    }));
    let w =
        WatchFolders::create(&f.db(), MetadataReaderRegistry::with_defaults(), options).unwrap();
    w.add(&f.music).unwrap();
    assert!(w.wait_for_scans(1, WAIT));

    write_wav(&f.music.join("b.wav"), 0.5, &Tags::default(), 440.0);
    w.trigger_scan();
    assert!(w.wait_for_scans(2, WAIT));
    assert_eq!(added.load(Ordering::SeqCst), 1);
}

#[test]
fn removed_folder_is_no_longer_scanned() {
    let f = Fixture::new();
    let w = f.make(1000, false);
    w.add(&f.music).unwrap();
    assert!(w.wait_for_scans(1, WAIT));
    w.remove(&f.music).unwrap();
    write_wav(&f.music.join("c.wav"), 0.5, &Tags::default(), 440.0);
    w.trigger_scan();
    assert!(w.wait_for_scans(2, WAIT));
    assert_eq!(f.track_count(), 0);
}

#[test]
fn deleted_file_becomes_missing_on_next_pass() {
    let f = Fixture::new();
    let file = write_wav(&f.music.join("d.wav"), 0.5, &Tags::default(), 440.0);
    let w = f.make(1000, false);
    w.add(&f.music).unwrap();
    assert!(w.wait_for_scans(1, WAIT));
    std::fs::remove_file(&file).unwrap();
    w.trigger_scan();
    assert!(w.wait_for_scans(2, WAIT));
    let lib = Library::open(&f.db(), OpenMode::ReadOnly, core_migrations()).unwrap();
    assert_eq!(lib.track_files().missing_count().unwrap(), 1);
}

#[test]
fn scan_on_start_runs_without_a_trigger() {
    let f = Fixture::new();
    {
        let w = f.make(1000, false);
        w.add(&f.music).unwrap();
        assert!(w.wait_for_scans(1, WAIT));
    }
    write_wav(&f.music.join("e.wav"), 0.5, &Tags::default(), 440.0);
    let w = f.make(1_000_000, true);
    assert!(w.wait_for_scans(1, WAIT));
    assert_eq!(f.track_count(), 1);
}

#[test]
fn destructor_stops_promptly_with_pending_work() {
    let f = Fixture::new();
    for i in 0..20 {
        write_wav(
            &f.music.join(format!("t{i}.wav")),
            0.2,
            &Tags::default(),
            200.0 + i as f32,
        );
    }
    let start = std::time::Instant::now();
    {
        let w = f.make(1000, false);
        w.add(&f.music).unwrap();
    }
    assert!(start.elapsed() < Duration::from_secs(5));
}

#[test]
fn scan_thread_uses_the_supplied_migration_list() {
    let f = Fixture::new();
    let mut migrations = core_migrations().to_vec();
    let last = migrations.last().unwrap().version;
    // a later subsystem's table
    migrations.push(Migration {
        version: last + 1,
        name: "extra",
        sql: "CREATE TABLE extra_table (id INTEGER PRIMARY KEY);",
        needs_fts5: false,
    });
    write_wav(&f.music.join("a.wav"), 0.5, &Tags::default(), 440.0);

    let failed = Arc::new(AtomicUsize::new(0));
    let mut options = f.options(1_000_000, false);
    options.migrations = migrations;
    let sink = Arc::clone(&failed);
    options.on_scan_done = Some(Arc::new(move |s: &IngestSummary| {
        sink.fetch_add(s.failed, Ordering::SeqCst);
    }));
    let w =
        WatchFolders::create(&f.db(), MetadataReaderRegistry::with_defaults(), options).unwrap();
    w.add(&f.music).unwrap();
    assert!(w.wait_for_scans(1, WAIT));
    assert_eq!(failed.load(Ordering::SeqCst), 0);
    assert_eq!(f.track_count(), 1);
}

#[test]
fn scan_thread_open_failure_is_reported() {
    let f = Fixture::new();
    let reported = Arc::new(Mutex::new(String::new()));
    let failed = Arc::new(AtomicUsize::new(0));
    let mut options = f.options(1_000_000, false);
    let sink = Arc::clone(&reported);
    options.on_error = Some(Arc::new(move |e: &str| {
        *sink.lock().unwrap() = e.to_owned();
    }));
    let count = Arc::clone(&failed);
    options.on_scan_done = Some(Arc::new(move |s: &IngestSummary| {
        count.fetch_add(s.failed, Ordering::SeqCst);
    }));
    let w =
        WatchFolders::create(&f.db(), MetadataReaderRegistry::with_defaults(), options).unwrap();

    {
        // a newer app migrated the file: the scan thread's open is now refused
        let db = Database::open(&f.db(), OpenMode::ReadWrite).unwrap();
        db.exec("INSERT INTO schema_version (version, name, applied_at) VALUES (99, 'future', 0);")
            .unwrap();
    }
    w.trigger_scan();
    assert!(w.wait_for_scans(1, WAIT));
    assert_eq!(failed.load(Ordering::SeqCst), 1);
    assert!(reported.lock().unwrap().contains("newer"));
}

/// A WAV reader that panics, as a broken decoder might. Registered after the defaults, so it wins
/// for `.wav`.
struct PanickingReader;

impl om_library::MetadataReader for PanickingReader {
    fn name(&self) -> &str {
        "panicking"
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["wav"]
    }

    fn read(
        &self,
        _path: &std::path::Path,
        _out: &mut om_library::TrackMetadata,
    ) -> om_library::Result<()> {
        panic!("decoder exploded");
    }
}

#[test]
fn a_panicking_scan_is_reported_and_later_rescans_still_run() {
    let f = Fixture::new();
    write_wav(&f.music.join("a.wav"), 0.5, &Tags::default(), 440.0);
    let mut readers = MetadataReaderRegistry::with_defaults();
    readers.add(PanickingReader);
    let errors = Arc::new(Mutex::new(Vec::<String>::new()));
    let sink = Arc::clone(&errors);
    let options = WatchFolderOptions {
        on_error: Some(Arc::new(move |message: &str| {
            sink.lock().unwrap().push(message.to_owned());
        })),
        ..f.options(1000, false)
    };
    let w = WatchFolders::create(&f.db(), readers, options).expect("create");
    w.add(&f.music).unwrap();
    assert!(
        w.wait_for_scans(1, WAIT),
        "the panicking pass still counts as finished"
    );
    assert!(
        errors
            .lock()
            .unwrap()
            .iter()
            .any(|m| m.contains("decoder exploded")),
        "the panic is reported: {:?}",
        errors.lock().unwrap()
    );

    w.trigger_scan();
    assert!(
        w.wait_for_scans(2, WAIT),
        "the scan thread keeps rescanning"
    );
}

#[derive(Default)]
struct FakeCalls {
    callback: Option<WatchCallback>,
    failure: Option<WatchErrorCallback>,
    fail_watch_error: Option<String>,
    watched: Vec<PathBuf>,
    unwatched: Vec<PathBuf>,
    stopped: bool,
}

struct FakeEvents {
    fail_start: bool,
    calls: Mutex<FakeCalls>,
}

impl FakeEvents {
    fn new(fail_start: bool) -> Arc<Self> {
        Arc::new(Self {
            fail_start,
            calls: Mutex::new(FakeCalls::default()),
        })
    }

    fn emit(&self, path: &Path) {
        let callback = self.calls.lock().unwrap().callback.clone();
        if let Some(callback) = callback {
            callback(path);
        }
    }

    fn fail_async(&self, message: &str) {
        let failure = self.calls.lock().unwrap().failure.clone();
        if let Some(failure) = failure {
            failure(message);
        }
    }

    fn fail_watch_with(&self, message: &str) {
        self.calls.lock().unwrap().fail_watch_error = Some(message.to_owned());
    }

    fn watched(&self) -> Vec<PathBuf> {
        self.calls.lock().unwrap().watched.clone()
    }

    fn unwatched(&self) -> Vec<PathBuf> {
        self.calls.lock().unwrap().unwatched.clone()
    }

    fn stopped(&self) -> bool {
        self.calls.lock().unwrap().stopped
    }
}

impl WatchBackend for FakeEvents {
    fn start(&self, on_change: WatchCallback, on_error: WatchErrorCallback) -> Result<(), String> {
        if self.fail_start {
            return Err("events unsupported".into());
        }
        let mut calls = self.calls.lock().unwrap();
        calls.callback = Some(on_change);
        calls.failure = Some(on_error);
        Ok(())
    }

    fn watch(&self, folder: &Path) -> Result<(), String> {
        let mut calls = self.calls.lock().unwrap();
        if let Some(error) = calls.fail_watch_error.clone() {
            return Err(error);
        }
        if !calls.watched.contains(&folder.to_path_buf()) {
            calls.watched.push(folder.to_path_buf());
        }
        Ok(())
    }

    fn unwatch(&self, folder: &Path) {
        let mut calls = self.calls.lock().unwrap();
        calls.watched.retain(|path| path != folder);
        calls.unwatched.push(folder.to_path_buf());
    }

    fn stop(&self) {
        self.calls.lock().unwrap().stopped = true;
    }
}

fn wait_for_error(errors: &Mutex<Vec<String>>) -> String {
    let deadline = std::time::Instant::now() + WAIT;
    loop {
        if let Some(first) = errors.lock().unwrap().first() {
            return first.clone();
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the error callback never ran"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn filesystem_events_use_a_trailing_quiet_window_and_coalesce() {
    let f = Fixture::new();
    let fake = FakeEvents::new(false);
    let options = f.event_options(Arc::clone(&fake) as Arc<dyn WatchBackend>, 1_000_000, 50);
    let w =
        WatchFolders::create(&f.db(), MetadataReaderRegistry::with_defaults(), options).unwrap();
    assert!(w.events_active());
    w.add(&f.music).unwrap();
    assert!(w.wait_for_scans(1, WAIT));
    assert_eq!(f.track_count(), 0);
    assert_eq!(fake.watched(), vec![f.music.clone()]);

    write_wav(&f.music.join("event.wav"), 0.5, &Tags::default(), 440.0);
    let changed = f.music.join("event.wav");
    fake.emit(&changed);
    // A second event moves the trailing quiet deadline from 50 to 90; the burst scans once.
    f.fake_now.store(40, Ordering::SeqCst);
    fake.emit(&changed);

    f.fake_now.store(50, Ordering::SeqCst);
    w.poke();
    std::thread::sleep(Duration::from_millis(90));
    assert_eq!(
        w.scan_count(),
        1,
        "the old deadline moved to the quiet window"
    );

    f.fake_now.store(89, Ordering::SeqCst);
    w.poke();
    std::thread::sleep(Duration::from_millis(80));
    assert_eq!(w.scan_count(), 1, "debounce has not elapsed");

    f.fake_now.store(90, Ordering::SeqCst);
    w.poke();
    assert!(w.wait_for_scans(2, WAIT));
    assert_eq!(w.scan_count(), 2, "the burst coalesced into one pass");
    assert_eq!(f.track_count(), 1);

    // A fresh event after the pass schedules another one.
    fake.emit(&changed);
    f.fake_now.store(140, Ordering::SeqCst);
    w.poke();
    assert!(w.wait_for_scans(3, WAIT));
    assert_eq!(w.scan_count(), 3);
}

#[test]
fn events_while_paused_and_held_run_after_resume_and_remove_unwatches() {
    let f = Fixture::new();
    let fake = FakeEvents::new(false);
    let options = f.event_options(Arc::clone(&fake) as Arc<dyn WatchBackend>, 1_000_000, 50);
    let w =
        WatchFolders::create(&f.db(), MetadataReaderRegistry::with_defaults(), options).unwrap();
    w.add(&f.music).unwrap();
    assert!(w.wait_for_scans(1, WAIT));

    // An import pauses the watcher and holds folder edits while it writes.
    w.pause();
    w.hold_writes();
    write_wav(&f.music.join("paused.wav"), 0.5, &Tags::default(), 440.0);
    fake.emit(&f.music.join("paused.wav"));
    f.fake_now.store(50, Ordering::SeqCst);
    w.poke();
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(w.scan_count(), 1, "paused keeps the pass queued");
    assert!(!w.is_scan_running());
    assert!(w.is_scanning());

    w.release_writes();
    w.resume();
    assert!(w.wait_for_scans(2, WAIT));
    assert_eq!(f.track_count(), 1);

    w.remove(&f.music).unwrap();
    assert_eq!(fake.unwatched(), vec![f.music.clone()]);
    assert!(w.list().unwrap().is_empty());
}

#[test]
fn a_failed_event_backend_falls_back_to_interval_polling() {
    let f = Fixture::new();
    let fake = FakeEvents::new(true);
    let errors = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&errors);
    let mut options = f.event_options(Arc::clone(&fake) as Arc<dyn WatchBackend>, 100, 10);
    options.on_error = Some(Arc::new(move |message| {
        sink.lock().unwrap().push(message.to_owned());
    }));
    let w =
        WatchFolders::create(&f.db(), MetadataReaderRegistry::with_defaults(), options).unwrap();
    assert!(!w.events_active(), "a failed backend leaves polling only");
    w.add(&f.music).unwrap();
    assert!(w.wait_for_scans(1, WAIT));
    assert!(wait_for_error(&errors).contains("events unsupported"));

    write_wav(&f.music.join("fallback.wav"), 0.5, &Tags::default(), 440.0);
    fake.emit(&f.music.join("fallback.wav"));
    f.fake_now.store(99, Ordering::SeqCst);
    w.poke();
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(w.scan_count(), 1, "no events reach the failed backend");

    f.fake_now.store(100, Ordering::SeqCst);
    w.poke();
    assert!(w.wait_for_scans(2, WAIT));
    assert_eq!(f.track_count(), 1);
}

#[test]
fn an_async_event_failure_switches_to_polling() {
    let f = Fixture::new();
    let fake = FakeEvents::new(false);
    let errors = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&errors);
    let mut options = f.event_options(Arc::clone(&fake) as Arc<dyn WatchBackend>, 100, 10);
    options.on_error = Some(Arc::new(move |message| {
        sink.lock().unwrap().push(message.to_owned());
    }));
    let w =
        WatchFolders::create(&f.db(), MetadataReaderRegistry::with_defaults(), options).unwrap();
    assert!(w.events_active());
    w.add(&f.music).unwrap();
    assert!(w.wait_for_scans(1, WAIT));

    fake.fail_async("inotify queue overflow");
    assert!(!w.events_active());
    assert!(wait_for_error(&errors).contains("inotify queue overflow"));

    write_wav(
        &f.music.join("after-failure.wav"),
        0.5,
        &Tags::default(),
        440.0,
    );
    fake.emit(&f.music.join("after-failure.wav"));
    f.fake_now.store(99, Ordering::SeqCst);
    w.poke();
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(w.scan_count(), 1, "failed events are ignored");

    f.fake_now.store(100, Ordering::SeqCst);
    w.poke();
    assert!(w.wait_for_scans(2, WAIT));
    assert_eq!(f.track_count(), 1);
}

#[test]
fn a_failed_folder_registration_cleans_up_and_falls_back_to_polling() {
    let f = Fixture::new();
    let fake = FakeEvents::new(false);
    let errors = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&errors);
    let mut options = f.event_options(Arc::clone(&fake) as Arc<dyn WatchBackend>, 100, 10);
    options.on_error = Some(Arc::new(move |message| {
        sink.lock().unwrap().push(message.to_owned());
    }));
    let w =
        WatchFolders::create(&f.db(), MetadataReaderRegistry::with_defaults(), options).unwrap();
    fake.fail_watch_with("too many watches");
    w.add(&f.music).unwrap();
    assert!(!w.events_active(), "registration failure disables events");
    assert_eq!(fake.unwatched(), vec![f.music.clone()]);
    assert!(wait_for_error(&errors).contains("too many watches"));
    assert!(w.wait_for_scans(1, WAIT));

    write_wav(&f.music.join("fallback.wav"), 0.5, &Tags::default(), 440.0);
    f.fake_now.store(100, Ordering::SeqCst);
    w.poke();
    assert!(w.wait_for_scans(2, WAIT));
    assert_eq!(f.track_count(), 1);
}

#[test]
fn persisted_folders_are_registered_at_startup_and_duplicates_are_no_ops() {
    let f = Fixture::new();
    {
        let w = f.make(1_000_000, false);
        w.add(&f.music).unwrap();
        assert!(w.wait_for_scans(1, WAIT));
    }
    let fake = FakeEvents::new(false);
    let options = f.event_options(Arc::clone(&fake) as Arc<dyn WatchBackend>, 1_000_000, 50);
    let w =
        WatchFolders::create(&f.db(), MetadataReaderRegistry::with_defaults(), options).unwrap();
    assert_eq!(fake.watched(), vec![f.music.clone()]);
    w.add(&f.music).unwrap();
    assert_eq!(
        fake.watched(),
        vec![f.music.clone()],
        "the fake enforces the duplicate-watch no-op contract"
    );
    assert!(w.wait_for_scans(1, WAIT));
}

#[test]
fn an_event_during_an_active_scan_queues_a_follow_up_pass() {
    let f = Fixture::new();
    write_wav(&f.music.join("first.wav"), 0.5, &Tags::default(), 440.0);
    let fake = FakeEvents::new(false);
    let mut options = f.event_options(Arc::clone(&fake) as Arc<dyn WatchBackend>, 1_000_000, 50);
    let fired = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let callback_fake = Arc::clone(&fake);
    let callback_now = Arc::clone(&f.fake_now);
    let callback_music = f.music.clone();
    let callback_fired = Arc::clone(&fired);
    options.on_scan_done = Some(Arc::new(move |_summary| {
        if callback_fired.swap(true, Ordering::SeqCst) {
            return;
        }
        write_wav(
            &callback_music.join("during.wav"),
            0.5,
            &Tags::default(),
            550.0,
        );
        callback_now.store(50, Ordering::SeqCst);
        callback_fake.emit(&callback_music.join("during.wav"));
        callback_now.store(100, Ordering::SeqCst);
    }));
    let w =
        WatchFolders::create(&f.db(), MetadataReaderRegistry::with_defaults(), options).unwrap();
    w.add(&f.music).unwrap();
    assert!(w.wait_for_scans(2, WAIT));
    assert_eq!(
        f.track_count(),
        2,
        "the pass after the event saw the new file"
    );
}

#[test]
fn dropping_the_watcher_stops_the_backend() {
    let f = Fixture::new();
    let fake = FakeEvents::new(false);
    let options = f.event_options(Arc::clone(&fake) as Arc<dyn WatchBackend>, 1_000_000, 50);
    {
        let _w = WatchFolders::create(&f.db(), MetadataReaderRegistry::with_defaults(), options)
            .unwrap();
    }
    assert!(fake.stopped());
}
