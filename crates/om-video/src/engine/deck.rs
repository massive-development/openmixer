use std::ffi::OsString;
use std::path::PathBuf;

use crate::{
    clip_frame_index, ClipLength, FfmpegSource, OutputConfig, PngSource, VideoError, VideoFrame,
    VideoSource,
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
        Some(binary) => FfmpegSource::with_binary(binary, path, w, h, fps)?,
        None => FfmpegSource::open(path, w, h, fps)?,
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
            Ok(Some((index, frame))) => (DeckStatus::Showing { frame: index }, Some(frame)),
            Ok(None) if position < self.offset_seconds => (DeckStatus::Waiting, None),
            Ok(None) => (DeckStatus::Ended, None),
            Err(error) => (DeckStatus::Failed(error), None),
        };
        self.status = status;
        frame
    }

    fn fetch(&mut self, position: f64) -> Result<Option<(u64, VideoFrame)>, VideoError> {
        let (offset, looping) = (self.offset_seconds, self.loop_clip);
        let Some(source) = self.source.as_mut() else {
            return Ok(None);
        };
        let first = fetch_once(source.as_mut(), position, offset, looping)?;
        // A stream of unknown length only reveals its end by running out; then the loop can wrap.
        let ran_out = first.is_none() && looping && position >= offset;
        if !ran_out || source.resolve_length()? == ClipLength::Unknown {
            return Ok(first);
        }
        fetch_once(source.as_mut(), position, offset, looping)
    }
}

fn fetch_once(
    source: &mut dyn VideoSource,
    position: f64,
    offset: f64,
    looping: bool,
) -> Result<Option<(u64, VideoFrame)>, VideoError> {
    let meta = source.metadata();
    let count = match meta.length {
        ClipLength::Still => None,
        ClipLength::Frames(n) => Some(n),
        ClipLength::Unknown => Some(u64::MAX),
    };
    let Some(index) = clip_frame_index(position, offset, meta.fps, count, looping) else {
        return Ok(None);
    };
    Ok(source.frame_at(index)?.map(|frame| (index, frame)))
}
