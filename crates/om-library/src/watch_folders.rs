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
use crate::ingest::{full_path, IngestSummary, Ingestor, ScanFailures};
use crate::library::Library;
use crate::metadata::MetadataReaderRegistry;
use crate::migrations::{core_migrations, Migration};
use notify::{EventKind, RecursiveMode, Watcher};
use om_core::sync::LockExt;
use std::collections::HashSet;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Component, Path, PathBuf};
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
/// Reports a watcher failure from the backend's thread.
pub type WatchErrorCallback = Arc<dyn Fn(&str) + Send + Sync>;

/// Filesystem-notification source for watched folders. The default is the OS watcher; tests inject
/// a fake to make debounce and watch/unwatch behaviour deterministic.
pub trait WatchBackend: Send + Sync {
    /// Starts delivering changes through `on_change` and failures through `on_error`. Called once
    /// before any `watch`; an asynchronous failure switches the folders back to polling.
    fn start(
        &self,
        on_change: WatchCallback,
        on_error: WatchErrorCallback,
    ) -> std::result::Result<(), String>;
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
    /// Quiet window after the last filesystem event before a scan starts.
    pub event_debounce_ms: i64,
    /// Extra files (and their SQLite sidecars) to ignore, such as a custom analysis cache path.
    pub ignore_paths: Vec<PathBuf>,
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
            ignore_paths: Vec::new(),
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
    /// Whether filesystem events are currently trusted; cleared on any watcher failure.
    events_active: AtomicBool,
    /// A watcher failure waiting to be reported on the scan thread.
    event_error: Mutex<Option<String>>,
    /// Monotonic clock shared with the event callback; tests inject a fake.
    clock: Clock,
    /// Quiet window for coalescing filesystem events.
    event_debounce_ms: i64,
}

impl Shared {
    fn fail_events(&self, message: String) {
        self.events_active.store(false, Ordering::SeqCst);
        let mut slot = self.event_error.lock_unpoisoned();
        if slot.is_none() {
            *slot = Some(message);
        }
        drop(slot);
        self.wake.notify_all();
    }

    fn take_event_error(&self) -> Option<String> {
        self.event_error.lock_unpoisoned().take()
    }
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
            events_active: AtomicBool::new(false),
            event_error: Mutex::new(None),
            clock,
            event_debounce_ms: options.event_debounce_ms.max(0),
        });
        let backend = if options.use_events {
            start_events(
                &control,
                &shared,
                library_path,
                &options.ignore_paths,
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
        self.shared.events_active.load(Ordering::SeqCst)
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
                backend.unwatch(&normalized);
                let message = format!(
                    "watch folders: could not watch {}: {error}",
                    normalized.display()
                );
                tracing::warn!(%error, folder = %normalized.display(), "could not watch folder; polling fallback remains");
                self.shared.fail_events(message);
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

/// Starts the event backend and watches the folders already persisted. A backend that cannot start,
/// or a persisted folder that cannot be watched, is logged and dropped; the scan thread keeps
/// polling on its interval.
fn start_events(
    control: &Library,
    shared: &Arc<Shared>,
    library_path: &str,
    ignore_paths: &[PathBuf],
    injected: Option<Arc<dyn WatchBackend>>,
) -> Option<Arc<dyn WatchBackend>> {
    let backend =
        injected.unwrap_or_else(|| Arc::new(OsWatchBackend::new(library_path, ignore_paths)) as _);
    let on_change = {
        let shared = Arc::clone(shared);
        Arc::new(move |_path: &Path| {
            let now = (shared.clock)();
            let mut state = shared.state.lock_unpoisoned();
            if state.stopping || !shared.events_active.load(Ordering::SeqCst) {
                return;
            }
            // Trailing quiet window: sustained writes keep moving the deadline and collapse into
            // one scan once the folder is quiet.
            let due = now.saturating_add(shared.event_debounce_ms);
            let changed = state.event_due_ms != Some(due);
            state.event_due_ms = Some(due);
            drop(state);
            if changed {
                shared.wake.notify_all();
            }
        }) as WatchCallback
    };
    let on_error = {
        let shared = Arc::clone(shared);
        Arc::new(move |message: &str| {
            tracing::warn!(%message, "watch folder events failed; using polling");
            shared.fail_events(format!(
                "watch folders: filesystem events failed: {message}"
            ));
        }) as WatchErrorCallback
    };
    shared.events_active.store(true, Ordering::SeqCst);
    if let Err(error) = backend.start(on_change, Arc::clone(&on_error)) {
        tracing::warn!(%error, "watch folder events unavailable; using polling");
        shared.fail_events(format!(
            "watch folders: filesystem events unavailable: {error}"
        ));
        backend.stop();
        return None;
    }
    if let Ok(folders) = control.watch_folders().list() {
        for folder in folders {
            if let Err(error) = backend.watch(Path::new(&folder)) {
                backend.unwatch(Path::new(&folder));
                tracing::warn!(%error, %folder, "could not watch folder; polling fallback remains");
                shared.fail_events(format!("watch folders: could not watch {folder}: {error}"));
                backend.stop();
                return None;
            }
        }
    }
    Some(backend)
}

/// The default [`WatchBackend`], backed by the OS (`notify::RecommendedWatcher`). Notify setup and
/// recursive watches run on a small worker thread, so control/UI calls only enqueue a command and
/// never walk the tree. Events are delivered from notify's thread; the callback only schedules
/// work. Reads/opens are ignored so scanning the folder does not feed back into more scans, as are
/// the library's own database/cache files and hidden/temporary names below watched roots.
struct OsWatchBackend {
    worker: Mutex<Option<OsWorker>>,
    ignored: Vec<PathBuf>,
    roots: Arc<Mutex<HashSet<PathBuf>>>,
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
    fn new(library_path: &str, extra_ignored: &[PathBuf]) -> Self {
        let mut bases = Vec::new();
        if !library_path.is_empty() && library_path != ":memory:" {
            bases.push(normalize_path(&full_path(Path::new(library_path))));
        }
        for path in extra_ignored {
            if !path.as_os_str().is_empty() && path != Path::new(":memory:") {
                bases.push(normalize_path(path));
            }
        }
        let mut ignored = Vec::new();
        for base in bases {
            let base_text = base.to_string_lossy().into_owned();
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
                ignored.push(normalize_path(Path::new(&format!("{base_text}{suffix}"))));
            }
        }
        Self {
            worker: Mutex::new(None),
            ignored,
            roots: Arc::new(Mutex::new(HashSet::new())),
        }
    }
}

impl WatchBackend for OsWatchBackend {
    fn start(
        &self,
        on_change: WatchCallback,
        on_error: WatchErrorCallback,
    ) -> std::result::Result<(), String> {
        let mut slot = self.worker.lock_unpoisoned();
        if slot.is_some() {
            return Ok(());
        }
        let ignored = self.ignored.clone();
        let roots = Arc::clone(&self.roots);
        let callback_error = Arc::clone(&on_error);
        let mut watcher = notify::recommended_watcher(
            move |result: notify::Result<notify::Event>| match result {
                Ok(event) => {
                    let changed = {
                        let roots = roots.lock_unpoisoned();
                        changed_event_paths(&event, &ignored, &roots)
                    };
                    for path in changed {
                        on_change(&path);
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, "watch folder event error");
                    callback_error(&error.to_string());
                }
            },
        )
        .map_err(|error| error.to_string())?;
        let (commands, incoming) = std::sync::mpsc::channel();
        let worker_roots = Arc::clone(&self.roots);
        let worker_error = Arc::clone(&on_error);
        let handle = std::thread::Builder::new()
            .name("om-watch-events".into())
            .spawn(move || {
                let mut watched: HashSet<PathBuf> = HashSet::new();
                while let Ok(command) = incoming.recv() {
                    match command {
                        OsCommand::Watch(folder) => {
                            let folder = normalize_path(&folder);
                            if watched.contains(&folder) {
                                continue;
                            }
                            match watcher.watch(&folder, RecursiveMode::Recursive) {
                                Ok(()) => {
                                    watched.insert(folder.clone());
                                    worker_roots.lock_unpoisoned().insert(folder);
                                }
                                Err(error) => {
                                    // A recursive watch may have added some subfolders before
                                    // failing; remove them before reporting the fallback.
                                    let _ = watcher.unwatch(&folder);
                                    watched.remove(&folder);
                                    worker_roots.lock_unpoisoned().remove(&folder);
                                    tracing::warn!(
                                        %error,
                                        folder = %folder.display(),
                                        "could not watch folder; polling fallback remains"
                                    );
                                    worker_error(&format!(
                                        "could not watch {}: {error}",
                                        folder.display()
                                    ));
                                    break;
                                }
                            }
                        }
                        OsCommand::Unwatch(folder) => {
                            let folder = normalize_path(&folder);
                            if watched.remove(&folder) {
                                let _ = watcher.unwatch(&folder);
                                worker_roots.lock_unpoisoned().remove(&folder);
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
        let folder = normalize_path(&full_path(folder));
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
        let folder = normalize_path(&full_path(folder));
        let slot = self.worker.lock_unpoisoned();
        if let Some(worker) = slot.as_ref() {
            let _ = worker.commands.send(OsCommand::Unwatch(folder));
        }
    }

    fn stop(&self) {
        let worker = self.worker.lock_unpoisoned().take();
        if let Some(worker) = worker {
            // Shutdown must not stall on a recursive watch/unwatch walking a large/network tree:
            // signal the worker and detach its join handle. It drops the watcher once the current
            // notify call returns.
            let _ = worker.commands.send(OsCommand::Stop);
            drop(worker.handle);
        }
    }
}

/// The event paths that should schedule a scan: read/open accesses are ignored, and each path goes
/// through [`ignored_path`].
fn changed_event_paths(
    event: &notify::Event,
    ignored: &[PathBuf],
    roots: &HashSet<PathBuf>,
) -> Vec<PathBuf> {
    // A scan opens and reads files; those accesses are not changes.
    if matches!(event.kind, EventKind::Access(_)) {
        return Vec::new();
    }
    event
        .paths
        .iter()
        .filter(|path| !ignored_path(path, ignored, roots))
        .cloned()
        .collect()
}

/// Canonical form of `path` where possible (resolving symlinks); for a deleted leaf, canonicalize
/// its parent and keep the file name. Falls back to the normalised absolute path.
fn normalize_path(path: &Path) -> PathBuf {
    if let Ok(canonical) = std::fs::canonicalize(path) {
        return canonical;
    }
    if let Some(parent) = path.parent() {
        if let Ok(canonical) = std::fs::canonicalize(parent) {
            if let Some(name) = path.file_name() {
                return canonical.join(name);
            }
        }
    }
    full_path(path)
}

fn same_path(a: &Path, b: &Path) -> bool {
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    {
        a.to_string_lossy()
            .eq_ignore_ascii_case(&b.to_string_lossy())
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        a == b
    }
}

/// Whether an event path should not trigger a rescan: the library's/cache's own files (and
/// sidecars), or hidden/temporary names inside a watched folder (not a hidden watched root itself).
fn ignored_path(path: &Path, ignored: &[PathBuf], roots: &HashSet<PathBuf>) -> bool {
    let normalized = normalize_path(path);
    if ignored
        .iter()
        .any(|blocked| same_path(&normalized, blocked))
    {
        return true;
    }
    if let Some(relative) = roots
        .iter()
        .find_map(|root| normalized.strip_prefix(root).ok())
    {
        return relative.components().any(|component| match component {
            Component::Normal(name) => name.to_str().is_some_and(temporary_name),
            _ => false,
        });
    }
    normalized
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(temporary_name)
}

fn temporary_name(name: &str) -> bool {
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
    // Lives as long as the thread: a new start reads every failed file once more.
    let failures = ScanFailures::default();

    let mut state = shared.state.lock_unpoisoned();
    while !state.stopping {
        if let Some(message) = shared.take_event_error() {
            drop(state);
            report_error(options.on_error.as_ref(), &message);
            state = shared.state.lock_unpoisoned();
            continue;
        }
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
            Some(library) => scan_all(library, readers, &failures, &shared.stop),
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
    failures: &ScanFailures,
    stop: &AtomicBool,
) -> IngestSummary {
    let mut total = IngestSummary::default();
    let Ok(folders) = library.watch_folders().list() else {
        return total;
    };
    let ingestor = Ingestor::new(library, readers).remembering(failures);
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
    use notify::event::{AccessKind, CreateKind};

    #[test]
    fn own_database_sidecars_and_temporary_files_are_ignored() {
        let ignored: Vec<PathBuf> = [
            "/lib/library.db",
            "/lib/library.db-wal",
            "/lib/library.db-shm",
            "/lib/library.db.analysis",
        ]
        .into_iter()
        .map(|path| normalize_path(Path::new(path)))
        .collect();
        let roots = HashSet::new();
        for path in [
            "/lib/library.db",
            "/lib/library.db-wal",
            "/lib/library.db-shm",
            "/lib/library.db.analysis",
        ] {
            let path = Path::new(path);
            assert!(
                ignored_path(path, &ignored, &roots),
                "{path:?} is our own file"
            );
        }
        for path in [".song.wav", "song.wav~", "download.part", "file.TMP"] {
            let path = Path::new("/music").join(path);
            assert!(
                ignored_path(&path, &ignored, &roots),
                "{path:?} is temporary"
            );
        }
        for path in ["/music/song.wav", "/music/already.mp3", "/lib/library.wav"] {
            assert!(
                !ignored_path(Path::new(path), &ignored, &roots),
                "{path} is music"
            );
        }
    }

    #[test]
    fn nested_hidden_and_temporary_names_below_a_root_are_ignored() {
        let roots: HashSet<PathBuf> = [PathBuf::from("/music")].into_iter().collect();
        for path in [
            "/music/.trash/song.wav",
            "/music/album/.song.wav",
            "/music/album/song.wav~",
            "/music/album/download.part",
        ] {
            assert!(
                ignored_path(Path::new(path), &[], &roots),
                "{path} is hidden/temporary inside the watched folder"
            );
        }
        for path in ["/music/song.wav", "/music/album/song.wav"] {
            assert!(!ignored_path(Path::new(path), &[], &roots), "{path}");
        }
        // A watched folder that is itself hidden is not ignored just for its root name.
        let hidden_root: HashSet<PathBuf> = [PathBuf::from("/home/.music")].into_iter().collect();
        assert!(!ignored_path(
            Path::new("/home/.music/song.wav"),
            &[],
            &hidden_root
        ));
    }

    #[test]
    fn custom_cache_paths_and_symlink_aliases_are_ignored() {
        let tmp = tempfile::tempdir().expect("temp");
        let real = tmp.path().join("real");
        std::fs::create_dir_all(&real).expect("dir");
        let db = real.join("library.db");
        let cache = real.join("analysis.db");
        std::fs::write(&db, b"db").expect("db");
        std::fs::write(&cache, b"cache").expect("cache");
        let backend =
            OsWatchBackend::new(db.to_string_lossy().as_ref(), std::slice::from_ref(&cache));
        let roots = backend.roots.lock_unpoisoned().clone();
        assert!(ignored_path(
            &real.join("library.db"),
            &backend.ignored,
            &roots
        ));
        assert!(ignored_path(
            &real.join("analysis.db-wal"),
            &backend.ignored,
            &roots
        ));
        assert!(!ignored_path(
            &real.join("song.wav"),
            &backend.ignored,
            &roots
        ));
        #[cfg(unix)]
        {
            let alias = tmp.path().join("alias");
            std::os::unix::fs::symlink(&real, &alias).expect("symlink");
            assert!(ignored_path(
                &alias.join("library.db"),
                &backend.ignored,
                &roots
            ));
            assert!(ignored_path(
                &alias.join("analysis.db-shm"),
                &backend.ignored,
                &roots
            ));
        }
    }

    #[test]
    fn event_filter_ignores_access_events_and_ignored_paths() {
        let ignored = vec![PathBuf::from("/music/library.db")];
        let roots: HashSet<PathBuf> = [PathBuf::from("/music")].into_iter().collect();
        let access = notify::Event {
            kind: EventKind::Access(AccessKind::Any),
            paths: vec![PathBuf::from("/music/song.wav")],
            attrs: Default::default(),
        };
        assert!(changed_event_paths(&access, &ignored, &roots).is_empty());

        let create = notify::Event {
            kind: EventKind::Create(CreateKind::File),
            paths: vec![
                PathBuf::from("/music/song.wav"),
                PathBuf::from("/music/library.db"),
                PathBuf::from("/music/.hidden.wav"),
                PathBuf::from("/music/temp.part"),
            ],
            attrs: Default::default(),
        };
        assert_eq!(
            changed_event_paths(&create, &ignored, &roots),
            vec![PathBuf::from("/music/song.wav")]
        );
    }
}
