//! Video mixing in the app: the `video.*` target, the worker that follows the mix, and the latest
//! frame for the preview.
//!
//! `om-video` decodes and mixes; this service owns its lifetime. A worker thread (`om-video`)
//! holds the engine while video is enabled, reads deck positions and the crossfader from the
//! engine snapshot, and renders at the output rate. It never writes engine state beyond the
//! `video.*` status atomics.
//!
//! Threads: `set_param`, `set_prefs`, `reload`, `status`, `frame_raw` and `frame_png` only touch short-lived
//! locks, so they are safe from the window and MIDI threads. [`VideoService::step`] does the
//! decoding and can block for seconds (ffmpeg), so only the worker and tests call it. It is never
//! run on the control loop or the audio thread.

mod renderer;

use om_core::param_id::VideoParam;
use om_core::sync::LockExt;
use om_core::{ParamId, ParamTarget, VideoSnapshot};
use om_engine::{DjEngine, VideoLink};
use om_ui::preferences::VideoPrefs;
use om_ui::settings::VideoHost;
use om_video::{DeckSlot, VideoFrame, DECKS};
use renderer::Renderer;
use std::ffi::OsString;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub use renderer::{VideoDeckState, VideoDeckStatus, VideoInputs};

/// Reads where the decks and the crossfader are.
pub type InputSource = Box<dyn Fn() -> VideoInputs + Send + Sync>;

/// Longest a drop waits for the worker; past it the thread is left to finish its blocked read.
const STOP_WAIT: Duration = Duration::from_secs(2);

/// What the window shows.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct VideoStatus {
    pub enabled: bool,
    /// The clips are open and frames are being rendered.
    pub running: bool,
    pub frames_rendered: u64,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// Decks A to D.
    pub decks: [VideoDeckStatus; DECKS],
    /// Extra help, such as that ffmpeg is missing; empty when there is none.
    pub hint: String,
}

/// Widest and tallest preview PNG. The page shows it small, and a 1080p encode costs about
/// 16 ms and 4 MB a frame.
pub const PREVIEW_MAX: (u32, u32) = (640, 360);

/// The latest frame as a PNG.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoFrameView {
    pub width: u32,
    pub height: u32,
    /// The picture's number: rises when the picture changes, not with every rendered frame.
    pub frame: u64,
    pub png: Vec<u8>,
}

/// `stored` is the last preferences applied; `live` also carries `video.enable`, so editing
/// another setting does not undo what a controller switched.
struct Wanted {
    stored: VideoPrefs,
    live: VideoPrefs,
    reload: u64,
    /// Bumped on every change, so the worker wakes for it.
    revision: u64,
    stop: bool,
}

/// Everything the worker and the control threads share.
struct Core {
    wanted: Mutex<Wanted>,
    changed: Condvar,
    renderer: Mutex<Renderer>,
    status: Mutex<VideoStatus>,
    latest: Mutex<Option<(VideoFrame, u64)>>,
    frames: Mutex<u64>,
    /// The number of the last picture published; it never goes back, so a window cannot
    /// mistake a new picture for the one it has.
    pictures: AtomicU64,
    link: Arc<VideoLink>,
    inputs: InputSource,
}

impl Core {
    fn change(&self, f: impl FnOnce(&mut Wanted)) {
        let mut wanted = self.wanted.lock_unpoisoned();
        f(&mut wanted);
        wanted.revision += 1;
        drop(wanted);
        self.changed.notify_all();
    }

    /// One pass: follow the settings, render, publish. Returns the frame period while enabled.
    fn pass(&self) -> Option<Duration> {
        let mut renderer = self.renderer.lock_unpoisoned();
        let (prefs, reload) = {
            let wanted = self.wanted.lock_unpoisoned();
            (wanted.live.clone(), wanted.reload)
        };
        renderer.reconcile(&prefs, reload);
        let frame = renderer
            .running()
            .then(|| (self.inputs)())
            .and_then(|inputs| renderer.render(inputs));
        let rendered = {
            let mut frames = self.frames.lock_unpoisoned();
            *frames += u64::from(frame.is_some());
            *frames
        };
        self.publish(frame);
        let status = VideoStatus {
            enabled: prefs.enabled,
            running: renderer.running(),
            frames_rendered: rendered,
            width: prefs.width,
            height: prefs.height,
            fps: prefs.fps,
            decks: DeckSlot::ALL.map(|slot| renderer.deck_status(&prefs, slot)),
            hint: renderer.hint().to_owned(),
        };
        self.link.publish(VideoSnapshot {
            enabled: status.enabled,
            frames: rendered,
            ready_a: status.decks[0].ready,
            ready_b: status.decks[1].ready,
            ready_c: status.decks[2].ready,
            ready_d: status.decks[3].ready,
        });
        *self.status.lock_unpoisoned() = status;
        prefs
            .enabled
            .then(|| Duration::from_secs(1) / prefs.fps.max(1))
    }

    /// Keeps the picture's number while the engine returns the same frame, so nothing is sent
    /// twice.
    fn publish(&self, frame: Option<VideoFrame>) {
        let mut latest = self.latest.lock_unpoisoned();
        *latest = frame.map(|frame| match latest.take() {
            Some((shown, number)) if shown.shares_pixels(&frame) => (shown, number),
            _ => (frame, self.pictures.fetch_add(1, Ordering::Relaxed) + 1),
        });
    }

    /// Renders at the output rate, sleeping while disabled, until told to stop.
    fn run(&self) {
        loop {
            let seen = self.wanted.lock_unpoisoned().revision;
            let started = Instant::now();
            let period = self.pass();
            let wanted = self.wanted.lock_unpoisoned();
            let same = |w: &mut Wanted| !w.stop && w.revision == seen;
            let wanted = match period {
                Some(period) => {
                    let left = period.saturating_sub(started.elapsed());
                    self.changed
                        .wait_timeout_while(wanted, left, same)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0
                }
                None => self
                    .changed
                    .wait_while(wanted, same)
                    .unwrap_or_else(PoisonError::into_inner),
            };
            if wanted.stop {
                return;
            }
        }
    }
}

struct Worker {
    handle: JoinHandle<()>,
    /// Disconnects when the thread ends.
    ended: Receiver<()>,
}

/// The `video.*` target and the owner of the worker thread.
pub struct VideoService {
    core: Arc<Core>,
    worker: Mutex<Option<Worker>>,
}

impl VideoService {
    /// A service following `engine`'s decks and crossfader. Nothing is opened before
    /// [`VideoService::start`].
    pub fn new(engine: &Arc<DjEngine>, prefs: &VideoPrefs) -> Arc<Self> {
        let source = Arc::clone(engine);
        let inputs: InputSource = Box::new(move || VideoInputs::from_snapshot(&source.snapshot()));
        Self::with_inputs(engine.video_link(), inputs, prefs)
    }

    /// As [`VideoService::new`] with another source of deck positions, for tests.
    pub fn with_inputs(link: Arc<VideoLink>, inputs: InputSource, prefs: &VideoPrefs) -> Arc<Self> {
        let status = VideoStatus {
            enabled: prefs.enabled,
            width: prefs.width,
            height: prefs.height,
            fps: prefs.fps,
            ..VideoStatus::default()
        };
        let core = Core {
            wanted: Mutex::new(Wanted {
                stored: prefs.clone(),
                live: prefs.clone(),
                reload: 0,
                revision: 0,
                stop: false,
            }),
            changed: Condvar::new(),
            renderer: Mutex::default(),
            status: Mutex::new(status),
            latest: Mutex::new(None),
            frames: Mutex::new(0),
            pictures: AtomicU64::new(0),
            link,
            inputs,
        };
        Arc::new(Self {
            core: Arc::new(core),
            worker: Mutex::new(None),
        })
    }

    /// Uses this ffmpeg instead of `OPENMIXER_FFMPEG` / `PATH`. Call before [`VideoService::start`].
    pub fn set_ffmpeg_binary(&self, binary: impl Into<OsString>) {
        self.core
            .renderer
            .lock_unpoisoned()
            .set_ffmpeg_binary(binary.into());
    }

    /// Starts the worker thread; a second call does nothing.
    pub fn start(&self) {
        let mut worker = self.worker.lock_unpoisoned();
        if worker.is_some() {
            return;
        }
        self.core.change(|w| w.stop = false);
        let core = Arc::clone(&self.core);
        let (alive, ended): (Sender<()>, _) = channel();
        let spawned = std::thread::Builder::new()
            .name("om-video".into())
            .spawn(move || {
                let _alive = alive;
                core.run();
            });
        match spawned {
            Ok(handle) => *worker = Some(Worker { handle, ended }),
            Err(error) => tracing::warn!(%error, "video worker"),
        }
    }

    /// Stops the worker. True when it was joined; false when none ran or it was still blocked
    /// after the wait, in which case it ends on its own.
    pub fn stop(&self) -> bool {
        let Some(worker) = self.worker.lock_unpoisoned().take() else {
            return false;
        };
        self.core.change(|w| w.stop = true);
        match worker.ended.recv_timeout(STOP_WAIT) {
            Err(RecvTimeoutError::Disconnected) => worker.handle.join().is_ok(),
            _ => {
                tracing::warn!("video worker is still decoding; not waiting for it");
                false
            }
        }
    }

    /// One worker pass. It can block on decoding, so only tests call it besides the worker.
    pub fn step(&self) {
        self.core.pass();
    }

    /// New settings from the page. The enable switch only overrides the live one when it changed.
    pub fn set_prefs(&self, prefs: &VideoPrefs) {
        self.core.change(|w| {
            let enabled = if prefs.enabled == w.stored.enabled {
                w.live.enabled
            } else {
                prefs.enabled
            };
            w.stored.clone_from(prefs);
            w.live.clone_from(prefs);
            w.live.enabled = enabled;
        });
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.core.change(|w| w.live.enabled = enabled);
    }

    /// Reopens the configured clips. Ignored while video is off.
    pub fn reload(&self) {
        self.core.change(|w| {
            if w.live.enabled {
                w.reload += 1;
            }
        });
    }

    /// The settings in force, `video.enable` changes included.
    pub fn live_prefs(&self) -> VideoPrefs {
        self.core.wanted.lock_unpoisoned().live.clone()
    }

    pub fn status(&self) -> VideoStatus {
        let enabled = self.core.wanted.lock_unpoisoned().live.enabled;
        let mut status = self.core.status.lock_unpoisoned().clone();
        status.enabled = enabled;
        status
    }

    /// The latest frame and its picture number, unencoded; `None` before the first frame and while
    /// disabled. The pixels are shared, so this is cheap and no lock is held afterwards.
    pub fn frame_raw(&self) -> Option<(VideoFrame, u64)> {
        if !self.core.wanted.lock_unpoisoned().live.enabled {
            return None;
        }
        self.core.latest.lock_unpoisoned().clone()
    }

    /// The latest frame as a preview PNG, scaled down to fit [`PREVIEW_MAX`] and encoded on
    /// the caller's thread, which must not be the window's; `None` before the first frame and
    /// while disabled.
    pub fn frame_png(&self) -> Option<VideoFrameView> {
        // Encoding after the clone does not hold up the worker.
        let (frame, number) = self.frame_raw()?;
        let frame = preview_size(frame);
        match frame.to_png() {
            Ok(png) => Some(VideoFrameView {
                width: frame.width(),
                height: frame.height(),
                frame: number,
                png,
            }),
            Err(error) => {
                tracing::warn!(%error, "video preview");
                None
            }
        }
    }
}

/// The frame scaled down to fit [`PREVIEW_MAX`], keeping its shape; smaller ones are untouched.
fn preview_size(frame: VideoFrame) -> VideoFrame {
    let ((width, height), (max_w, max_h)) = ((frame.width(), frame.height()), PREVIEW_MAX);
    if width <= max_w && height <= max_h {
        return frame;
    }
    let scale = (f64::from(max_w) / f64::from(width)).min(f64::from(max_h) / f64::from(height));
    let size = |n: u32| ((f64::from(n) * scale).round() as u32).max(1);
    frame.fit(size(width), size(height)).unwrap_or(frame)
}

impl Drop for VideoService {
    fn drop(&mut self) {
        self.stop();
    }
}

impl ParamTarget for VideoService {
    fn set_param(&self, id: &ParamId, value: f64) -> bool {
        let ParamId::Video(p) = id else {
            return false;
        };
        if value.is_finite() {
            match p {
                VideoParam::Enable => self.set_enabled(value >= 0.5),
                VideoParam::Reload => {
                    if value >= 0.5 {
                        self.reload();
                    }
                }
            }
        }
        true
    }
}

/// Lets the Video page push edits into the service.
pub struct AppVideoHost(pub Arc<VideoService>);

impl VideoHost for AppVideoHost {
    fn apply(&mut self, prefs: &VideoPrefs) {
        self.0.set_prefs(prefs);
    }
}

#[cfg(test)]
mod tests;
