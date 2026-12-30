//! Decodes one clip on its own thread, so a seek never holds up the other decks. Asking for a frame
//! never blocks: it answers from the cache, else with the frame shown before, and tells the thread
//! what to decode.

use std::ffi::OsString;
use std::path::Path;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use super::cache::FrameCache;
use super::plan::{Demand, Position, Step};
use super::process::probe;
use super::{FfmpegSource, SKIP_SECONDS};
use crate::{ClipLength, ClipMetadata, VideoError, VideoFrame, VideoSource};

/// Longest a drop waits for the thread; past it the thread ends on its own after its read.
const STOP_WAIT: Duration = Duration::from_millis(500);
/// A container this short may be a single picture, which only decoding can tell.
const SHORT_FRAMES: u64 = 2;

#[derive(Debug)]
struct State {
    cache: FrameCache,
    wanted: Option<u64>,
    reverse: bool,
    /// The exact length, once a stream has reached the end.
    length: Option<u64>,
    /// The length the container states, which may be off.
    hint: Option<u64>,
    still: bool,
    /// Lowest index known to be past the end.
    past_end: u64,
    need_length: bool,
    failed: Option<VideoError>,
    stop: bool,
}

impl State {
    fn known_length(&self) -> Option<u64> {
        self.length.or(self.hint)
    }

    fn demand(&self, skip: u64) -> Demand {
        Demand {
            wanted: self.wanted,
            reverse: self.reverse,
            end: self.known_length().unwrap_or(u64::MAX).min(self.past_end),
            need_length: self.need_length,
            skip,
        }
    }

    /// Takes over what the decoder has learnt about the clip.
    fn learn(&mut self, decoder: &FfmpegSource) {
        self.failed.clone_from(&decoder.failed);
        self.length = decoder.length.or(self.length);
        self.still |= decoder.still;
        self.past_end = self.past_end.min(decoder.past_end);
        if self.hint.is_some_and(|hint| hint > self.past_end) {
            self.hint = None;
        }
        self.need_length &= self.length.is_none();
        self.need_length |= self.length.is_none() && self.past_end != u64::MAX;
    }
}

#[derive(Debug)]
struct Shared {
    state: Mutex<State>,
    wake: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A video file decoded in the background.
#[derive(Debug)]
pub struct BackgroundSource {
    shared: Arc<Shared>,
    fps: f64,
    /// Frames a jump backwards may be and still count as reverse play.
    reverse_step: u64,
    /// The frame last handed out, shown while the wanted one is being decoded.
    held: Option<VideoFrame>,
    /// The last request had no picture to give yet.
    pending: bool,
    thread: Option<JoinHandle<()>>,
    /// Disconnects when the thread ends.
    ended: Receiver<()>,
}

impl BackgroundSource {
    /// Starts decoding `path`; as [`FfmpegSource::open`], but no call on the result blocks.
    pub fn open(path: &Path, width: u32, height: u32, fps: f64) -> Result<Self, VideoError> {
        Self::spawn(FfmpegSource::open(path, width, height, fps)?)
    }

    /// As [`BackgroundSource::open`] with an explicit ffmpeg executable.
    pub fn with_binary(
        binary: impl Into<OsString>,
        path: &Path,
        width: u32,
        height: u32,
        fps: f64,
    ) -> Result<Self, VideoError> {
        Self::spawn(FfmpegSource::with_binary(binary, path, width, height, fps)?)
    }

    /// Moves a prepared source onto its own thread.
    pub fn spawn(decoder: FfmpegSource) -> Result<Self, VideoError> {
        let request = &decoder.request;
        let fps = request.fps;
        let frame_bytes = request.width as usize * request.height as usize * 4;
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                cache: FrameCache::for_frame_bytes(frame_bytes),
                wanted: None,
                reverse: false,
                length: None,
                hint: None,
                still: false,
                past_end: u64::MAX,
                need_length: false,
                failed: None,
                stop: false,
            }),
            wake: Condvar::new(),
        });
        let (alive, ended) = mpsc::channel::<()>();
        let theirs = Arc::clone(&shared);
        let thread = thread::Builder::new()
            .name("om-video-decode".into())
            .spawn(move || {
                let _alive = alive;
                run(decoder, &theirs);
            })
            .map_err(|e| VideoError::FfmpegFailed(format!("cannot start a decode thread: {e}")))?;
        Ok(Self {
            shared,
            fps,
            reverse_step: (fps / 4.0).ceil() as u64,
            held: None,
            pending: false,
            thread: Some(thread),
            ended,
        })
    }
}

impl VideoSource for BackgroundSource {
    fn metadata(&self) -> ClipMetadata {
        let state = self.shared.lock();
        let length = if state.still {
            ClipLength::Still
        } else {
            state
                .known_length()
                .map_or(ClipLength::Unknown, ClipLength::Frames)
        };
        ClipMetadata {
            length,
            fps: self.fps,
        }
    }

    fn frame_at(&mut self, index: u64) -> Result<Option<VideoFrame>, VideoError> {
        self.pending = false;
        let mut state = self.shared.lock();
        if let Some(error) = &state.failed {
            return Err(error.clone());
        }
        let index = if state.still { 0 } else { index };
        if !state.still && state.known_length().is_some_and(|n| index >= n) {
            return Ok(None);
        }
        if state.wanted != Some(index) {
            if let Some(before) = state.wanted {
                // A small step back is reverse play; a large one is a loop or a jump.
                state.reverse = index < before && before - index <= self.reverse_step;
            }
            state.wanted = Some(index);
            self.shared.wake.notify_one();
        }
        if let Some(frame) = state.cache.get(index) {
            self.held = Some(frame.clone());
        }
        self.pending = self.held.is_none();
        Ok(self.held.clone())
    }

    fn is_pending(&self) -> bool {
        self.pending
    }
}

impl Drop for BackgroundSource {
    fn drop(&mut self) {
        self.shared.lock().stop = true;
        self.shared.wake.notify_one();
        let gone = matches!(
            self.ended.recv_timeout(STOP_WAIT),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
        if let Some(thread) = self.thread.take().filter(|_| gone) {
            if thread.join().is_err() {
                tracing::warn!("video decode thread panicked");
            }
        }
    }
}

/// Reads what the container states before anything is asked for.
fn inspect(decoder: &mut FfmpegSource, shared: &Shared) {
    let found = probe(&decoder.request, decoder.timeout);
    let fps = decoder.request.fps;
    let frames = found
        .seconds
        .map(|s| (s * fps).round() as u64)
        .filter(|n| *n > 0);
    let mut state = shared.lock();
    if found.image {
        // One picture, however many frames ffmpeg would repeat it for.
        state.still = true;
        state.length = Some(1);
        decoder.still = true;
    } else {
        state.hint = frames.filter(|n| *n > SHORT_FRAMES);
        state.need_length = frames.is_some_and(|n| n <= SHORT_FRAMES);
    }
}

fn run(mut decoder: FfmpegSource, shared: &Shared) {
    inspect(&mut decoder, shared);
    let skip = (decoder.request.fps * SKIP_SECONDS).ceil() as u64;
    loop {
        let step = {
            let mut state = shared.lock();
            if state.stop {
                return;
            }
            let position = decoder.stream.as_ref().map(|s| Position {
                start: s.start_index(),
                next: s.next_index(),
            });
            let step = match &state.failed {
                Some(_) => Step::Idle,
                None => state.demand(skip).plan(&state.cache, position),
            };
            if step == Step::Idle {
                drop(
                    shared
                        .wake
                        .wait(state)
                        .unwrap_or_else(PoisonError::into_inner),
                );
                continue;
            }
            state.need_length &= state.length.is_none();
            step
        };
        let result = match step {
            Step::Restart(at) => decoder.restart(at).map(|()| None),
            _ => decoder.read(),
        };
        let result = decoder.guard(result);
        let mut state = shared.lock();
        state.learn(&decoder);
        if let Ok(Some((index, frame))) = result {
            let (at, reverse) = (state.wanted.unwrap_or(index), state.reverse);
            state.cache.insert(index, frame, at, reverse);
        }
    }
}
