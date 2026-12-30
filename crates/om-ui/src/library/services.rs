//! Composition of the library subsystem for the app: the read-write `Library`, the search engine,
//! the analysis service with its result cache, the prep queue and the watch folders (their own scan
//! thread and connection). Nothing here knows about widgets; the browser, the track loader and the
//! settings page talk to it.
//!
//! Start-up order: library (writer, migrates) -> result cache -> analysis service -> prep queue ->
//! watch folders. Shutdown is the reverse, which the field order gives.
//!
//! Threading: the owner thread (the one that built the services) calls every method except the
//! watch-folder scan and the library import, which run on their own threads. Scan results and prep
//! events reach the owner through an outbox that [`LibraryServices::pump`] drains, so listeners and error callbacks always
//! run on the owner thread. Listeners get a channel
//! ([`LibraryServices::subscribe`]); dropping the receiver unsubscribes.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use om_analysis::{
    arrange, make_engine_grid, AnalysisService, Analyzer, AnalyzerRegistry, BeatGridModel,
    BpmResult, FileClipSource, ResultCache, SqliteResultCache, StructureResult,
    VocalActivityResult, VocalStemFile, WaveformData, LEGACY_FORMAT_VERSION,
    LEGACY_STRUCTURE_VERSION, SPECTRAL_FORMAT_VERSION,
};
use om_core::sync::LockExt;
use om_engine::grid::{BeatGrid, PhraseGrid};
use om_library::{
    core_migrations, Database, FileLock, ImportReport, IngestSummary, Ingestor, Library,
    LibraryError, LibraryImporterRegistry, MetadataReaderRegistry, OpenMode, PrepEntry,
    PrepOptions, PrepQueue, PrepStatus, SearchEngine, TrackRecord, WatchFolderOptions,
    WatchFolders,
};
use om_stems::{StemCache, StemKey};

use super::import_job::{ImportJob, ImportStatus, ImportStep};

/// Library path that runs without a file, watch folders or a cache file.
pub const MEMORY_PATH: &str = ":memory:";

/// Environment variable that overrides the default library location.
pub const LIBRARY_DB_ENV: &str = "OPENMIXER_LIBRARY_DB";

/// Receives an error message on the owner thread.
pub type ErrorHandler = Box<dyn Fn(&str)>;

/// Changes the owner thread reports to subscribers.
#[derive(Debug, Clone, PartialEq)]
pub enum LibraryEvent {
    /// Tracks or playlists changed (an import, a scan pass, a watch-folder edit).
    LibraryChanged,
    /// The prep queue changed a track's status or progress.
    PrepEntryChanged(PrepEntry),
    /// A track's saved cues or loops moved to a new beat grid; a deck holding it must reload them.
    CuesMoved(i64),
}

/// What the result cache already knows about a track. `analysed` once waveform and tempo are both
/// cached.
#[derive(Clone, Default)]
pub struct TrackAnalysis {
    pub waveform: Option<Arc<WaveformData>>,
    /// The cache holds a current-version waveform entry (even an empty one).
    pub waveform_cached: bool,
    /// 0..1 confidence of the grid; `None` for a stored (imported or user-corrected) grid.
    pub grid_confidence: Option<f64>,
    /// `None` when no pulse was found.
    pub grid: Option<Arc<dyn BeatGrid>>,
    /// Vocal-activity regions from the current analyser version, when cached.
    pub vocal_activity: Option<Arc<VocalActivityResult>>,
    pub analysed: bool,
}

/// Start-up configuration.
pub struct Options {
    /// `:memory:` runs without watch folders and without a cache file.
    pub db_path: String,
    /// Empty: `<db_path>.analysis`, or `:memory:` for an in-memory library.
    pub cache_path: String,
    pub watch_folders: bool,
    /// Use OS filesystem events for watch folders (polling remains the fallback/reconciliation).
    pub watch_events: bool,
    pub scan_on_start: bool,
    pub scan_interval_ms: i64,
    pub analysis_workers: usize,
    /// `None`: the built-in analysers (bpm, key, waveform, structure, vocal-activity).
    pub analyzers: Option<Arc<AnalyzerRegistry>>,
    /// Stem cache root for vocal-activity's vocal stem; `None` derives `<db folder>/stems` for a
    /// file library and disables cached stems for an in-memory one.
    pub stem_cache_root: Option<PathBuf>,
    /// Apply loudness auto gain as each deck channel's trim on track load.
    pub auto_gain: bool,
    /// Always called on the owner thread, from `pump` or the call that failed.
    pub on_error: Option<ErrorHandler>,
}

impl Options {
    /// Options for `db_path` with every default: watch folders on, scan on start, 5-minute rescans.
    pub fn for_path(db_path: impl Into<String>) -> Self {
        Self {
            db_path: db_path.into(),
            cache_path: String::new(),
            watch_folders: true,
            watch_events: true,
            scan_on_start: true,
            scan_interval_ms: 5 * 60 * 1000,
            analysis_workers: 2,
            analyzers: None,
            stem_cache_root: None,
            auto_gain: false,
            on_error: None,
        }
    }
}

/// The default library file: `OPENMIXER_LIBRARY_DB`, else `<user config>/OpenMixer/library.db`, the
/// folder the preferences use.
pub fn default_options() -> Options {
    let path = library_file_from(
        std::env::var_os(LIBRARY_DB_ENV).as_deref(),
        crate::preferences::data_dir(),
        dirs::data_dir().map(|d| d.join("OpenMixer")),
    );
    Options::for_path(path.to_string_lossy().into_owned())
}

/// Resolves the library file. `folder` is the current `<config>/OpenMixer`; `legacy_folder` is where
/// the first Rust build put it (`<data>/OpenMixer`). The legacy file is used only while no file
/// exists at `folder`, so an existing library is never left behind.
pub fn library_file_from(
    env: Option<&std::ffi::OsStr>,
    folder: PathBuf,
    legacy_folder: Option<PathBuf>,
) -> PathBuf {
    if let Some(custom) = env.filter(|v| !v.is_empty()) {
        return PathBuf::from(custom);
    }
    let current = folder.join("library.db");
    if !current.exists() {
        if let Some(legacy) = legacy_folder
            .map(|f| f.join("library.db"))
            .filter(|p| p.exists())
        {
            return legacy;
        }
    }
    current
}

/// Events waiting for the owner thread. Filled by the prep queue's observer and error handler,
/// which run on the owner thread too (inside `pump` or the queue's own calls).
#[derive(Default)]
struct Outbox {
    prep: Vec<PrepEntry>,
    errors: Vec<String>,
}

/// One lock covers a finished pass's count, summary and changed cover ids, so `pump` can never see
/// the new count without the artwork ids recorded with it.
#[derive(Default)]
struct ScanCompletion {
    count: usize,
    last: Option<IngestSummary>,
    artwork: Vec<i64>,
}

impl ScanCompletion {
    fn record(&mut self, summary: &IngestSummary) {
        self.last = Some(summary.clone());
        self.artwork.extend_from_slice(&summary.artwork_changed);
        self.count += 1;
    }

    /// Returns the new artwork ids when `seen` is behind `count` and writes are not held.
    fn take_new(&mut self, seen: &mut usize, held: bool) -> Option<Vec<i64>> {
        if held || self.count == *seen {
            return None;
        }
        *seen = self.count;
        Some(std::mem::take(&mut self.artwork))
    }
}

pub struct LibraryServices {
    db_path: String,
    on_error: Option<ErrorHandler>,
    outbox: Rc<RefCell<Outbox>>,
    /// Errors raised on the scan thread; moved to the outbox by `pump`.
    scan_errors: Arc<Mutex<Vec<String>>>,
    seen_scans: usize,
    scan_done: Arc<Mutex<ScanCompletion>>,
    /// Cover invalidations waiting for the window's artwork cache.
    pending_artwork: Vec<i64>,
    listeners: Vec<Sender<LibraryEvent>>,
    importers: Arc<LibraryImporterRegistry>,
    import: Option<ImportJob>,
    import_status: ImportStatus,
    watch_paused_for_import: bool,
    /// Tracks to analyse (and whether first) once an import stops writing.
    held_analysis: Vec<(i64, bool)>,
    /// Tracks whose vocal activity needs a focused refresh once an import stops writing.
    held_refresh: Vec<i64>,
    /// Apply auto gain trim to deck channels when tracks load.
    auto_gain: bool,
    /// Counts library-change notifications, so cached cue presentation also refreshes after a
    /// worker connection (import, scan) wrote the database.
    revision: u64,
    analyzers: Arc<AnalyzerRegistry>,
    cache: Option<Arc<dyn ResultCache>>,
    library: Arc<Library>,
    /// Where cached stems live, for vocal-activity's separated vocal stem.
    stem_root: Option<PathBuf>,
    prep: PrepQueue<Arc<Library>, Arc<AnalysisService>>,
    watch: Option<WatchFolders>,
    service: Arc<AnalysisService>,
    /// Why this is a temporary library, for the window to say so.
    notice: Option<String>,
    /// Keeps a second copy of the app off the library file while this one has it open.
    _lock: Option<FileLock>,
}

impl LibraryServices {
    /// Opens (and migrates) the library, then starts analysis and, for a file library, the watch
    /// folders. Fails with the reason when the library cannot be opened; a cache or watch-folder
    /// failure is reported through `on_error` and the services still start.
    pub fn create(mut options: Options) -> Result<Self, LibraryError> {
        let options_auto_gain = options.auto_gain;
        let in_memory = options.db_path == MEMORY_PATH;
        if !in_memory {
            if let Some(parent) = Path::new(&options.db_path).parent() {
                if !parent.as_os_str().is_empty() {
                    std::fs::create_dir_all(parent)?;
                }
            }
        }
        let lock = if in_memory {
            None
        } else {
            let held = FileLock::beside(Path::new(&options.db_path))?;
            Some(held.ok_or(LibraryError::Rejected(
                "another copy of OpenMixer is using this library",
            ))?)
        };
        let library = Library::open(&options.db_path, OpenMode::ReadWrite, core_migrations())?;
        // Shared only by handles on the owner thread; the connection is not Sync, and Rc would make
        // the services non-Send for no gain.
        #[allow(clippy::arc_with_non_send_sync)]
        let library = Arc::new(library);
        let on_error = options.on_error.take();
        let outbox = Rc::new(RefCell::new(Outbox::default()));

        let analyzers = options
            .analyzers
            .take()
            .unwrap_or_else(|| Arc::new(AnalyzerRegistry::builtin()));
        let cache_path = if !options.cache_path.is_empty() {
            options.cache_path.clone()
        } else if in_memory {
            MEMORY_PATH.to_owned()
        } else {
            format!("{}.analysis", options.db_path)
        };
        // A cache that cannot open is not fatal: tracks still load, they just never show cached
        // waveforms.
        let mut early_errors = Vec::new();
        let cache: Option<Arc<dyn ResultCache>> = match SqliteResultCache::open(&cache_path) {
            Ok(cache) => Some(Arc::new(cache)),
            Err(error) => {
                early_errors.push(format!("analysis cache unavailable: {error}"));
                None
            }
        };
        let service = Arc::new(AnalysisService::new(
            Arc::clone(&analyzers),
            cache.clone(),
            // One extra worker lets a watched deck's job start beside the background jobs.
            options.analysis_workers.max(1) + 1,
        ));

        let observer_outbox = Rc::clone(&outbox);
        let error_outbox = Rc::clone(&outbox);
        let stem_root = options
            .stem_cache_root
            .take()
            .or_else(|| derive_stem_root(&options.db_path, in_memory));
        let source_library = Arc::clone(&library);
        let source_stems = stem_root.clone();
        let prep = PrepQueue::new(
            Arc::clone(&library),
            Arc::clone(&service),
            PrepOptions {
                source_factory: Some(Box::new(move |track: &TrackRecord| {
                    let vocal_stem = source_stems.as_deref().and_then(|root| {
                        let hash = track_hash(track);
                        cached_vocal_stem(&source_library, track.id, &hash, root)
                            .map(|stem| VocalStemFile::new(stem.path, stem.dir_name))
                    });
                    Box::new(FileClipSource::with_vocal_stem(
                        PathBuf::from(&track.path),
                        vocal_stem,
                    ))
                })),
                observer: Some(Box::new(move |entry: &PrepEntry| {
                    observer_outbox.borrow_mut().prep.push(entry.clone());
                })),
                on_error: Some(Box::new(move |message: &str| {
                    error_outbox.borrow_mut().errors.push(message.to_owned());
                })),
                ..PrepOptions::default()
            },
        );

        let scan_done = Arc::new(Mutex::new(ScanCompletion::default()));
        let scan_errors = Arc::new(Mutex::new(Vec::new()));
        let ignored_paths = if !in_memory && cache_path != MEMORY_PATH {
            vec![PathBuf::from(&cache_path)]
        } else {
            Vec::new()
        };
        let mut watch = None;
        if options.watch_folders && !in_memory {
            let done = Arc::clone(&scan_done);
            let errors = Arc::clone(&scan_errors);
            let watch_options = WatchFolderOptions {
                interval_ms: options.scan_interval_ms,
                use_events: options.watch_events,
                ignore_paths: ignored_paths,
                scan_on_start: options.scan_on_start,
                on_scan_done: Some(Arc::new(move |summary| {
                    done.lock_unpoisoned().record(summary);
                })),
                on_error: Some(Arc::new(move |message: &str| {
                    if let Ok(mut list) = errors.lock() {
                        list.push(message.to_owned());
                    }
                })),
                ..WatchFolderOptions::default()
            };
            match WatchFolders::create(
                &options.db_path,
                MetadataReaderRegistry::with_defaults(),
                watch_options,
            ) {
                Ok(folders) => watch = Some(folders),
                Err(error) => early_errors.push(format!("watch folders unavailable: {error}")),
            }
        }

        let services = Self {
            db_path: options.db_path.clone(),
            on_error,
            outbox,
            scan_errors,
            seen_scans: 0,
            scan_done,
            pending_artwork: Vec::new(),
            listeners: Vec::new(),
            importers: Arc::new(LibraryImporterRegistry::with_defaults()),
            import: None,
            import_status: ImportStatus::Idle,
            watch_paused_for_import: false,
            held_analysis: Vec::new(),
            held_refresh: Vec::new(),
            auto_gain: options_auto_gain,
            revision: 0,
            analyzers,
            cache,
            library,
            stem_root,
            prep,
            watch,
            service,
            notice: None,
            _lock: lock,
        };
        for message in early_errors {
            services.report(&message);
        }
        Ok(services)
    }

    /// Like [`Self::create`], but a library that cannot be opened or written (loading writes to it
    /// too) is replaced by an empty one in memory, so decks still load. [`Self::notice`] then
    /// says why nothing is saved.
    pub fn create_or_temporary(options: Options) -> Result<Self, LibraryError> {
        if options.db_path == MEMORY_PATH {
            return Self::create(options);
        }
        let path = options.db_path.clone();
        let mut spare = Options::for_path(MEMORY_PATH);
        spare.analysis_workers = options.analysis_workers;
        let opened = Self::create(options).and_then(|services| {
            services.library.check_writable()?;
            Ok(services)
        });
        opened.or_else(|error| {
            let mut services = Self::create(spare)?;
            let notice =
                format!("Temporary library: nothing is saved. {path} could not be used: {error}");
            services.report(&notice);
            services.notice = Some(notice);
            Ok(services)
        })
    }

    /// Set when this library stands in for one that could not be used.
    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    /// Points a missing track at the file the user chose for it and reads the file again, so its
    /// tags and hash match. Fails, leaving the row as it was, when the file cannot be read.
    pub fn locate_track(&mut self, track_id: i64, path: &Path) -> Result<(), LibraryError> {
        let Some(track) = self.library.tracks().find_by_id(track_id)? else {
            return Err(LibraryError::NotFound("track no longer exists"));
        };
        if !path.is_file() {
            return Err(LibraryError::Rejected("choose an audio file that exists"));
        }
        let Some(text) = path.to_str() else {
            return Err(LibraryError::Rejected(
                "the file name is not valid UTF-8; rename the file",
            ));
        };
        if let Some(other) = self.library.tracks().find_by_path(text)? {
            if other.id != track_id {
                return Err(LibraryError::Rejected(
                    "another track already uses that file",
                ));
            }
        }
        self.library.tracks().set_path(track_id, text)?;
        let readers = MetadataReaderRegistry::with_defaults();
        match Ingestor::new(&self.library, &readers).ingest_one_with_artwork(path) {
            Ok((_, artwork)) => {
                if let Some(artwork) = artwork {
                    self.note_artwork_changed(artwork);
                }
                if let Err(error) = self.prep.enqueue_unanalysed() {
                    self.report(&format!("could not queue the track for analysis: {error}"));
                }
                self.notify_library_changed();
                Ok(())
            }
            Err(error) => {
                // Put the row back where it was so the user can pick another file.
                let _ = self.library.tracks().set_path(track_id, &track.path);
                Err(error)
            }
        }
    }

    /// Removes a track whose file is missing from the library (cues and playlist entries with it).
    /// Its missing flag stays as it was so the next scan still reports the gap.
    pub fn remove_track(&mut self, track_id: i64) -> Result<(), LibraryError> {
        let Some(track) = self.library.tracks().find_by_id(track_id)? else {
            return Err(LibraryError::NotFound("track no longer exists"));
        };
        if !self.library.track_files().is_missing(track_id)? {
            return Err(LibraryError::Rejected(
                "only a missing track can be removed here",
            ));
        }
        if Path::new(&track.path).exists() {
            return Err(LibraryError::Rejected("the file is still there"));
        }
        self.library.tracks().remove(track_id)?;
        self.notify_library_changed();
        Ok(())
    }

    /// A channel that receives every later event. Drop it to unsubscribe.
    pub fn subscribe(&mut self) -> Receiver<LibraryEvent> {
        let (tx, rx) = channel();
        self.listeners.push(tx);
        rx
    }

    /// Tells subscribers that tracks or playlists changed.
    pub fn notify_library_changed(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.broadcast(&LibraryEvent::LibraryChanged);
    }

    /// Counts library-change notifications; caches of library presentation refresh when it moves.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Whether loaded tracks get their stored loudness trim applied as channel trim.
    pub fn auto_gain(&self) -> bool {
        self.auto_gain
    }

    pub fn library(&self) -> &Library {
        &self.library
    }

    /// The library file's path (`:memory:` for an in-memory library), for workers that open their
    /// own read-only connection.
    pub fn db_path(&self) -> &str {
        &self.db_path
    }

    /// Whether this library runs from `:memory:`: no file behind it, so no second connection
    /// can run a background merge into it.
    pub fn is_in_memory(&self) -> bool {
        self.db_path == MEMORY_PATH
    }

    /// A search engine over this library, owning its own handle to the database.
    pub fn search(&self) -> SearchEngine<Arc<Database>> {
        SearchEngine::new(self.library.shared_database())
    }

    /// Shared handle to the library, for views that read rows after the call that made them.
    pub fn library_handle(&self) -> Arc<Library> {
        Arc::clone(&self.library)
    }

    pub fn prep_queue(&self) -> &PrepQueue<Arc<Library>, Arc<AnalysisService>> {
        &self.prep
    }

    pub fn prep_queue_mut(&mut self) -> &mut PrepQueue<Arc<Library>, Arc<AnalysisService>> {
        &mut self.prep
    }

    /// Queues `track_id` for analysis, before everything else when `urgent`. While an import writes,
    /// the track waits here and joins the queue afterwards.
    pub fn analyse(&mut self, track_id: i64, urgent: bool) -> Result<(), LibraryError> {
        if self.writes_held() {
            self.held_analysis.push((track_id, urgent));
            return Ok(());
        }
        self.prep.enqueue(track_id, urgent)
    }

    /// `None` for an in-memory library.
    pub fn watch_folders(&self) -> Option<&WatchFolders> {
        self.watch.as_ref()
    }

    /// What the last finished watch-folder scan found.
    pub fn last_scan(&self) -> Option<IngestSummary> {
        self.scan_done.lock_unpoisoned().last.clone()
    }

    /// Track ids whose cached cover art must be dropped because a rescan changed or removed it.
    /// The window drains this after `pump` and asks its artwork cache to reload them.
    pub fn take_artwork_invalidations(&mut self) -> Vec<i64> {
        std::mem::take(&mut self.pending_artwork)
    }

    /// A direct write (loading a file or seeding demo covers) changed `track_id`'s cover; queue
    /// the same invalidation a rescan would.
    pub fn note_artwork_changed(&mut self, track_id: i64) {
        if track_id > 0 && !self.pending_artwork.contains(&track_id) {
            self.pending_artwork.push(track_id);
        }
    }

    pub fn importers(&self) -> &LibraryImporterRegistry {
        &self.importers
    }

    pub fn analysis_service(&self) -> &AnalysisService {
        &self.service
    }

    /// What the cache holds for `track`, decoded for the deck: waveform, grid, vocal activity and
    /// whether waveform and grid are both present. A stored library grid (imported or corrected)
    /// wins over the analysed grid.
    pub fn analysis_for(&self, track: &TrackRecord) -> TrackAnalysis {
        let hash = track_hash(track);
        let wave = self.cached(&hash, "waveform");
        let bpm = self.cached(&hash, "bpm");
        let stored = stored_grid(track);
        let cached_bpm = bpm.as_deref().and_then(BpmResult::from_json);
        let current = wave.and_then(|json| WaveformData::from_json(&json));
        // Only a current-format waveform counts: a legacy silhouette is shown while it rebuilds.
        let wave_present = current.as_ref().is_some_and(WaveformData::is_valid);
        let mut out = TrackAnalysis {
            // A stored grid already answers the tempo question; waveform still has to exist,
            // so a missing waveform still queues analysis.
            analysed: wave_present && (stored.is_some() || cached_bpm.is_some()),
            waveform_cached: current.is_some(),
            ..TrackAnalysis::default()
        };
        let shown = current.or_else(|| self.legacy_silhouette(&hash));
        out.waveform = shown.filter(WaveformData::is_valid).map(Arc::new);
        if let Some(grid) = stored {
            out.grid = make_engine_grid(&grid);
        } else if let Some(result) = cached_bpm {
            if result.grid.is_valid() {
                out.grid_confidence = Some(result.confidence);
            }
            out.grid = make_engine_grid(&result.grid);
        }
        out.vocal_activity = self.vocal_activity_for(track).map(Arc::new);
        out
    }

    /// Vocal-activity regions for `track` from the current analyser version, if cached.
    pub fn vocal_activity_for(&self, track: &TrackRecord) -> Option<VocalActivityResult> {
        let json = self.cached_analysis(track, "vocal-activity")?;
        VocalActivityResult::from_json(&json)
    }

    /// True when `track` has no usable cached vocal-activity result yet, or when a valid cached
    /// stem differs from the one its result recorded (a new stem or separator). A fallback that
    /// already attempted the same valid stem is not outdated, and a result is never downgraded
    /// just because stems are missing.
    pub fn vocal_activity_outdated(&self, track: &TrackRecord) -> bool {
        if self.analyzers.find("vocal-activity").is_none() || self.cache.is_none() {
            return false;
        }
        let hash = track_hash(track);
        let Some(cached) = self
            .cached(&hash, "vocal-activity")
            .and_then(|json| VocalActivityResult::from_json(&json))
        else {
            // Tracks analysed before this analyser existed still need their full-mix baseline.
            return true;
        };
        let current = self.stem_root.as_deref().and_then(|root| {
            cached_vocal_stem(&self.library, track.id, &hash, root).map(|stem| stem.dir_name)
        });
        match current {
            None => false,
            Some(stem_id) => cached.stem_id.as_deref() != Some(stem_id.as_str()),
        }
    }

    /// Starts importing another program's library: an iTunes, Rekordbox, Traktor or VirtualDJ file,
    /// or a Serato or Engine DJ folder. [`Self::pump`] carries it on, [`Self::import_status`] says
    /// where it stands, and subscribers hear of the new tracks. Fails while another import runs.
    pub fn start_import(&mut self, path: PathBuf) -> Result<(), LibraryError> {
        if self.import.is_some() {
            return Err(LibraryError::Rejected("an import is already running"));
        }
        if self.is_in_memory() {
            // A library in memory has one connection, so a second thread could not write to it.
            let mut report = ImportReport::default();
            let result =
                om_library::import_library_file(&self.library, &self.importers, &path, &mut report);
            self.finish_import(result.map(|()| report));
            return Ok(());
        }
        let importers = Arc::clone(&self.importers);
        self.import = Some(ImportJob::start(self.db_path.clone(), importers, path)?);
        self.import_status = ImportStatus::Reading;
        Ok(())
    }

    pub fn import_status(&self) -> &ImportStatus {
        &self.import_status
    }

    /// Whether an import holds the write lock. The owner thread keeps back what it can write later
    /// (cue edits, plays, analysis); any other write fails at once with [`LibraryError::Busy`], so
    /// it never waits.
    pub fn writes_held(&self) -> bool {
        self.import.as_ref().is_some_and(ImportJob::is_writing)
    }

    fn step_import(&mut self) {
        let step = self.import.as_mut().and_then(ImportJob::poll);
        match step {
            None => {}
            Some(ImportStep::AskToWrite) => {
                if let Some(watch) = self.watch.as_ref() {
                    if !self.watch_paused_for_import {
                        watch.pause();
                        self.watch_paused_for_import = true;
                    }
                    if watch.is_scan_running() {
                        self.import_status = ImportStatus::WaitingForScan;
                        return;
                    }
                    watch.hold_writes();
                }
                // Before the leave, so no write of this thread can wait on the merge.
                if let Err(error) = self.library.database().set_busy_timeout(Duration::ZERO) {
                    self.import = None;
                    let release = self
                        .library
                        .database()
                        .set_busy_timeout(Database::BUSY_TIMEOUT);
                    self.report_failure("could not restore the write wait", release);
                    self.resume_watch_after_import();
                    self.finish_import(Err(error));
                    return;
                }
                if let Some(job) = self.import.as_mut() {
                    job.allow_writing();
                }
                self.import_status = ImportStatus::Writing;
            }
            Some(ImportStep::Finished(result)) => {
                self.import = None;
                let database = self.library.database();
                let release = database.set_busy_timeout(Database::BUSY_TIMEOUT);
                self.report_failure("could not restore the write wait", release);
                self.resume_watch_after_import();
                self.finish_import(result);
            }
        }
    }

    fn resume_watch_after_import(&mut self) {
        if self.watch_paused_for_import {
            if let Some(watch) = self.watch.as_ref() {
                watch.release_writes();
                watch.resume();
            }
            self.watch_paused_for_import = false;
        }
    }

    fn finish_import(&mut self, result: Result<ImportReport, LibraryError>) {
        self.import_status = match result {
            Ok(report) => {
                // Imported grid tracks need waveform analysis even though their grid supplied BPM.
                if let Err(error) = self.prep.enqueue_unanalysed() {
                    self.report(&format!("could not queue new tracks for analysis: {error}"));
                }
                self.notify_library_changed();
                ImportStatus::Done(report)
            }
            Err(error) => ImportStatus::Failed(error.to_string()),
        };
    }

    /// Queues a focused vocal-activity refresh for `track_id` when its cached result is stale
    /// (for example after a stem job cached a vocal stem). Only the `vocal-activity` analyser
    /// runs; an up-to-date result queues nothing, so repeated calls converge without looping.
    /// Returns whether a refresh was queued.
    pub fn refresh_vocal_activity(&mut self, track_id: i64) -> Result<bool, LibraryError> {
        if self.writes_held() {
            if !self.held_refresh.contains(&track_id) {
                self.held_refresh.push(track_id);
            }
            return Ok(false);
        }
        let Some(track) = self.library.tracks().find_by_id(track_id)? else {
            return Ok(false);
        };
        if !self.vocal_activity_outdated(&track) {
            return Ok(false);
        }
        self.prep
            .enqueue_analyzers(track_id, vec!["vocal-activity".to_owned()], true)?;
        Ok(true)
    }

    /// Queues the tracks [`Self::analyse`] kept back.
    fn queue_held_analysis(&mut self) {
        for (track_id, urgent) in std::mem::take(&mut self.held_analysis) {
            let queued = self.prep.enqueue(track_id, urgent);
            self.report_failure("could not queue a track for analysis", queued);
        }
        for track_id in std::mem::take(&mut self.held_refresh) {
            if let Err(error) = self.refresh_vocal_activity(track_id) {
                self.report(&format!(
                    "could not queue a vocal-activity refresh: {error}"
                ));
            }
        }
    }

    fn report_failure(&self, what: &str, result: Result<(), LibraryError>) {
        if let Err(error) = result {
            self.report(&format!("{what}: {error}"));
        }
    }

    /// One tick: moves an import on, applies finished analysis, finished scans and queued errors,
    /// and delivers the events they produced. Analysis and scans wait while an import writes.
    /// Returns whether the prep queue did anything.
    pub fn pump(&mut self) -> bool {
        self.step_import();
        let held = self.writes_held();
        let worked = !held && {
            self.queue_held_analysis();
            self.prep.pump()
        };
        let changed_art = self
            .scan_done
            .lock_unpoisoned()
            .take_new(&mut self.seen_scans, held);
        if let Some(changed_art) = changed_art {
            // Tracks the scan found are analysed in the background, behind anything queued.
            if let Err(error) = self.prep.enqueue_unanalysed() {
                self.report(&format!("could not queue new tracks for analysis: {error}"));
            }
            self.pending_artwork.extend(changed_art);
            self.notify_library_changed();
        }
        let scan_errors: Vec<String> = match self.scan_errors.lock() {
            Ok(mut list) => list.drain(..).collect(),
            Err(_) => Vec::new(),
        };
        for message in scan_errors {
            self.report(&message);
        }
        let (prep_events, errors) = {
            let mut outbox = self.outbox.borrow_mut();
            (
                std::mem::take(&mut outbox.prep),
                std::mem::take(&mut outbox.errors),
            )
        };
        for message in errors {
            self.report(&message);
        }
        for entry in prep_events {
            if entry.status == PrepStatus::Done {
                let followed = self.follow_old_grid(entry.track_id).map(drop);
                self.report_failure("could not move cues to the new beat grid", followed);
            }
            self.broadcast(&LibraryEvent::PrepEntryChanged(entry));
        }
        worked
    }

    /// Whether the track has a usable beat grid: its stored library grid, or the one the BPM
    /// analysis wrote. This is the check the automix queue uses; a BPM alone does not count.
    pub fn has_beat_grid(&self, track: &TrackRecord) -> bool {
        if stored_grid(track).is_some() {
            return true;
        }
        self.cached_analysis(track, "bpm")
            .and_then(|json| BpmResult::from_json(&json))
            .and_then(|result| make_engine_grid(&result.grid))
            .is_some()
    }

    /// The cached JSON of analyser `id` (`"bpm"`, `"waveform"`, `"key"`, `"structure"`,
    /// `"vocal-activity"`) for `track`, when the analysis finished with the analyser version that
    /// is registered now.
    pub fn cached_analysis(&self, track: &TrackRecord, id: &str) -> Option<String> {
        self.cached(&track_hash(track), id)
    }

    /// The structure of `track`: the current analysis, else an older one until the track has been
    /// analysed again. Its sections are not on the grid yet; see [`om_analysis::arrange`].
    pub fn structure_for(&self, track: &TrackRecord) -> Option<StructureResult> {
        let hash = track_hash(track);
        let current = self
            .cached(&hash, "structure")
            .and_then(|json| StructureResult::from_json(&json));
        current.or_else(|| self.legacy_structure(&hash))
    }

    /// Where the phrases of `track` fall on its effective grid (the stored library grid when
    /// present, else the analysed one); `None` without a grid, or when the music does not show
    /// them.
    pub fn phrase_for(&self, track: &TrackRecord) -> Option<PhraseGrid> {
        let model = match stored_grid(track) {
            Some(grid) => grid,
            None => {
                BpmResult::from_json(&self.cached_analysis(track, "bpm")?)
                    .filter(|result| result.grid.is_valid())?
                    .grid
            }
        };
        let grid = make_engine_grid(&model)?;
        let structure = self.structure_for(track)?;
        let found = arrange(&structure, Some(grid.as_ref()), model.sample_rate()).phrase?;
        Some(PhraseGrid {
            first_beat: found.first_beat,
            beats: found.beats,
        })
    }

    /// Whether the cache holds only an older structure for `track`, so it should be analysed again.
    pub fn structure_outdated(&self, track: &TrackRecord) -> bool {
        let hash = track_hash(track);
        self.analyzers.find("structure").is_some()
            && self.cached(&hash, "structure").is_none()
            && self.legacy_structure(&hash).is_some()
    }

    /// The structure an older version wrote; storing the current one replaces it.
    fn legacy_structure(&self, hash: &str) -> Option<StructureResult> {
        let cache = self.cache.as_ref()?;
        let json = cache.find(hash, "structure", LEGACY_STRUCTURE_VERSION)?;
        StructureResult::from_json(&json)
    }

    /// An older waveform shown while the current one rebuilds: format 2 with modelled band peaks,
    /// else format 1 as a colourless silhouette.
    fn legacy_silhouette(&self, hash: &str) -> Option<WaveformData> {
        let cache = self.cache.as_ref()?;
        let v2 = cache
            .find(hash, "waveform", SPECTRAL_FORMAT_VERSION as i32)
            .and_then(|json| WaveformData::from_v2_json(&json));
        v2.or_else(|| {
            let json = cache.find(hash, "waveform", LEGACY_FORMAT_VERSION as i32)?;
            WaveformData::silhouette_from_v1_json(&json)
        })
    }

    fn cached(&self, hash: &str, id: &str) -> Option<String> {
        let cache = self.cache.as_ref()?;
        if hash.is_empty() {
            return None;
        }
        let analyzer: Arc<dyn Analyzer> = self.analyzers.find(id)?;
        cache.find(hash, id, analyzer.version())
    }

    fn broadcast(&mut self, event: &LibraryEvent) {
        self.listeners.retain(|tx| tx.send(event.clone()).is_ok());
    }

    fn report(&self, message: &str) {
        match &self.on_error {
            Some(handler) => handler(message),
            None => eprintln!("library: {message}"),
        }
    }
}

impl Drop for LibraryServices {
    fn drop(&mut self) {
        // Errors still queued when the services die are dropped, not delivered.
        self.outbox.borrow_mut().errors.clear();
        self.on_error = None;
    }
}

/// The content hash the analysis cache keys on. Empty for an imported track until analysis has
/// stored it, so such a track counts as not analysed: hashing the file here would block the
/// control thread.
fn track_hash(track: &TrackRecord) -> String {
    track.content_hash.clone()
}

/// The stem cache root beside `db_path`, matching `StemsHost`: an in-memory library or a bare
/// relative database filename has no folder, so there is no derived cache root.
fn derive_stem_root(db_path: &str, in_memory: bool) -> Option<PathBuf> {
    if in_memory {
        return None;
    }
    Path::new(db_path)
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(|parent| parent.join("stems"))
}

#[derive(Debug, Clone)]
struct CachedVocalStem {
    dir_name: String,
    path: PathBuf,
    created_ms: i64,
}

/// Valid cached vocal stems for `track_id`, newest first. Validation goes through
/// [`StemCache::lookup`] (meta format/key match, all four stem files present) and
/// [`StemCache::open_reader`] (each file's WAV header and frame count), and the library row must
/// match the key's directory name so malformed separator ids, versions or hashes are ignored.
/// Older valid entries stay selectable when a newer row is broken.
fn cached_vocal_stems(
    library: &Library,
    track_id: i64,
    hash: &str,
    stem_root: &Path,
) -> Vec<CachedVocalStem> {
    if hash.is_empty() || !stem_root.is_dir() {
        return Vec::new();
    }
    let Ok(cache) = StemCache::open_no_sweep(stem_root) else {
        return Vec::new();
    };
    let Ok(rows) = library.track_stems().for_track(track_id) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for row in rows {
        let key = StemKey::new(hash, row.sep_id.as_str(), row.version);
        if row.dir != key.dir_name() {
            continue;
        }
        let Some(entry) = cache.lookup(&key) else {
            continue;
        };
        if entry.meta.frames == 0
            || !entry.meta.source_rate.is_finite()
            || !(1_000.0..=768_000.0).contains(&entry.meta.source_rate)
        {
            continue;
        }
        let Ok(reader) = cache.open_reader(&key) else {
            continue;
        };
        if (f64::from(reader.rate()) - entry.meta.source_rate).abs() > 0.5 {
            continue;
        }
        let path = entry.path.join("vocals.wav");
        if !path.is_file() {
            continue;
        }
        found.push(CachedVocalStem {
            dir_name: entry.dir_name,
            path,
            created_ms: entry.meta.created_ms,
        });
    }
    found.sort_by(|a, b| {
        b.created_ms
            .cmp(&a.created_ms)
            .then_with(|| a.dir_name.cmp(&b.dir_name))
    });
    found
}

/// The newest valid cached vocal stem of `track_id`, if any. Cached stems are preferred over live
/// stems: only the former outlive a deck.
fn cached_vocal_stem(
    library: &Library,
    track_id: i64,
    hash: &str,
    stem_root: &Path,
) -> Option<CachedVocalStem> {
    cached_vocal_stems(library, track_id, hash, stem_root)
        .into_iter()
        .next()
}

/// The stored library grid when it is usable; it wins over automatic analysis.
fn stored_grid(track: &TrackRecord) -> Option<BeatGridModel> {
    track
        .beat_grid
        .as_ref()
        .filter(|grid| grid.is_valid())
        .cloned()
}

mod grid_reanalysis;
pub use grid_reanalysis::GridReanalysis;

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn artwork_invalidations_from_a_finished_scan_are_delivered_and_cleared() {
        let dir = tempfile::tempdir().expect("dir");
        let mut options =
            Options::for_path(dir.path().join("library.db").to_string_lossy().into_owned());
        options.watch_events = false;
        options.scan_on_start = false;
        let mut services = LibraryServices::create(options).expect("file library opens");
        let summary = IngestSummary {
            artwork_changed: vec![11, 12],
            ..IngestSummary::default()
        };
        services
            .scan_done
            .lock()
            .expect("scan done")
            .record(&summary);
        services.pump();
        assert_eq!(services.take_artwork_invalidations(), vec![11, 12]);
        assert!(services.take_artwork_invalidations().is_empty());
    }

    #[test]
    fn pump_waits_for_the_scan_lock_so_artwork_ids_are_never_stranded() {
        let scan = Arc::new(Mutex::new(ScanCompletion::default()));
        let (holding_tx, holding_rx) = channel();
        let (release_tx, release_rx) = channel();
        let writer = {
            let scan = Arc::clone(&scan);
            std::thread::spawn(move || {
                let mut done = scan.lock().expect("scan lock");
                // Simulate the old split: the count changes while the same lock is held before
                // the artwork ids are finalized. A pump must not see count=1 without the ids.
                done.count += 1;
                holding_tx.send(()).expect("signal");
                release_rx.recv().expect("release");
                done.artwork.extend([21, 22]);
            })
        };
        holding_rx.recv().expect("writer holds the lock");
        let (drained_tx, drained_rx) = channel();
        let reader = {
            let scan = Arc::clone(&scan);
            std::thread::spawn(move || {
                let mut seen = 0;
                let taken = scan.lock().expect("scan lock").take_new(&mut seen, false);
                drained_tx.send(taken).expect("drain result");
            })
        };
        // The reader is blocked on the same lock; releasing the writer commits count and ids
        // together, so the drain sees both.
        assert!(drained_rx.recv_timeout(Duration::from_millis(30)).is_err());
        release_tx.send(()).expect("release writer");
        let taken = drained_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("reader finished")
            .expect("new scan seen");
        writer.join().expect("writer");
        reader.join().expect("reader");
        assert_eq!(taken, vec![21, 22]);
    }

    #[test]
    fn a_track_without_a_stored_hash_is_not_read_on_the_callers_thread() {
        let dir = tempfile::tempdir().expect("dir");
        let file = dir.path().join("imported.wav");
        std::fs::write(&file, b"audio").expect("file");
        let track = TrackRecord {
            path: file.to_string_lossy().into_owned(),
            ..TrackRecord::default()
        };
        assert_eq!(track_hash(&track), "");
    }

    #[test]
    fn a_library_that_cannot_be_used_is_replaced_by_a_temporary_one() {
        let dir = tempfile::tempdir().expect("dir");
        let file = dir.path().join("library.db");
        std::fs::write(
            &file,
            b"this is not a database, and is long enough to be read as one",
        )
        .expect("file");
        let options = Options::for_path(file.to_string_lossy().into_owned());
        let services = LibraryServices::create_or_temporary(options).expect("temporary");
        assert!(services.is_in_memory());
        let notice = services.notice().expect("notice");
        assert!(notice.contains("nothing is saved"), "{notice}");
        assert!(notice.contains("library.db"), "{notice}");
    }

    #[test]
    fn a_second_copy_does_not_share_the_library() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("library.db").to_string_lossy().into_owned();
        let options = || {
            let mut options = Options::for_path(path.clone());
            options.watch_folders = false;
            options
        };
        let first = LibraryServices::create_or_temporary(options()).expect("first");
        assert!(first.notice().is_none());
        let second = LibraryServices::create_or_temporary(options()).expect("second");
        let notice = second.notice().expect("notice");
        assert!(notice.contains("another copy"), "{notice}");
    }

    #[test]
    fn a_missing_track_can_be_located_at_its_new_file_and_removed() {
        let dir = tempfile::tempdir().expect("dir");
        let new_path = dir.path().join("moved.wav");
        om_testing::wav::write_float_wav(&new_path, 1, 44_100, &[0.0; 4410]);
        let mut services =
            LibraryServices::create(Options::for_path(MEMORY_PATH)).expect("library");
        let old_path = dir.path().join("gone.wav");
        let id = services
            .library()
            .tracks()
            .insert(&TrackRecord {
                path: old_path.to_string_lossy().into_owned(),
                ..TrackRecord::default()
            })
            .expect("insert");
        services
            .library()
            .track_files()
            .set(id, 1, 1)
            .expect("state");
        services
            .library()
            .track_files()
            .set_missing(id, true)
            .expect("missing");

        services.locate_track(id, &new_path).expect("locate");

        let track = services
            .library()
            .tracks()
            .find_by_id(id)
            .expect("read")
            .expect("track");
        assert_eq!(Path::new(&track.path), new_path.as_path());
        assert!(!track.content_hash.is_empty(), "hash read from the file");
        assert!(!services
            .library()
            .track_files()
            .is_missing(id)
            .expect("state"));

        services
            .library()
            .cues()
            .set_main_cue(id, 100)
            .expect("cue");
        services.library().tracks().remove(id).ok();
        // Put the row back as missing, then remove it through the service.
        let id = services
            .library()
            .tracks()
            .insert(&TrackRecord {
                path: old_path.to_string_lossy().into_owned(),
                ..TrackRecord::default()
            })
            .expect("insert");
        services
            .library()
            .track_files()
            .set(id, 1, 1)
            .expect("state");
        services
            .library()
            .track_files()
            .set_missing(id, true)
            .expect("missing");
        services.remove_track(id).expect("remove");
        assert!(services
            .library()
            .tracks()
            .find_by_id(id)
            .expect("read")
            .is_none());
    }

    #[test]
    fn locating_refuses_a_file_another_track_already_uses() {
        let dir = tempfile::tempdir().expect("dir");
        let file = dir.path().join("taken.wav");
        om_testing::wav::write_float_wav(&file, 1, 44_100, &[0.0; 4410]);
        let mut services =
            LibraryServices::create(Options::for_path(MEMORY_PATH)).expect("library");
        let text = file.to_string_lossy().into_owned();
        let taken = services
            .library()
            .tracks()
            .insert(&TrackRecord {
                path: text.clone(),
                ..TrackRecord::default()
            })
            .expect("insert");
        let missing = services
            .library()
            .tracks()
            .insert(&TrackRecord {
                path: dir.path().join("gone.wav").to_string_lossy().into_owned(),
                ..TrackRecord::default()
            })
            .expect("insert");
        assert!(services.locate_track(missing, &file).is_err());
        assert_eq!(
            services
                .library()
                .tracks()
                .find_by_id(missing)
                .expect("read")
                .expect("track")
                .path,
            dir.path().join("gone.wav").to_string_lossy()
        );
        assert_eq!(
            services
                .library()
                .tracks()
                .find_by_id(taken)
                .expect("read")
                .expect("track")
                .path,
            text
        );
    }

    #[test]
    fn direct_artwork_changes_are_queued_for_the_window() {
        let mut services = LibraryServices::create(Options::for_path(MEMORY_PATH))
            .expect("in-memory library opens");
        services.note_artwork_changed(7);
        services.note_artwork_changed(7);
        services.note_artwork_changed(0);
        assert_eq!(services.take_artwork_invalidations(), vec![7]);
    }

    #[test]
    fn library_env_override_wins_over_both_folders() {
        let dir = tempfile::tempdir().expect("dir");
        let path = library_file_from(
            Some(OsStr::new("/custom/lib.db")),
            dir.path().join("config").join("OpenMixer"),
            Some(dir.path().join("data").join("OpenMixer")),
        );
        assert_eq!(path, PathBuf::from("/custom/lib.db"));
        let empty = library_file_from(
            Some(OsStr::new("")),
            dir.path().join("config").join("OpenMixer"),
            None,
        );
        assert!(
            empty.ends_with("OpenMixer/library.db") || empty.ends_with("OpenMixer\\library.db")
        );
    }

    #[test]
    fn derive_stem_root_matches_the_host_for_relative_and_absolute_paths() {
        assert_eq!(
            derive_stem_root("/tmp/om/library.db", false),
            Some(PathBuf::from("/tmp/om/stems"))
        );
        assert_eq!(
            derive_stem_root("state/library.db", false),
            Some(PathBuf::from("state/stems"))
        );
        assert_eq!(derive_stem_root("library.db", false), None);
        assert_eq!(derive_stem_root(":memory:", true), None);
    }

    #[test]
    fn library_change_notifications_move_the_revision() {
        let mut options = Options::for_path(MEMORY_PATH);
        options.analysis_workers = 1;
        let mut services = LibraryServices::create(options).expect("services");
        let before = services.revision();
        services.notify_library_changed();
        assert_eq!(services.revision(), before + 1);
        services.notify_library_changed();
        assert_eq!(services.revision(), before + 2);
    }

    #[test]
    fn library_lives_beside_the_preferences_by_default() {
        let config = tempfile::tempdir().expect("config");
        let folder = config.path().join("OpenMixer");
        let path = library_file_from(None, folder.clone(), None);
        assert_eq!(path, folder.join("library.db"));
    }

    #[test]
    fn an_existing_library_at_the_old_data_location_is_used_when_the_new_one_is_missing() {
        let root = tempfile::tempdir().expect("root");
        let folder = root.path().join("config").join("OpenMixer");
        let legacy = root.path().join("data").join("OpenMixer");
        std::fs::create_dir_all(&legacy).expect("legacy dir");
        std::fs::write(legacy.join("library.db"), b"old").expect("old library");

        let picked = library_file_from(None, folder.clone(), Some(legacy.clone()));
        assert_eq!(picked, legacy.join("library.db"), "no data is left behind");

        std::fs::create_dir_all(&folder).expect("new dir");
        std::fs::write(folder.join("library.db"), b"new").expect("new library");
        let picked = library_file_from(None, folder.clone(), Some(legacy));
        assert_eq!(
            picked,
            folder.join("library.db"),
            "the new location wins once it exists"
        );
    }
}
