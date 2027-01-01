//! Container video through the `ffmpeg` executable; nothing is linked. [`FfmpegSource`] blocks the
//! calling thread for at most the frame timeout per frame; [`BackgroundSource`] runs it on a
//! thread of its own, which is what the engine uses.

mod background;
mod cache;
mod plan;
mod process;

use std::ffi::OsString;
use std::path::Path;
use std::time::Duration;

pub use self::background::BackgroundSource;
use self::process::{Request, Stream};
use super::{check_fps, ClipLength, ClipMetadata, VideoSource};
use crate::frame::byte_len;
use crate::{VideoError, VideoFrame};

/// Longest wait for one frame, including ffmpeg's start-up and seek.
const FRAME_TIMEOUT: Duration = Duration::from_secs(5);
/// Forward jumps up to this many seconds are read through instead of restarting.
const SKIP_SECONDS: f64 = 2.0;
/// Backstop against a stream that never ends.
const MAX_FRAMES: u64 = 1 << 20;

/// A video file decoded to frames of a fixed size and rate.
#[derive(Debug)]
pub struct FfmpegSource {
    request: Request,
    timeout: Duration,
    stream: Option<Stream>,
    last: Option<(u64, VideoFrame)>,
    length: Option<u64>,
    /// Lowest index known to be past the end.
    past_end: u64,
    /// The stream ended after exactly one frame: a picture, not a clip.
    still: bool,
    failed: Option<VideoError>,
}

/// `OPENMIXER_FFMPEG` when set and non-empty, else `ffmpeg` from `PATH`.
fn default_binary() -> OsString {
    match std::env::var_os("OPENMIXER_FFMPEG") {
        Some(v) if !v.is_empty() => v,
        _ => OsString::from("ffmpeg"),
    }
}

impl FfmpegSource {
    /// Prepares a clip; ffmpeg starts on the first frame request.
    pub fn open(path: &Path, width: u32, height: u32, fps: f64) -> Result<Self, VideoError> {
        Self::with_binary(default_binary(), path, width, height, fps)
    }

    /// As [`FfmpegSource::open`] with an explicit ffmpeg executable.
    pub fn with_binary(
        binary: impl Into<OsString>,
        path: &Path,
        width: u32,
        height: u32,
        fps: f64,
    ) -> Result<Self, VideoError> {
        byte_len(width, height)?;
        let info = std::fs::metadata(path).map_err(|e| VideoError::io(path, &e))?;
        if !info.is_file() {
            return Err(VideoError::InvalidConfig("video clip must be a file"));
        }
        Ok(Self {
            request: Request {
                binary: binary.into(),
                path: path.to_owned(),
                width,
                height,
                fps: check_fps(fps)?,
            },
            timeout: FRAME_TIMEOUT,
            stream: None,
            last: None,
            length: None,
            past_end: u64::MAX,
            still: false,
            failed: None,
        })
    }

    /// Changes the longest wait for one frame.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    fn is_past_end(&self, index: u64) -> bool {
        index >= self.past_end || self.length.is_some_and(|n| index >= n)
    }

    /// Starts a new stream at `index`.
    fn restart(&mut self, index: u64) -> Result<(), VideoError> {
        // Dropping first kills the old child before a new one starts.
        self.stream = None;
        self.stream = Some(Stream::start(&self.request, index)?);
        Ok(())
    }

    /// Keeps the running stream when `index` is at or shortly after its position.
    fn seek(&mut self, index: u64) -> Result<(), VideoError> {
        let skip = (self.request.fps * SKIP_SECONDS).ceil() as u64;
        let reachable = self
            .stream
            .as_ref()
            .is_some_and(|s| index >= s.next_index() && index - s.next_index() <= skip);
        if !reachable {
            self.restart(index)?;
        }
        Ok(())
    }

    /// The next frame of the running stream with its index, or `None` once it has ended.
    fn read(&mut self) -> Result<Option<(u64, VideoFrame)>, VideoError> {
        let Some(stream) = self.stream.as_mut() else {
            return Ok(None);
        };
        let index = stream.next_index();
        if index >= MAX_FRAMES {
            return Err(VideoError::FfmpegFailed("the video is too long".into()));
        }
        match stream.next_frame(self.timeout)? {
            Some(frame) => Ok(Some((index, frame))),
            None => self.finish().map(|()| None),
        }
    }

    /// Records what a cleanly ended stream says about the clip length.
    fn finish(&mut self) -> Result<(), VideoError> {
        let Some(stream) = self.stream.take() else {
            return Ok(());
        };
        let (start, end) = (stream.start_index(), stream.next_index());
        if end > start {
            self.length = Some(end);
            self.still |= start == 0 && end == 1;
        } else if start > 0 {
            self.past_end = self.past_end.min(start);
        } else {
            return Err(VideoError::FfmpegFailed("the file has no video".into()));
        }
        Ok(())
    }

    fn read_until(&mut self, index: u64) -> Result<Option<VideoFrame>, VideoError> {
        self.seek(index)?;
        while let Some((at, frame)) = self.read()? {
            if at == index {
                self.last = Some((at, frame.clone()));
                return Ok(Some(frame));
            }
        }
        Ok(None)
    }

    /// Reads the running stream (or one from the start) to its end.
    fn drain(&mut self) -> Result<(), VideoError> {
        if self.stream.is_none() {
            self.stream = Some(Stream::start(&self.request, 0)?);
        }
        while self.read()?.is_some() {}
        Ok(())
    }

    /// A failure stops the source for good, so a broken clip is not respawned every tick.
    fn guard<T>(&mut self, result: Result<T, VideoError>) -> Result<T, VideoError> {
        if let Err(error) = &result {
            tracing::warn!(path = %self.request.path.display(), %error, "video clip failed");
            self.stream = None;
            self.failed = Some(error.clone());
        }
        result
    }

    fn check_failed(&self) -> Result<(), VideoError> {
        self.failed.clone().map_or(Ok(()), Err)
    }
}

impl VideoSource for FfmpegSource {
    fn metadata(&self) -> ClipMetadata {
        let length = if self.still {
            ClipLength::Still
        } else {
            self.length.map_or(ClipLength::Unknown, ClipLength::Frames)
        };
        ClipMetadata {
            length,
            fps: self.request.fps,
        }
    }

    fn frame_at(&mut self, index: u64) -> Result<Option<VideoFrame>, VideoError> {
        self.check_failed()?;
        let index = if self.still { 0 } else { index };
        match &self.last {
            Some((at, frame)) if *at == index => return Ok(Some(frame.clone())),
            _ if self.is_past_end(index) => return Ok(None),
            _ => {}
        }
        let result = self.read_until(index);
        self.guard(result)
    }

    fn resolve_length(&mut self) -> Result<ClipLength, VideoError> {
        self.check_failed()?;
        // A stream that started past the end yields nothing, so a second pass from 0 may be needed.
        for _ in 0..2 {
            if self.length.is_none() {
                let result = self.drain();
                self.guard(result)?;
            }
        }
        Ok(self.metadata().length)
    }
}
