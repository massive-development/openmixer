//! Keeps watched folders in step with the library: the folder list lives in the database, and a
//! background thread rescans every folder on an interval, on demand, or after an OS filesystem
//! event. Events are debounced and coalesced; polling stays as the fallback where events are
//! unavailable and as a slow reconciliation pass.
//!
//! The scan thread opens its own `Library` connection (WAL and the busy timeout let it run next to
//! the caller's). It can be paused while another thread holds a long write transaction. Add, remove
//! and list go through a second connection behind a mutex. Open the database read-write (migrated)
//! before any read-only open, and use a file-backed database: `:memory:` is private to one connection.

use crate::database::OpenMode;
use crate::error::{LibraryError, Result};
use crate::ingest::{full_path, IngestSummary, Ingestor};
use crate::library::Library;
use crate::metadata::MetadataReaderRegistry;
use crate::migrations::{core_migrations, Migration};
use notify::{EventKind, RecursiveMode, Watcher};
use om_core::sync::LockExt;
use std::collections::HashSet;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Monotonic milliseconds since an arbitrary start. Injected in tests.
pub type Clock = Arc<dyn Fn() -> i64 + Send + Sync>;
/// Called on the scan thread after each pass.
pub type ScanDoneCallback = Arc<dyn Fn(&IngestSummary) + Send + Sync>;
/// Called on the scan thread when a pass cannot run (for example, the database cannot be opened).
pub type ErrorCallback = Arc<dyn Fn(&str) + Send + Sync>;
/// Receives the path of a filesystem event that may need a rescan.
pub type WatchCallback = Arc<dyn Fn(&Path) + Send + Sync>;

/// Filesystem-notification source for watched folders. The default is the OS watcher; tests inject
/// a fake to make debounce and watch/unwatch behaviour deterministic.
pub trait WatchBackend: Send + Sync {
    /// Starts delivering changes through `on_change`. Called once before any `watch`.
    fn start(&self, on_change: WatchCallback) -> std::result::Result<(), String>;
    /// Starts watching `folder` recursively; adding a watched folder twice is a no-op.
    fn watch(&self, folder: &Path) -> std::result::Result<(), String>;
    /// Stops watching `folder`.
    fn unwatch(&self, folder: &Path);
    /// Releases the OS watcher and any callback it owns.
    fn stop(&self);
}

/// Scheduling and callbacks for a [`WatchFolders`].
#[derive(Clone)]
pub struct WatchFolderOptions {
    /// Time between automatic rescans.
    pub interval_ms: i64,
    /// How often the thread re-checks the clock.
    pub poll_ms: i64,
    /// Defaults to a monotonic system clock.
    pub clock: Option<Clock>,
    pub on_scan_done: Option<ScanDoneCallback>,
    /// Run a pass as soon as the thread starts.
    pub scan_on_start: bool,
    /// Must include later subsystems' migrations.
    pub migrations: Vec<Migration>,
    pub on_error: Option<ErrorCallback>,
    /// Use OS filesystem events when the backend starts; false keeps polling only.
    pub use_events: bool,
    /// Coalescing window in milliseconds for a burst of filesystem events.
    pub event_debounce_ms: i64,
    /// Event source override (tests); `None` uses the OS watcher when `use_events` is true.
    pub watch_backend: Option<Arc<dyn WatchBackend>>,
}

impl Default for WatchFolderOptions {
    fn default() -> Self {
        Self {
            interval_ms: 5 * 60 * 1000,
            poll_ms: 500,
            clock: None,
            on_scan_done: None,
            scan_on_start: true,
            migrations: core_migrations().to_vec(),
            on_error: None,
            use_events: true,
            event_debounce_ms: 300,
            watch_backend: None,
        }
    }
}

#[derive(Default)]
struct WakeState {
    triggered: bool,
    /// A pass is running.
    scanning: bool,
    /// No new pass starts until resumed; a queued trigger is preserved.
    paused: bool,
    stopping: bool,
    passes: usize,
    /// Clock deadline of a coalesced filesystem-event scan, if one is pending.
    event_due_ms: Option<i64>,
}

struct Shared {
    state: Mutex<WakeState>,
    wake: Condvar,
    done: Condvar,
    /// Set on drop; aborts a scan in progress between files.
    stop: AtomicBool,
    /// Rejects watched-folder edits while a bulk import holds the database write lock.
    writes_held: AtomicBool,
    /// Time between automatic rescans; the scan thread reads it on every poll.
    interval_ms: AtomicI64,
    /// Monotonic clock shared with the event callback; tests inject a fake.
    clock: Clock,
    /// Quiet window for coalescing filesystem events.
    event_debounce_ms: i64,
}

/// Persisted watched-folder list plus a background rescan thread.
pub struct WatchFolders {
    control: Mutex<Library>,
    shared: Arc<Shared>,
    worker: Option<JoinHandle<()>>,
    backend: Option<Arc<dyn WatchBackend>>,
}

impl WatchFolders {
    /// Opens (and migrates) the database at `library_path` and starts the scan thread.
    /// Fails when the database cannot be opened.
    pub fn create(
        library_path: &str,
        readers: MetadataReaderRegistry,
        options: WatchFolderOptions,
    ) -> Result<Self> {
        let control = Library::open(library_path, OpenMode::ReadWrite, &options.migrations)?;
        let clock = options
            .clock
            .clone()
            .unwrap_or_else(|| Arc::new(system_clock));
        let shared = Arc::new(Shared {
            state: Mutex::new(WakeState {
                triggered: options.scan_on_start,
                ..WakeState::default()
            }),
            wake: Condvar::new(),
            done: Condvar::new(),
            stop: AtomicBool::new(false),
            writes_held: AtomicBool::new(false),
            interval_ms: AtomicI64::new(options.interval_ms),
            clock,
            event_debounce_ms: options.event_debounce_ms.max(0),
        });
        let backend = if options.use_events {
            start_events(
                &control,
                &shared,
                library_path,
                options.watch_backend.clone(),
            )
        } else {
            None
        };
        let worker = {
            let shared = Arc::clone(&shared);
            let path = library_path.to_owned();
            std::thread::spawn(move || run(&shared, &path, &readers, &options))
        };
        Ok(Self {
            control: Mutex::new(control),
            shared,
            worker: Some(worker),
            backend,
        })
    }

    /// Whether filesystem events are active (false means polling only).
    pub fn events_active(&self) -> bool {
        self.backend.is_some()
    }

    /// Adds a folder and asks for a scan. Fails if `folder` is not a directory. Adding a folder
    /// twice is a no-op success.
    pub fn add(&self, folder: &Path) -> Result<()> {
        if self.shared.writes_held.load(Ordering::SeqCst) {
            return Err(LibraryError::Busy);
        }
        if !folder.is_dir() {
            return Err(LibraryError::Ingest(format!(
                "not a folder: {}",
                folder.display()
            )));
        }
        let normalized = full_path(folder);
        let control = self.lock_control();
        if self.shared.writes_held.load(Ordering::SeqCst) {
            return Err(LibraryError::Busy);
        }
        control.watch_folders().add(&normalized.to_string_lossy())?;
        drop(control);
        if let Some(backend) = &self.backend {
            if let Err(error) = backend.watch(&normalized) {
                tracing::warn!(
                    %error,
                    folder = %normalized.display(),
                    "could not watch folder; polling fallback remains"
                );
            }
        }
        self.trigger_scan();
        Ok(())
    }

    pub fn remove(&self, folder: &Path) -> Result<()> {
        if self.shared.writes_held.load(Ordering::SeqCst) {
            return Err(LibraryError::Busy);
        }
        let normalized = full_path(folder);
        let control = self.lock_control();
        if self.shared.writes_held.load(Ordering::SeqCst) {
            return Err(LibraryError::Busy);
        }
        control
            .watch_folders()
            .remove(&normalized.to_string_lossy())?;
        drop(control);
        if let Some(backend) = &self.backend {
            backend.unwatch(&normalized);
        }
        Ok(())
    }

    /// Watched folders in insertion order.
    pub fn list(&self) -> Result<Vec<String>> {
        self.lock_control().watch_folders().list()
    }

    /// Changes the time between automatic rescans. Takes effect at the scan thread's next poll,
    /// measured from the last pass.
    pub fn set_interval_ms(&self, interval_ms: i64) {
        self.shared.interval_ms.store(interval_ms, Ordering::SeqCst);
        self.shared.wake.notify_all();
    }

    /// Requests a pass now and returns immediately.
    pub fn trigger_scan(&self) {
        self.lock_state().triggered = true;
        self.shared.wake.notify_all();
    }

    /// Stops new passes from starting. A pass already running finishes normally.
    pub fn pause(&self) {
        self.lock_state().paused = true;
        self.shared.wake.notify_all();
    }

    /// Lets pending and interval-driven passes start again.
    pub fn resume(&self) {
        self.lock_state().paused = false;
        self.shared.wake.notify_all();
    }

    /// Whether a scan pass is executing, excluding a queued trigger.
    pub fn is_scan_running(&self) -> bool {
        self.lock_state().scanning
    }

    /// Prevents folder-list edits during a bulk write. Existing edits finish before this returns.
    pub fn hold_writes(&self) {
        let _control = self.lock_control();
        self.shared.writes_held.store(true, Ordering::SeqCst);
    }

    /// Allows folder-list edits after a bulk write has ended.
    pub fn release_writes(&self) {
        self.shared.writes_held.store(false, Ordering::SeqCst);
    }

    /// Whether a pass runs or is about to.
    pub fn is_scanning(&self) -> bool {
        let state = self.lock_state();
        state.triggered || state.scanning || state.event_due_ms.is_some()
    }

    /// Passes finished so far.
    pub fn scan_count(&self) -> usize {
        self.lock_state().passes
    }

    /// Blocks until at least `n` passes have finished (true) or `timeout` passes (false).
    pub fn wait_for_scans(&self, n: usize, timeout: Duration) -> bool {
        let state = self.lock_state();
        let (state, _) = self
            .shared
            .done
            .wait_timeout_while(state, timeout, |s| s.passes < n)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.passes >= n
    }

    /// Wakes the scan thread to re-read its clock (tests call this after advancing a fake clock).
    pub fn poke(&self) {
        self.shared.wake.notify_all();
    }

    fn lock_state(&self) -> MutexGuard<'_, WakeState> {
        self.shared.state.lock_unpoisoned()
    }

    fn lock_control(&self) -> MutexGuard<'_, Library> {
        self.control.lock_unpoisoned()
    }
}

impl Drop for WatchFolders {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        self.lock_state().stopping = true;
        self.shared.wake.notify_all();
        if let Some(backend) = self.backend.take() {
            backend.stop();
        }
        if let Some(handle) = self.worker.take() {
            // A panicked scan thread has nothing left to clean up here.
            let _ = handle.join();
        }
    }
}

/// Starts the event backend and watches the folders already persisted. A backend that cannot start
/// is logged and dropped; the scan thread keeps polling on its interval.
fn start_events(
    control: &Library,
    shared: &Arc<Shared>,
    library_path: &str,
    injected: Option<Arc<dyn WatchBackend>>,
) -> Option<Arc<dyn WatchBackend>> {
    let backend = injected.unwrap_or_else(|| Arc::new(OsWatchBackend::new(library_path)) as _);
    let on_change = {
        let shared = Arc::clone(shared);
        Arc::new(move |_path: &Path| {
            let now = (shared.clock)();
            let mut state = shared.state.lock_unpoisoned();
            if state.stopping || state.event_due_ms.is_some() {
                return;
            }
            state.event_due_ms = Some(now.saturating_add(shared.event_debounce_ms));
            drop(state);
            shared.wake.notify_all();
        }) as WatchCallback
    };
    if let Err(error) = backend.start(on_change) {
        tracing::warn!(%error, "watch folder events unavailable; using polling");
        backend.stop();
        return None;
    }
    if let Ok(folders) = control.watch_folders().list() {
        for folder in folders {
            if let Err(error) = backend.watch(Path::new(&folder)) {
                tracing::warn!(%error, %folder, "could not watch folder; polling fallback remains");
            }
        }
    }
    Some(backend)
}

/// The default [`WatchBackend`], backed by the OS (`notify::RecommendedWatcher`). Notify setup and
/// recursive watches run on a small worker thread, so control/UI calls only enqueue a command and
/// never walk the tree. Events are delivered from notify's thread; the callback only schedules
/// work. Reads/opens are ignored so scanning the folder does not feed back into more scans, as are
/// the library's own database and cache files and hidden/temporary files.
struct OsWatchBackend {
    worker: Mutex<Option<OsWorker>>,
    ignored: Vec<PathBuf>,
}

struct OsWorker {
    commands: std::sync::mpsc::Sender<OsCommand>,
    handle: Option<JoinHandle<()>>,
}

enum OsCommand {
    Watch(PathBuf),
    Unwatch(PathBuf),
    Stop,
}

impl OsWatchBackend {
    fn new(library_path: &str) -> Self {
        let mut ignored = Vec::new();
        if !library_path.is_empty() && library_path != ":memory:" {
            let db = full_path(Path::new(library_path));
            let base = db.to_string_lossy();
            for suffix in [
                "",
                "-wal",
                "-shm",
                "-journal",
                ".analysis",
                ".analysis-wal",
                ".analysis-shm",
                ".analysis-journal",
            ] {
                ignored.push(PathBuf::from(format!("{base}{suffix}")));
            }
        }
        Self {
            worker: Mutex::new(None),
            ignored,
        }
    }
}

impl WatchBackend for OsWatchBackend {
    fn start(&self, on_change: WatchCallback) -> std::result::Result<(), String> {
        let mut slot = self.worker.lock_unpoisoned();
        if slot.is_some() {
            return Ok(());
        }
        let ignored = self.ignored.clone();
        let mut watcher =
            notify::recommended_watcher(move |result: notify::Result<notify::Event>| {
                let Ok(event) = result else {
                    return;
                };
                // A scan opens and reads files; those accesses are not changes.
                if matches!(event.kind, EventKind::Access(_)) {
                    return;
                }
                for path in &event.paths {
                    if ignored_path(path, &ignored) {
                        continue;
                    }
                    on_change(path);
                }
            })
            .map_err(|error| error.to_string())?;
        let (commands, incoming) = std::sync::mpsc::channel();
        let handle = std::thread::Builder::new()
            .name("om-watch-events".into())
            .spawn(move || {
                let mut watched: HashSet<PathBuf> = HashSet::new();
                while let Ok(command) = incoming.recv() {
                    match command {
                        OsCommand::Watch(folder) => {
                            if watched.contains(&folder) {
                                continue;
                            }
                            match watcher.watch(&folder, RecursiveMode::Recursive) {
                                Ok(()) => {
                                    watched.insert(folder);
                                }
                                Err(error) => {
                                    tracing::warn!(
                                        %error,
                                        folder = %folder.display(),
                                        "could not watch folder; polling fallback remains"
                                    );
                                }
                            }
                        }
                        OsCommand::Unwatch(folder) => {
                            if watched.remove(&folder) {
                                let _ = watcher.unwatch(&folder);
                            }
                        }
                        OsCommand::Stop => break,
                    }
                }
            })
            .map_err(|error| error.to_string())?;
        *slot = Some(OsWorker {
            commands,
            handle: Some(handle),
        });
        Ok(())
    }

    fn watch(&self, folder: &Path) -> std::result::Result<(), String> {
        let folder = full_path(folder);
        let slot = self.worker.lock_unpoisoned();
        let Some(worker) = slot.as_ref() else {
            return Err("the filesystem watcher is not running".into());
        };
        worker
            .commands
            .send(OsCommand::Watch(folder))
            .map_err(|error| error.to_string())
    }

    fn unwatch(&self, folder: &Path) {
        let folder = full_path(folder);
        let slot = self.worker.lock_unpoisoned();
        if let Some(worker) = slot.as_ref() {
            let _ = worker.commands.send(OsCommand::Unwatch(folder));
        }
    }

    fn stop(&self) {
        let worker = self.worker.lock_unpoisoned().take();
        if let Some(mut worker) = worker {
            let _ = worker.commands.send(OsCommand::Stop);
            if let Some(handle) = worker.handle.take() {
                let _ = handle.join();
            }
        }
    }
}

/// Whether an event path should not trigger a rescan: the library's own files (and sidecars) or
/// hidden/temporary files an editor or download creates before moving the finished file in.
fn ignored_path(path: &Path, ignored: &[PathBuf]) -> bool {
    if ignored
        .iter()
        .any(|blocked| blocked == path || (path.is_relative() && full_path(path) == *blocked))
    {
        return true;
    }
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    if name.starts_with('.') || name.ends_with('~') {
        return true;
    }
    let lower = name.to_ascii_lowercase();
    [".tmp", ".temp", ".swp", ".swo", ".part", ".crdownload"]
        .iter()
        .any(|suffix| lower.ends_with(suffix))
}

/// Monotonic milliseconds from the first call.
fn system_clock() -> i64 {
    static START: OnceLock<Instant> = OnceLock::new();
    let start = START.get_or_init(Instant::now);
    i64::try_from(start.elapsed().as_millis()).unwrap_or(i64::MAX)
}

fn run(
    shared: &Shared,
    library_path: &str,
    readers: &MetadataReaderRegistry,
    options: &WatchFolderOptions,
) {
    let poll = Duration::from_millis(u64::try_from(options.poll_ms).unwrap_or(0).max(1));
    // why: opened lazily on this thread so the connection is only ever used here; retried each
    // pass if it failed
    let mut scan_library: Option<Library> = None;
    let mut last_scan = (shared.clock)();

    let mut state = shared.state.lock_unpoisoned();
    while !state.stopping {
        if state.paused {
            state = shared
                .wake
                .wait_timeout(state, poll)
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
            continue;
        }
        let now = (shared.clock)();
        let event_due = state.event_due_ms.is_some_and(|due| now >= due);
        if !state.triggered
            && !event_due
            && now - last_scan < shared.interval_ms.load(Ordering::SeqCst)
        {
            state = shared
                .wake
                .wait_timeout(state, poll)
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
            continue;
        }
        state.triggered = false;
        state.event_due_ms = None;
        state.scanning = true;
        last_scan = now;
        drop(state);

        if scan_library.is_none() {
            scan_library =
                open_scan_library(library_path, &options.migrations, options.on_error.as_ref());
        }
        // A panic in a reader or in the callbacks must not end the thread: the pass is counted as
        // failed, reported, and the next pass runs as usual.
        let scanned = panic::catch_unwind(AssertUnwindSafe(|| match &scan_library {
            Some(library) => scan_all(library, readers, &shared.stop),
            // surfaced to on_scan_done so callers can tell the pass did nothing
            None => IngestSummary {
                failed: 1,
                ..IngestSummary::default()
            },
        }));
        let summary = match scanned {
            Ok(summary) => summary,
            Err(payload) => {
                // the connection may be mid-transaction; reopen it on the next pass
                scan_library = None;
                report_error(
                    options.on_error.as_ref(),
                    &format!(
                        "watch folders: scan panicked: {}",
                        panic_message(payload.as_ref())
                    ),
                );
                IngestSummary {
                    failed: 1,
                    ..IngestSummary::default()
                }
            }
        };
        if let Some(callback) = &options.on_scan_done {
            let outcome = panic::catch_unwind(AssertUnwindSafe(|| callback(&summary)));
            if let Err(payload) = outcome {
                report_error(
                    options.on_error.as_ref(),
                    &format!(
                        "watch folders: callback panicked: {}",
                        panic_message(payload.as_ref())
                    ),
                );
            }
        }

        state = shared.state.lock_unpoisoned();
        state.scanning = false;
        state.passes += 1;
        shared.done.notify_all();
    }
}

/// Passes a message to the error callback. A callback that itself panics is ignored, so the scan
/// thread survives.
fn report_error(on_error: Option<&ErrorCallback>, message: &str) {
    if let Some(callback) = on_error {
        let _ = panic::catch_unwind(AssertUnwindSafe(|| callback(message)));
    }
}

fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown panic".to_owned())
}

fn open_scan_library(
    library_path: &str,
    migrations: &[Migration],
    on_error: Option<&ErrorCallback>,
) -> Option<Library> {
    match Library::open(library_path, OpenMode::ReadWrite, migrations) {
        Ok(library) => Some(library),
        Err(e) => {
            if let Some(callback) = on_error {
                callback(&format!("watch folders: cannot open library: {e}"));
            }
            None
        }
    }
}

/// One pass over every watched folder. A folder that is missing or unreadable is skipped; an
/// unreadable folder list is not an empty list, so the pass is retried next time.
fn scan_all(
    library: &Library,
    readers: &MetadataReaderRegistry,
    stop: &AtomicBool,
) -> IngestSummary {
    let mut total = IngestSummary::default();
    let Ok(folders) = library.watch_folders().list() else {
        return total;
    };
    let ingestor = Ingestor::new(library, readers);
    let should_stop = || stop.load(Ordering::SeqCst);
    for folder in folders {
        let mut one = IngestSummary::default();
        // A missing folder fails here and is skipped; nothing is flagged missing for it.
        let _ = ingestor.ingest_folder(Path::new(&folder), &mut one, &should_stop);
        total += one;
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_database_sidecars_and_temporary_files_are_ignored() {
        let ignored = vec![
            PathBuf::from("/lib/library.db"),
            PathBuf::from("/lib/library.db-wal"),
            PathBuf::from("/lib/library.db-shm"),
            PathBuf::from("/lib/library.db.analysis"),
        ];
        for path in [
            "/lib/library.db",
            "/lib/library.db-wal",
            "/lib/library.db-shm",
            "/lib/library.db.analysis",
        ] {
            let path = Path::new(path);
            assert!(ignored_path(path, &ignored), "{path:?} is our own file");
        }
        for path in [".song.wav", "song.wav~", "download.part", "file.TMP"] {
            let path = Path::new("/music").join(path);
            assert!(ignored_path(&path, &ignored), "{path:?} is temporary");
        }
        for path in ["/music/song.wav", "/music/already.mp3", "/lib/library.wav"] {
            assert!(!ignored_path(Path::new(path), &ignored), "{path} is music");
        }
    }
}
