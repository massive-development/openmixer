//! Mix recording: a tap on the final master output, a lock-free ring, and a writer thread.
//!
//! [`Recorder::create`] returns the audio half ([`RecorderTap`], owned by `DjEngineAudio`) and the
//! control half ([`RecorderControl`]). The tap runs after master gain and the master inserts, so the
//! file holds exactly what goes to the master outputs (not the cue mix). While recording is off the
//! tap is one relaxed atomic load. While on, the audio thread only pushes interleaved `f32` frames
//! into a preallocated `rtrb` ring; when the ring is full the frames are dropped and counted, never
//! waited for. The writer thread drains the ring into a streaming WAV file (see `wav`), flushes about
//! once a second, and rewrites the header sizes every few seconds so a crash leaves a playable file.
//! A file is split into `-partN` files before the 4 GiB WAV limit without losing a frame, and at
//! the exact frame where the device's sample rate changes (see `feed`).
//!
//! Threads: `RecorderTap::process` on the audio thread only; everything else on control threads.

mod feed;
mod wav;
mod writer;

use om_core::atomic::{AtomicF32, AtomicF64};
use om_core::sync::LockExt;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{
    AtomicBool, AtomicU64, AtomicU8,
    Ordering::{Acquire, Relaxed, Release},
};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;
pub use wav::RecordFile;
use wav::WavOut;

/// Ring size in samples: two seconds of stereo at 96 kHz.
const RING_SAMPLES: usize = 2 * 96_000 * 2;
/// A recording stops with an error below this much free space.
pub const MIN_FREE_BYTES: u64 = 200 * 1024 * 1024;
/// The status warns below this much free space.
pub const WARN_FREE_BYTES: u64 = 1024 * 1024 * 1024;
/// Largest data chunk of one file: the WAV size field is 32 bits; leave a safety margin.
pub const DEFAULT_MAX_DATA_BYTES: u64 = u32::MAX as u64 - 1024 * 1024;

/// Sample format of the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum RecordFormat {
    Pcm16,
    #[default]
    Pcm24,
    Float32,
}

impl RecordFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pcm16 => "pcm16",
            Self::Pcm24 => "pcm24",
            Self::Float32 => "float32",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "pcm16" => Some(Self::Pcm16),
            "pcm24" => Some(Self::Pcm24),
            "float32" => Some(Self::Float32),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum RecordState {
    #[default]
    Idle,
    Recording,
    /// The writer stopped itself (disk error or low disk); `stop` returns the summary.
    Error,
}

impl RecordState {
    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Recording,
            2 => Self::Error,
            _ => Self::Idle,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum RecordError {
    #[error("already recording")]
    AlreadyRecording,
    #[error("not recording")]
    NotRecording,
    #[error("the audio device has not been started yet")]
    NotPrepared,
    #[error("invalid recording folder: {0}")]
    BadFolder(String),
    #[error("not enough free disk space ({0} bytes)")]
    LowDisk(u64),
    #[error("recording i/o: {0}")]
    Io(#[from] std::io::Error),
}

/// Free bytes on the volume holding the path, or `None` when unknown (the check is then skipped).
pub type FreeSpaceFn = Arc<dyn Fn(&Path) -> Option<u64> + Send + Sync>;

/// Bytes this user may still write on the volume holding `path`; `None` when it cannot be read.
pub fn free_space(path: &Path) -> Option<u64> {
    fs4::available_space(path).ok()
}

/// Creates one part's file, failing if it exists. Injectable so tests can make writes fail.
pub type OpenFn = Arc<dyn Fn(&Path) -> std::io::Result<Box<dyn RecordFile>> + Send + Sync>;

#[derive(Clone)]
pub struct RecordSettings {
    pub folder: PathBuf,
    pub format: RecordFormat,
    pub stop_on_low_disk: bool,
    /// Data bytes per file before the split. Injectable for tests.
    pub max_data_bytes: u64,
    pub header_interval: Duration,
    pub flush_interval: Duration,
    pub free_space: FreeSpaceFn,
    pub open: OpenFn,
    /// Test hook: the writer thread does not drain while this is set.
    pub stall: Option<Arc<AtomicBool>>,
    /// Optional file stem (sanitised); the default is `OpenMixer-YYYY-MM-DD-HHMMSS` (UTC).
    pub file_stem: Option<String>,
}

impl RecordSettings {
    pub fn new(folder: impl Into<PathBuf>) -> Self {
        Self {
            folder: folder.into(),
            format: RecordFormat::default(),
            stop_on_low_disk: true,
            max_data_bytes: DEFAULT_MAX_DATA_BYTES,
            header_interval: Duration::from_secs(5),
            flush_interval: Duration::from_secs(1),
            free_space: Arc::new(free_space),
            open: Arc::new(wav::create_file),
            stall: None,
            file_stem: None,
        }
    }
}

/// What the user sees while recording.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RecordStatus {
    pub state: RecordState,
    pub elapsed_s: f64,
    pub bytes: u64,
    pub dropped_frames: u64,
    pub peak_l: f32,
    pub peak_r: f32,
    pub file: Option<PathBuf>,
    /// Files written by the current or last recording; above 1 when split at the size limit.
    pub parts: u64,
    /// Free space below [`WARN_FREE_BYTES`].
    pub low_disk_warning: bool,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RecordSummary {
    pub files: Vec<PathBuf>,
    pub frames: u64,
    pub bytes: u64,
    pub dropped_frames: u64,
    pub duration_s: f64,
    pub error: Option<String>,
}

#[derive(Default)]
pub(crate) struct Shared {
    /// Number of the running recording, 0 when off.
    recording: AtomicU64,
    state: AtomicU8,
    /// The device's rate, for the first part of the next recording.
    rate: AtomicF64,
    dropped: AtomicU64,
    /// Seconds of audio written; parts may differ in rate.
    elapsed: AtomicF64,
    bytes: AtomicU64,
    peak_l: AtomicF32,
    peak_r: AtomicF32,
    low_disk: AtomicBool,
    error: Mutex<Option<String>>,
    file: Mutex<Option<PathBuf>>,
    /// Parts written by the current or last recording (`-partN` on a split).
    parts: AtomicU64,
}

/// Audio half. Part of `DjEngineAudio`.
pub struct RecorderTap {
    shared: Arc<Shared>,
    tx: feed::FeedTx,
    rate: u32,
}

struct Running {
    handle: JoinHandle<writer::Outcome>,
    stop: Arc<AtomicBool>,
    abort: Arc<AtomicBool>,
    rx_back: std::sync::mpsc::Receiver<feed::FeedRx>,
}

struct Inner {
    rx: Option<feed::FeedRx>,
    running: Option<Running>,
    /// Recordings started, to number the next one.
    started: u64,
}

/// Control half. Methods take `&self`.
pub struct RecorderControl {
    shared: Arc<Shared>,
    inner: Mutex<Inner>,
}

/// Namespace for [`Recorder::create`].
pub struct Recorder;

impl Recorder {
    pub fn create() -> (RecorderTap, RecorderControl) {
        let shared = Arc::new(Shared::default());
        let (tx, rx) = feed::feed(RING_SAMPLES);
        (
            RecorderTap {
                shared: Arc::clone(&shared),
                tx,
                rate: 0,
            },
            RecorderControl {
                shared,
                inner: Mutex::new(Inner {
                    rx: Some(rx),
                    running: None,
                    started: 0,
                }),
            },
        )
    }
}

impl RecorderTap {
    /// Records the sample rate of the audio that follows. Control/prepare time.
    pub fn prepare(&mut self, sample_rate: f64) {
        self.rate = whole_rate(sample_rate);
        self.shared.rate.store(sample_rate);
    }

    /// Audio thread. `left` and `right` have equal length. Never blocks or allocates.
    pub fn process(&mut self, left: &[f32], right: &[f32]) {
        let recording = self.shared.recording.load(Acquire);
        if recording == 0 {
            return;
        }
        let (mut pl, mut pr) = (0.0_f32, 0.0_f32);
        for (l, r) in left.iter().zip(right) {
            pl = pl.max(l.abs());
            pr = pr.max(r.abs());
        }
        // Peaks hold the larger of this block and a decayed previous value.
        self.shared
            .peak_l
            .store(pl.max(self.shared.peak_l.load() * 0.9));
        self.shared
            .peak_r
            .store(pr.max(self.shared.peak_r.load() * 0.9));

        let lost = self.tx.push(recording, self.rate, left, right) as u64;
        if lost > 0 {
            self.shared.dropped.fetch_add(lost, Relaxed);
        }
    }
}

impl RecorderControl {
    /// Starts a recording. Control thread.
    pub fn start(&self, settings: &RecordSettings) -> Result<(), RecordError> {
        let mut inner = self.inner.lock_unpoisoned();
        self.reap_finished(&mut inner);
        if inner.running.is_some() {
            return Err(RecordError::AlreadyRecording);
        }
        let rate = self.shared.rate.load();
        if rate < 1.0 {
            return Err(RecordError::NotPrepared);
        }
        let folder = checked_folder(&settings.folder)?;
        std::fs::create_dir_all(&folder)
            .map_err(|e| RecordError::BadFolder(format!("{}: {e}", folder.display())))?;
        let free = (settings.free_space)(&folder);
        if let Some(free) = free {
            if free < MIN_FREE_BYTES {
                return Err(RecordError::LowDisk(free));
            }
        }
        let stem = match &settings.file_stem {
            Some(s) => sanitise_stem(s),
            None => default_stem(),
        };
        recover_unfinished(&folder);
        let stem = unique_stem(&folder, &stem);
        let path = part_path(&folder, &stem, 1);
        let first = WavOut::create(&settings.open, &path, settings.format, whole_rate(rate))
            .map_err(|e| RecordError::BadFolder(format!("{}: {e}", folder.display())))?;

        let mut rx = inner.rx.take().ok_or(RecordError::AlreadyRecording)?;
        // Frames from before this recording are stale.
        rx.discard();
        let sh = &self.shared;
        sh.dropped.store(0, Relaxed);
        sh.elapsed.store(0.0);
        sh.bytes.store(wav::HEADER_LEN, Relaxed);
        sh.peak_l.store(0.0);
        sh.peak_r.store(0.0);
        sh.low_disk
            .store(free.is_some_and(|f| f < WARN_FREE_BYTES), Relaxed);
        *sh.error.lock_unpoisoned() = None;
        *sh.file.lock_unpoisoned() = Some(first.path.clone());
        sh.parts.store(1, Relaxed);
        sh.state.store(1, Relaxed);

        let stop = Arc::new(AtomicBool::new(false));
        let abort = Arc::new(AtomicBool::new(false));
        let (back_tx, rx_back) = std::sync::mpsc::channel();
        let ctx = writer::Context {
            shared: Arc::clone(&self.shared),
            settings: settings.clone(),
            folder,
            stem,
            feed: rx,
            stop: Arc::clone(&stop),
            abort: Arc::clone(&abort),
            back: back_tx,
        };
        let handle = std::thread::Builder::new()
            .name("om-record-writer".into())
            .spawn(move || writer::run(ctx, first))
            .map_err(RecordError::Io)?;
        inner.running = Some(Running {
            handle,
            stop,
            abort,
            rx_back,
        });
        inner.started += 1;
        sh.recording.store(inner.started, Release);
        Ok(())
    }

    /// Stops, drains the ring, finalises the file(s). Control thread.
    pub fn stop(&self) -> Result<RecordSummary, RecordError> {
        let mut inner = self.inner.lock_unpoisoned();
        let running = inner.running.take().ok_or(RecordError::NotRecording)?;
        self.shared.recording.store(0, Relaxed);
        running.stop.store(true, Relaxed);
        Ok(self.join(&mut inner, running))
    }

    /// Test hook: ends the writer without finalising, as a crash would.
    #[doc(hidden)]
    pub fn crash_for_test(&self) {
        let mut inner = self.inner.lock_unpoisoned();
        if let Some(running) = inner.running.take() {
            self.shared.recording.store(0, Relaxed);
            running.abort.store(true, Relaxed);
            self.join(&mut inner, running);
        }
    }

    fn join(&self, inner: &mut Inner, running: Running) -> RecordSummary {
        let outcome = running.handle.join().unwrap_or_else(|_| writer::Outcome {
            error: Some("the recording writer panicked".into()),
            ..Default::default()
        });
        inner.rx = running.rx_back.recv().ok();
        self.shared.state.store(0, Relaxed);
        RecordSummary {
            files: outcome.files,
            frames: outcome.frames,
            bytes: outcome.bytes,
            dropped_frames: self.shared.dropped.load(Relaxed),
            duration_s: outcome.seconds,
            error: outcome.error,
        }
    }

    /// A writer that stopped itself leaves state Error until `stop` or the next `start` collects it.
    fn reap_finished(&self, inner: &mut Inner) {
        if inner
            .running
            .as_ref()
            .is_some_and(|r| r.handle.is_finished())
        {
            if let Some(running) = inner.running.take() {
                self.join(inner, running);
            }
        }
    }

    /// Lock-free read of the state, for the snapshot and the control timer.
    pub fn state(&self) -> RecordState {
        RecordState::from_u8(self.shared.state.load(Relaxed))
    }

    /// The lock-free part of the status, for [`EngineSnapshot`](om_core::EngineSnapshot).
    pub fn snapshot(&self) -> om_core::RecordSnapshot {
        let state = self.state();
        om_core::RecordSnapshot {
            recording: state == RecordState::Recording,
            failed: state == RecordState::Error,
            elapsed_s: self.shared.elapsed.load(),
            bytes: self.shared.bytes.load(Relaxed),
            dropped_frames: self.shared.dropped.load(Relaxed),
            peak_left: self.shared.peak_l.load(),
            peak_right: self.shared.peak_r.load(),
            low_disk: state == RecordState::Recording && self.shared.low_disk.load(Relaxed),
        }
    }

    pub fn status(&self) -> RecordStatus {
        RecordStatus {
            state: self.state(),
            elapsed_s: self.shared.elapsed.load(),
            bytes: self.shared.bytes.load(Relaxed),
            dropped_frames: self.shared.dropped.load(Relaxed),
            peak_l: self.shared.peak_l.load(),
            peak_r: self.shared.peak_r.load(),
            file: self.shared.file.lock_unpoisoned().clone(),
            parts: self.shared.parts.load(Relaxed),
            low_disk_warning: self.shared.low_disk.load(Relaxed),
            error: self.shared.error.lock_unpoisoned().clone(),
        }
    }
}

/// Rejects empty folders and `..` components (a settings value or a hostile id must not climb out).
fn checked_folder(folder: &Path) -> Result<PathBuf, RecordError> {
    if folder.as_os_str().is_empty() {
        return Err(RecordError::BadFolder("empty path".into()));
    }
    if folder.components().any(|c| c == Component::ParentDir) {
        return Err(RecordError::BadFolder("'..' is not allowed".into()));
    }
    Ok(folder.to_path_buf())
}

fn sanitise_stem(s: &str) -> String {
    let clean: String = s
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(80)
        .collect();
    if clean.is_empty() {
        "OpenMixer".into()
    } else {
        clean
    }
}

/// The integer rate a WAV header holds.
fn whole_rate(rate: f64) -> u32 {
    rate.round() as u32
}

fn part_path(folder: &Path, stem: &str, part: u32) -> PathBuf {
    if part <= 1 {
        folder.join(format!("{stem}.wav"))
    } else {
        folder.join(format!("{stem}-part{part}.wav"))
    }
}

/// Names the files a crash left unfinished (their headers are patched as they grow, so they play).
/// Only this app's own default names are touched.
fn recover_unfinished(folder: &Path) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(finished) = name.to_str().and_then(|n| n.strip_suffix(".part")) else {
            continue;
        };
        if finished.starts_with("OpenMixer-") && finished.ends_with(".wav") {
            // A failure leaves the file as it was, for the next start to try.
            let _ = wav::publish(&folder.join(finished));
        }
    }
}

/// A stem none of whose first two files exist yet, finished or not.
fn unique_stem(folder: &Path, stem: &str) -> String {
    let used = |p: PathBuf| p.exists() || wav::pending_path(&p).exists();
    let taken = |s: &str| used(part_path(folder, s, 1)) || used(part_path(folder, s, 2));
    if !taken(stem) {
        return stem.to_string();
    }
    (1..)
        .map(|n| format!("{stem}-{n}"))
        .find(|s| !taken(s))
        .unwrap_or_else(|| stem.to_string())
}

fn default_stem() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    stem_from_unix(secs)
}

/// `OpenMixer-YYYY-MM-DD-HHMMSS` for a Unix time (UTC; the engine has no time zone database).
pub fn stem_from_unix(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // Civil-from-days (Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "OpenMixer-{y:04}-{m:02}-{d:02}-{:02}{:02}{:02}",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

#[cfg(test)]
mod tests;
