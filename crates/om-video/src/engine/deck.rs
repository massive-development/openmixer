use std::ffi::OsString;
use std::path::PathBuf;

use crate::{
    clip_frame_index, BackgroundSource, ClipLength, OutputConfig, PngSource, VideoError,
    VideoFrame, VideoSource,
};

/// A clip assigned to a deck.
#[derive(Debug, Clone, PartialEq)]
pub struct ClipConfig {
    pub path: PathBuf,
    /// Deck position at which the first frame shows.
    pub offset_seconds: f64,
    pub loop_clip: bool,
    /// Rate of an image sequence; `None` uses the output rate. Ignored for video files.
    pub sequence_fps: Option<f64>,
}

impl ClipConfig {
    /// A clip starting at position 0, played once.
    #[must_use]
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            offset_seconds: 0.0,
            loop_clip: false,
            sequence_fps: None,
        }
    }
}

/// What a deck did on the last tick.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum DeckStatus {
    #[default]
    Empty,
    /// A clip is loaded but the deck gave no position.
    Idle,
    /// The first picture is still being decoded.
    Loading,
    /// The position is before the clip's offset.
    Waiting,
    Showing {
        frame: u64,
    },
    Ended,
    Failed(VideoError),
}

pub(super) fn open(
    clip: &ClipConfig,
    output: OutputConfig,
    ffmpeg: Option<&OsString>,
) -> Result<Box<dyn VideoSource>, VideoError> {
    if !clip.offset_seconds.is_finite() {
        return Err(VideoError::InvalidConfig("clip offset must be finite"));
    }
    let path = clip.path.as_path();
    let png = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("png"));
    if png || path.is_dir() {
        let fps = clip.sequence_fps.unwrap_or(output.fps());
        return Ok(Box::new(PngSource::open(path, fps)?));
    }
    let (w, h, fps) = (output.width(), output.height(), output.fps());
    let source = match ffmpeg {
        Some(binary) => BackgroundSource::with_binary(binary, path, w, h, fps)?,
        None => BackgroundSource::open(path, w, h, fps)?,
    };
    Ok(Box::new(source))
}

#[derive(Default)]
pub(super) struct Deck {
    source: Option<Box<dyn VideoSource>>,
    offset_seconds: f64,
    loop_clip: bool,
    status: DeckStatus,
    /// The last scaled picture, so a still is not rescaled on every tick.
    fitted: Option<(VideoFrame, VideoFrame)>,
}

impl Deck {
    pub fn new(source: Box<dyn VideoSource>, offset_seconds: f64, loop_clip: bool) -> Self {
        Self {
            source: Some(source),
            offset_seconds,
            loop_clip,
            status: DeckStatus::Idle,
            fitted: None,
        }
    }

    pub fn failed(error: VideoError) -> Self {
        Self {
            status: DeckStatus::Failed(error),
            ..Self::default()
        }
    }

    pub fn set_timing(&mut self, offset_seconds: f64, loop_clip: bool) {
        self.offset_seconds = offset_seconds;
        self.loop_clip = loop_clip;
    }

    pub fn status(&self) -> &DeckStatus {
        &self.status
    }

    /// The deck's picture at `position`, scaled to the output and opaque.
    pub fn fitted_frame(
        &mut self,
        position: Option<f64>,
        output: OutputConfig,
    ) -> Option<VideoFrame> {
        let frame = self.frame(position)?;
        if let Some((source, fitted)) = &self.fitted {
            if source.shares_pixels(&frame) {
                return Some(fitted.clone());
            }
        }
        let fitted = frame.fitted(output.width(), output.height()).flattened();
        self.fitted = Some((frame, fitted.clone()));
        Some(fitted)
    }

    fn frame(&mut self, position: Option<f64>) -> Option<VideoFrame> {
        // A failed load has no source and keeps its error.
        self.source.as_ref()?;
        let Some(position) = position else {
            self.status = DeckStatus::Idle;
            return None;
        };
        let (status, frame) = match self.fetch(position) {
            Ok(Fetched::Frame(index, frame)) => (DeckStatus::Showing { frame: index }, Some(frame)),
            Ok(Fetched::Pending) => (DeckStatus::Loading, None),
            Ok(Fetched::Missed) if position < self.offset_seconds => (DeckStatus::Waiting, None),
            Ok(Fetched::Missed) => (DeckStatus::Ended, None),
            Err(error) => (DeckStatus::Failed(error), None),
        };
        self.status = status;
        frame
    }

    fn fetch(&mut self, position: f64) -> Result<Fetched, VideoError> {
        let (offset, looping) = (self.offset_seconds, self.loop_clip);
        let Some(source) = self.source.as_mut() else {
            return Ok(Fetched::Missed);
        };
        let first = fetch_once(source.as_mut(), position, offset, looping)?;
        if !matches!(first, Fetched::Missed) || position < offset {
            return Ok(first);
        }
        // The end may only just have been found: a loop wraps, and a one-frame clip is a still.
        // Only a loop asks a source to find its length, which may read the whole file.
        let length = if looping {
            source.resolve_length()?
        } else {
            source.metadata().length
        };
        match length {
            ClipLength::Still => fetch_once(source.as_mut(), position, offset, looping),
            ClipLength::Frames(_) if looping => {
                fetch_once(source.as_mut(), position, offset, looping)
            }
            _ => Ok(first),
        }
    }
}

/// What one request to a source came to.
enum Fetched {
    Frame(u64, VideoFrame),
    Pending,
    /// Nothing shows at this position.
    Missed,
}

fn fetch_once(
    source: &mut dyn VideoSource,
    position: f64,
    offset: f64,
    looping: bool,
) -> Result<Fetched, VideoError> {
    let meta = source.metadata();
    let count = match meta.length {
        ClipLength::Still => None,
        ClipLength::Frames(n) => Some(n),
        ClipLength::Unknown => Some(u64::MAX),
    };
    let Some(index) = clip_frame_index(position, offset, meta.fps, count, looping) else {
        return Ok(Fetched::Missed);
    };
    Ok(match source.frame_at(index)? {
        Some(frame) => Fetched::Frame(index, frame),
        None if source.is_pending() => Fetched::Pending,
        None => Fetched::Missed,
    })
}
