//! Stem separation for the UI: the model state, the per-track prepare jobs with live progress and
//! cancel, the stems label of a track, the auto-prepare trigger, and the live (real-time) stems
//! state. The separator and the model download sit behind [`StemHost`], and live separation behind
//! [`LiveStemProvider`], which the app implements over `om-stems`, so this module has no separator
//! types. No offline job starts by itself except the auto-prepare trigger, which only fires for a
//! track analysed after the library opened and only when the preference is on. Live separation
//! starts when a track without cached stems loads and live stems are on (the track loader).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use om_core::jobs::{JobHandle, JobStatus};
use om_engine::deck::StemWindow;
use om_library::{Library, PrepStatus, TrackStemsRecord};
use om_stems::StemKey;

use crate::settings::{SettingsError, SettingsResult};

/// Why live stems cannot run. Each reason has a line for the status text.
#[derive(Debug, Clone, PartialEq)]
pub enum LiveUnavailable {
    /// The build has no ONNX Runtime (the `onnx` feature is off).
    NoOnnxBuild,
    /// The model is not on disk; the text says why (no manifest, not downloaded, no library folder).
    ModelNotInstalled(String),
    LicenceNotAccepted,
    /// The computer has less memory than any hosted tier needs (GB, as measured and as needed).
    BelowMinimumMemory {
        total_gb: f64,
        needed_gb: f64,
    },
    /// No tier keeps up on this computer (benchmark or runtime check); the text gives the numbers.
    TooSlow(String),
    /// The network could not be built or the worker stopped.
    Failed(String),
}

impl LiveUnavailable {
    pub fn line(&self) -> String {
        let why = match self {
            Self::NoOnnxBuild => "this build has no ONNX runtime (the onnx feature is off)".into(),
            Self::ModelNotInstalled(reason) if reason.is_empty() => {
                "the model is not installed".into()
            }
            Self::ModelNotInstalled(reason) => format!("the model is not installed: {reason}"),
            Self::LicenceNotAccepted => "the model licence has not been accepted".into(),
            Self::BelowMinimumMemory {
                total_gb,
                needed_gb,
            } => format!(
                "below minimum memory ({total_gb:.1} GB here, {needed_gb:.0} GB needed for the \
                 hosted model)"
            ),
            Self::TooSlow(reason) | Self::Failed(reason) => reason.clone(),
        };
        format!("Live stems unavailable: {why}")
    }
}

/// Live stems running: on which tier and device, and how fast.
#[derive(Debug, Clone, PartialEq)]
pub struct LiveStemsReady {
    pub tier: String,
    /// The device the network runs on (`cpu`, …).
    pub device: String,
    /// Benchmark run time of one segment, in milliseconds.
    pub t_ms: f64,
    /// Expected seek-to-stems gap, in milliseconds.
    pub expected_gap_ms: f64,
    /// The model session was dropped after a quiet spell; the next segment builds it again.
    pub asleep: bool,
    /// Things worth saying (a device fell back to CPU, a tier preference was not honoured, a tier
    /// stepped down, the seek gap is over target).
    pub notes: Vec<String>,
}

/// Where live stems stand, for the settings page and the status line.
#[derive(Debug, Clone, PartialEq)]
pub enum LiveStemsState {
    /// Turned off in the settings (or no live stems in this host).
    Off,
    /// Benchmarking, or building the model session.
    Starting,
    Ready(LiveStemsReady),
    Unavailable(LiveUnavailable),
}

impl LiveStemsState {
    pub fn line(&self) -> String {
        match self {
            Self::Off => "Live stems off".to_owned(),
            Self::Starting => "Live stems starting (measuring this computer)…".to_owned(),
            Self::Ready(r) => {
                let mut line = format!(
                    "Live stems ready: {} on {}, {:.0} ms per segment, about {:.1} s after a seek",
                    r.tier,
                    r.device,
                    r.t_ms,
                    r.expected_gap_ms / 1000.0
                );
                for note in &r.notes {
                    line.push_str("; ");
                    line.push_str(note);
                }
                line
            }
            Self::Unavailable(why) => why.line(),
        }
    }

    pub fn is_ready(&self) -> bool {
        matches!(self, Self::Ready(_))
    }
}

/// One deck's live separation: the window to attach to the deck, and the id to unregister it with.
#[derive(Clone)]
pub struct LiveRegistration {
    pub id: u64,
    pub window: Arc<StemWindow>,
}

/// Live separation as the track loader uses it. Implemented by the app over `om-stems`; any
/// control thread.
pub trait LiveStemProvider: Send + Sync {
    fn state(&self) -> LiveStemsState;
    /// Starts separating `track` for one deck. Refused with a reason unless [`Self::state`] is
    /// ready. Nothing is downloaded.
    fn register(&self, track: &Path) -> Result<LiveRegistration, String>;
    /// Stops separating for a registration; unknown ids are ignored.
    fn unregister(&self, id: u64);
    /// False once a registration is no longer served: live stems were switched off, restarted,
    /// failed or proved too slow.
    fn is_live(&self, id: u64) -> bool;
}

/// Where the stem model is.
#[derive(Debug, Clone, PartialEq)]
pub enum ModelState {
    /// Not on disk. The text says why (no manifest, a bad manifest, or a missing file).
    NotInstalled(String),
    /// Not on disk and the licence has not been accepted.
    LicenceNotAccepted,
    /// A download is queued or running; 0..=1.
    Downloading(f32),
    /// Installed; the separator's version.
    Installed(i32),
    /// Installed, and the model is being loaded for the first job. Jobs can be queued; the first
    /// one waits for the load.
    Preparing,
    /// The last install failed.
    Failed(String),
}

impl ModelState {
    /// Whether stems can be prepared now.
    pub fn ready(&self) -> bool {
        matches!(self, ModelState::Installed(_) | ModelState::Preparing)
    }

    /// The status line shown under the model state.
    pub fn line(&self) -> String {
        match self {
            ModelState::NotInstalled(reason) if reason.is_empty() => "Not installed".to_owned(),
            ModelState::NotInstalled(reason) => format!("Not installed: {reason}"),
            ModelState::LicenceNotAccepted => {
                "Licence not accepted: read the licence and accept it to download the model"
                    .to_owned()
            }
            ModelState::Downloading(fraction) => {
                format!(
                    "Downloading {}%",
                    (fraction.clamp(0.0, 1.0) * 100.0).round() as u32
                )
            }
            ModelState::Installed(version) => format!("Installed v{version}"),
            ModelState::Preparing => "Preparing model…".to_owned(),
            ModelState::Failed(message) => format!("Error: {message}"),
        }
    }
}

/// One track to separate, as the library holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StemJob {
    pub track_id: i64,
    pub path: PathBuf,
    /// Lowercase hex SHA-256 of the file (the library's content hash).
    pub content_hash: String,
}

/// The deleting half of [`StemHost::clear_cache_task`]: how many stem sets went.
pub type ClearTask = Box<dyn FnOnce() -> SettingsResult<usize> + Send>;

/// What the app provides. Implemented over `om-stems` by the app; tests use fakes.
pub trait StemHost {
    fn model_state(&self) -> ModelState;
    /// The licence the dialog shows: name and text. `None` when there is no model to license.
    fn licence(&self) -> Option<(String, String)>;
    /// The user accepted the licence: start the download (no network before this call).
    fn accept_and_download(&mut self) -> SettingsResult<()>;
    fn cancel_download(&mut self);
    /// The separator's id and version, as the cache and the library index them.
    fn separator(&self) -> (String, i32);
    /// Bytes the stem cache holds.
    fn cache_bytes(&self) -> u64;
    /// Cancels the jobs the host runs, removes every stem set and index row, and returns how many
    /// sets were removed.
    fn clear_cache(&mut self) -> SettingsResult<usize>;
    /// [`Self::clear_cache`] split for a caller that must not wait: the running jobs are
    /// cancelled now, the files go when the returned work runs, on any thread.
    fn clear_cache_task(&mut self) -> SettingsResult<ClearTask> {
        let cleared = self.clear_cache()?;
        Ok(Box::new(move || Ok(cleared)))
    }
    /// The cap the next committed job enforces; 0 for none.
    fn set_max_cache_bytes(&mut self, bytes: u64);
    /// The preference: prepare stems for tracks analysed after the library opened.
    fn auto_prepare(&self) -> bool;
    fn set_auto_prepare(&mut self, on: bool);
    /// Queues one separation. The handle reports progress, status and errors.
    fn submit(&mut self, job: StemJob) -> SettingsResult<JobHandle>;
    /// Where live stems stand. Hosts without live stems are always off.
    fn live_state(&self) -> LiveStemsState {
        LiveStemsState::Off
    }
    /// The live stems preference changed: on starts the benchmark and the worker, off drops them.
    fn set_live(&mut self, _on: bool) {}
    /// The compute device preference changed (one of `preferences::STEM_DEVICES`).
    fn set_live_device(&mut self, _device: &str) {}
    /// The live tier preference changed (`auto` or a tier id).
    fn set_live_tier(&mut self, _tier: &str) {}
    /// Tiers a user may choose, best first (hosted and able to keep up here).
    fn live_tiers(&self) -> Vec<String> {
        Vec::new()
    }
    /// Measures this computer again, ignoring stored results ('Test speed again'). Live stems
    /// start over as after a settings change; nothing happens while they are off.
    fn retest_live(&mut self) {}
    /// Memory the whole app holds now, in bytes, when the host can tell (not the stems alone).
    fn memory_in_use(&self) -> Option<u64> {
        None
    }
}

/// The stems indicator of a track.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StemLabel {
    None,
    /// Queued or running; 0..=100.
    Preparing(u32),
    Ready,
    /// The last job for this track failed.
    Failed,
}

impl StemLabel {
    pub fn text(&self) -> String {
        match self {
            StemLabel::None => "None".to_owned(),
            StemLabel::Preparing(percent) => format!("Preparing {percent}%"),
            StemLabel::Ready => "Ready".to_owned(),
            StemLabel::Failed => "Failed".to_owned(),
        }
    }
}

/// True when a track analysed with `status` should get stems: the preference is on, the analysis
/// finished, and the track was ingested after the library opened (`track_id` above the watermark).
/// Tracks loaded from the library never qualify, whatever their id.
pub fn auto_prepare_wanted(
    enabled: bool,
    watermark: i64,
    track_id: i64,
    status: PrepStatus,
) -> bool {
    enabled && status == PrepStatus::Done && track_id > watermark
}

/// The largest track id in the library now. Tracks above it were ingested later.
pub fn watermark_of(library: &Library) -> i64 {
    library
        .database()
        .connection()
        .query_row("SELECT COALESCE(MAX(id), 0) FROM tracks;", [], |row| {
            row.get(0)
        })
        .unwrap_or(0)
}

/// The prepare jobs of this session, keyed by track id, and the auto-prepare watermark.
#[derive(Default)]
pub struct StemQueue {
    jobs: BTreeMap<i64, JobHandle>,
    watermark: i64,
    /// Jobs whose final status has not been reported by [`Self::take_finished`].
    unreported: Vec<JobHandle>,
    /// Track ids whose finished jobs still need the vocal-activity staleness check.
    unreported_refresh: Vec<(i64, JobHandle)>,
}

impl StemQueue {
    /// `watermark` from [`watermark_of`] at the time the library opened.
    pub fn new(watermark: i64) -> Self {
        Self {
            jobs: BTreeMap::new(),
            watermark,
            unreported: Vec::new(),
            unreported_refresh: Vec::new(),
        }
    }

    pub fn watermark(&self) -> i64 {
        self.watermark
    }

    /// The stems indicator of `track_id`: a live job wins, then the library's index, else none.
    pub fn label(&self, library: &Library, track_id: i64, separator: (&str, i32)) -> StemLabel {
        if let Some(job) = self.jobs.get(&track_id) {
            match job.status() {
                JobStatus::Failed => return StemLabel::Failed,
                JobStatus::Done => {}
                JobStatus::Cancelled => return StemLabel::None,
                _ if !job.is_finished() => {
                    let percent = (job.progress().clamp(0.0, 1.0) * 100.0).round() as u32;
                    return StemLabel::Preparing(percent);
                }
                _ => {}
            }
        }
        match current_stem_row(library, track_id, separator) {
            Some(_) => StemLabel::Ready,
            None => StemLabel::None,
        }
    }

    /// Queues separation for `tracks` (those not already ready or preparing). Refused with the
    /// status line when the model is not ready. Returns how many were queued.
    pub fn prepare(
        &mut self,
        host: &mut dyn StemHost,
        library: &Library,
        tracks: &[StemJob],
    ) -> SettingsResult<usize> {
        let state = host.model_state();
        if !state.ready() {
            return Err(SettingsError::StemsNotReady(state.line()));
        }
        let separator = host.separator();
        let mut queued = 0;
        for track in tracks {
            if track.content_hash.is_empty() {
                return Err(SettingsError::TrackNotHashed);
            }
            match self.label(library, track.track_id, (&separator.0, separator.1)) {
                StemLabel::Ready | StemLabel::Preparing(_) => continue,
                StemLabel::None | StemLabel::Failed => {}
            }
            let handle = host.submit(track.clone())?;
            self.unreported.push(handle.clone());
            self.unreported_refresh
                .push((track.track_id, handle.clone()));
            self.jobs.insert(track.track_id, handle);
            queued += 1;
        }
        Ok(queued)
    }

    /// Cancels the prepare job of one track. No-op when none runs.
    pub fn cancel(&mut self, track_id: i64) {
        if let Some(job) = self.jobs.get(&track_id) {
            job.cancel();
        }
    }

    /// Cancels every prepare job that has not finished.
    pub fn cancel_all(&mut self) {
        for job in self.jobs.values().filter(|job| !job.is_finished()) {
            job.cancel();
        }
    }

    /// Jobs queued or running.
    pub fn in_flight(&self) -> usize {
        self.jobs.values().filter(|job| !job.is_finished()).count()
    }

    /// Final statuses of jobs that finished since the last call. The jobs stay in the map so
    /// their Ready and Failed labels remain; a queue that emptied reports each job once.
    pub fn take_finished(&mut self) -> Vec<JobStatus> {
        let mut pending = Vec::new();
        let mut finished = Vec::new();
        for job in std::mem::take(&mut self.unreported) {
            if job.is_finished() {
                finished.push(job.status());
            } else {
                pending.push(job);
            }
        }
        self.unreported = pending;
        finished
    }

    /// Final statuses of finished stem jobs once each, with their track ids, for the vocal-activity
    /// refresh hook. Independent of [`Self::take_finished`], which feeds the user announcement.
    pub fn take_finished_for_refresh(&mut self) -> Vec<(i64, JobStatus)> {
        let mut pending = Vec::new();
        let mut finished = Vec::new();
        for (track_id, job) in std::mem::take(&mut self.unreported_refresh) {
            if job.is_finished() {
                finished.push((track_id, job.status()));
            } else {
                pending.push((track_id, job));
            }
        }
        self.unreported_refresh = pending;
        finished
    }

    /// Auto-prepare for a track whose analysis finished. Returns whether a job was queued. Does
    /// nothing unless [`auto_prepare_wanted`] holds, the model is ready and the track has no stems.
    pub fn on_analysed(
        &mut self,
        host: &mut dyn StemHost,
        library: &Library,
        track_id: i64,
        status: PrepStatus,
    ) -> SettingsResult<bool> {
        if !auto_prepare_wanted(host.auto_prepare(), self.watermark, track_id, status)
            || !host.model_state().ready()
        {
            return Ok(false);
        }
        let Some(track) = library.tracks().find_by_id(track_id).ok().flatten() else {
            return Ok(false);
        };
        let job = StemJob {
            track_id,
            path: PathBuf::from(&track.path),
            content_hash: track.content_hash.clone(),
        };
        Ok(self.prepare(host, library, &[job])? == 1)
    }
}

/// The stem cache row of `track_id` for `separator`, when it was made from the file as it is
/// now: a replaced file has a new content hash, so stems of the old audio no longer count.
pub(crate) fn current_stem_row(
    library: &Library,
    track_id: i64,
    separator: (&str, i32),
) -> Option<TrackStemsRecord> {
    let row = library
        .track_stems()
        .get(track_id, separator.0, separator.1)
        .ok()??;
    let track = library.tracks().find_by_id(track_id).ok()??;
    let key = StemKey::new(track.content_hash, separator.0, separator.1);
    (row.dir == key.dir_name()).then_some(row)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_prepare_needs_the_pref_a_finished_analysis_and_a_new_track() {
        // Off by default: nothing fires.
        assert!(!auto_prepare_wanted(false, 10, 11, PrepStatus::Done));
        // On, analysed, ingested after the library opened.
        assert!(auto_prepare_wanted(true, 10, 11, PrepStatus::Done));
        // Still analysing or failed: not yet.
        assert!(!auto_prepare_wanted(true, 10, 11, PrepStatus::Running));
        assert!(!auto_prepare_wanted(true, 10, 11, PrepStatus::Failed));
        // A track that was already in the library (loaded, not ingested) never qualifies.
        assert!(!auto_prepare_wanted(true, 10, 10, PrepStatus::Done));
        assert!(!auto_prepare_wanted(true, 10, 3, PrepStatus::Done));
    }

    #[test]
    fn model_state_lines_name_each_state() {
        assert_eq!(
            ModelState::NotInstalled(String::new()).line(),
            "Not installed"
        );
        assert!(ModelState::NotInstalled("no manifest".into())
            .line()
            .contains("no manifest"));
        assert!(ModelState::LicenceNotAccepted
            .line()
            .starts_with("Licence not accepted"));
        assert_eq!(ModelState::Downloading(0.424).line(), "Downloading 42%");
        assert_eq!(ModelState::Installed(1).line(), "Installed v1");
        assert!(ModelState::Failed("disk full".into())
            .line()
            .contains("disk full"));
        assert!(ModelState::Installed(1).ready());
        assert!(!ModelState::Downloading(0.5).ready());
    }

    /// Host with a model state and a worker that finishes each job at once.
    struct FakeHost {
        state: ModelState,
        auto: bool,
        submitted: Vec<StemJob>,
        pool: om_core::jobs::WorkerPool<()>,
    }

    impl FakeHost {
        fn new(state: ModelState) -> Self {
            Self {
                state,
                auto: true,
                submitted: Vec::new(),
                pool: om_core::jobs::WorkerPool::new(1, "fake-stems", |_, _| {}),
            }
        }
    }

    impl StemHost for FakeHost {
        fn model_state(&self) -> ModelState {
            self.state.clone()
        }
        fn licence(&self) -> Option<(String, String)> {
            None
        }
        fn accept_and_download(&mut self) -> SettingsResult<()> {
            Ok(())
        }
        fn cancel_download(&mut self) {}
        fn separator(&self) -> (String, i32) {
            ("htdemucs".into(), 1)
        }
        fn cache_bytes(&self) -> u64 {
            0
        }
        fn clear_cache(&mut self) -> SettingsResult<usize> {
            Ok(0)
        }
        fn set_max_cache_bytes(&mut self, _bytes: u64) {}
        fn auto_prepare(&self) -> bool {
            self.auto
        }
        fn set_auto_prepare(&mut self, on: bool) {
            self.auto = on;
        }
        fn submit(&mut self, job: StemJob) -> SettingsResult<JobHandle> {
            self.submitted.push(job);
            Ok(self.pool.submit(()))
        }
    }

    fn memory_library() -> Library {
        Library::open(
            ":memory:",
            om_library::OpenMode::ReadWrite,
            om_library::core_migrations(),
        )
        .expect("memory library")
    }

    fn add_track(library: &Library, path: &str) -> i64 {
        library
            .tracks()
            .insert(&om_library::TrackRecord {
                path: path.into(),
                content_hash: "ab".repeat(32),
                ..Default::default()
            })
            .expect("insert")
    }

    #[test]
    fn auto_prepare_fires_for_a_new_track_only_when_on_and_ready() {
        let library = memory_library();
        let old = add_track(&library, "/music/old.wav");
        let watermark = watermark_of(&library);
        assert_eq!(watermark, old);
        let fresh = add_track(&library, "/music/new.wav");
        let mut queue = StemQueue::new(watermark);

        // Off: an analysed new track is not queued.
        let mut host = FakeHost::new(ModelState::Installed(1));
        host.auto = false;
        assert!(!queue
            .on_analysed(&mut host, &library, fresh, PrepStatus::Done)
            .expect("ok"));
        assert!(host.submitted.is_empty());

        host.auto = true;
        // On, but the track was loaded from the library (not ingested): not queued.
        assert!(!queue
            .on_analysed(&mut host, &library, old, PrepStatus::Done)
            .expect("ok"));
        assert!(host.submitted.is_empty());

        // On, new track, analysis done: queued once with its path and hash.
        assert!(queue
            .on_analysed(&mut host, &library, fresh, PrepStatus::Done)
            .expect("ok"));
        assert_eq!(host.submitted.len(), 1);
        assert_eq!(host.submitted[0].path, PathBuf::from("/music/new.wav"));
    }

    #[test]
    fn auto_prepare_waits_for_the_model() {
        let library = memory_library();
        let watermark = watermark_of(&library);
        let fresh = add_track(&library, "/music/new.wav");
        let mut queue = StemQueue::new(watermark);
        let mut host = FakeHost::new(ModelState::LicenceNotAccepted);
        assert!(!queue
            .on_analysed(&mut host, &library, fresh, PrepStatus::Done)
            .expect("no error when the model is missing"));
        assert!(host.submitted.is_empty());
    }

    #[test]
    fn a_stem_row_made_from_another_version_of_the_file_is_not_ready() {
        let library = memory_library();
        let id = add_track(&library, "/music/a.wav");
        let hash = library
            .tracks()
            .find_by_id(id)
            .unwrap()
            .unwrap()
            .content_hash;
        let row = |hash: &str| TrackStemsRecord {
            track_id: id,
            sep_id: "htdemucs".into(),
            version: 1,
            dir: StemKey::new(hash, "htdemucs", 1).dir_name(),
            bytes: 0,
            created_ms: 0,
        };
        let queue = StemQueue::default();
        let label = || queue.label(&library, id, ("htdemucs", 1));
        library.track_stems().set(&row(&hash)).unwrap();
        assert_eq!(label(), StemLabel::Ready);
        library.track_stems().set(&row(&"cd".repeat(32))).unwrap();
        assert_eq!(label(), StemLabel::None);
    }

    #[test]
    fn a_finished_job_is_reported_once_and_keeps_its_label() {
        let library = memory_library();
        let id = add_track(&library, "/music/a.wav");
        let mut queue = StemQueue::default();
        let mut host = FakeHost::new(ModelState::Installed(1));
        let job = StemJob {
            track_id: id,
            path: PathBuf::from("/music/a.wav"),
            content_hash: "ab".repeat(32),
        };
        assert_eq!(queue.prepare(&mut host, &library, &[job]).unwrap(), 1);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while queue.in_flight() > 0 && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert_eq!(queue.in_flight(), 0);
        assert_eq!(
            queue.take_finished_for_refresh(),
            vec![(id, JobStatus::Done)]
        );
        assert!(
            queue.take_finished_for_refresh().is_empty(),
            "vocal refresh hook reports once"
        );
        assert_eq!(queue.take_finished(), vec![JobStatus::Done]);
        assert!(queue.take_finished().is_empty(), "reported once");
        assert_eq!(
            queue.label(&library, id, ("htdemucs", 1)),
            StemLabel::None,
            "the finished handle stays in the queue"
        );
    }

    #[test]
    fn prepare_refuses_with_the_status_line_when_not_ready() {
        let library = memory_library();
        let mut queue = StemQueue::default();
        let mut host = FakeHost::new(ModelState::LicenceNotAccepted);
        let job = StemJob {
            track_id: 1,
            path: PathBuf::from("/music/a.wav"),
            content_hash: String::new(),
        };
        let error = queue
            .prepare(&mut host, &library, &[job])
            .expect_err("not ready");
        assert!(error.to_string().starts_with("Licence not accepted"));
        assert!(host.submitted.is_empty());
    }

    #[test]
    fn a_track_without_a_content_hash_says_to_wait_for_ingest() {
        let library = memory_library();
        let mut queue = StemQueue::default();
        let mut host = FakeHost::new(ModelState::Installed(1));
        let job = StemJob {
            track_id: 1,
            path: PathBuf::from("/music/a.wav"),
            content_hash: String::new(),
        };
        let error = queue
            .prepare(&mut host, &library, &[job])
            .expect_err("no hash yet");
        assert_eq!(
            error.to_string(),
            "track has no content hash yet — wait for ingest to finish"
        );
        assert!(host.submitted.is_empty(), "nothing is submitted for it");
    }

    #[test]
    fn a_model_being_loaded_is_ready_and_says_so() {
        assert!(ModelState::Preparing.ready());
        assert_eq!(ModelState::Preparing.line(), "Preparing model…");
    }

    #[test]
    fn live_state_lines_name_each_state_and_reason() {
        assert_eq!(LiveStemsState::Off.line(), "Live stems off");
        assert!(LiveStemsState::Starting.line().contains("starting"));
        let ready = LiveStemsState::Ready(LiveStemsReady {
            tier: "full".into(),
            device: "cpu".into(),
            t_ms: 1020.0,
            expected_gap_ms: 1270.0,
            asleep: false,
            notes: vec!["cuda unavailable, using CPU".into()],
        });
        assert!(ready.is_ready());
        let line = ready.line();
        assert!(
            line.contains("full on cpu") && line.contains("1.3 s"),
            "{line}"
        );
        assert!(line.ends_with("cuda unavailable, using CPU"), "{line}");
        let reasons = [
            (LiveUnavailable::NoOnnxBuild, "onnx feature"),
            (
                LiveUnavailable::ModelNotInstalled(String::new()),
                "not installed",
            ),
            (LiveUnavailable::LicenceNotAccepted, "licence"),
            (
                LiveUnavailable::BelowMinimumMemory {
                    total_gb: 7.6,
                    needed_gb: 16.0,
                },
                "below minimum memory (7.6 GB here, 16 GB",
            ),
            (LiveUnavailable::TooSlow("too slowly".into()), "too slowly"),
            (LiveUnavailable::Failed("broken".into()), "broken"),
        ];
        for (why, text) in reasons {
            let line = LiveStemsState::Unavailable(why).line();
            assert!(line.starts_with("Live stems unavailable: "), "{line}");
            assert!(line.contains(text), "{line}");
        }
    }

    #[test]
    fn labels_read_as_none_preparing_ready() {
        assert_eq!(StemLabel::None.text(), "None");
        assert_eq!(StemLabel::Preparing(42).text(), "Preparing 42%");
        assert_eq!(StemLabel::Ready.text(), "Ready");
    }
}
