mod ffmpeg;
mod sequence;

pub use ffmpeg::{BackgroundSource, FfmpegSource};
pub use sequence::PngSource;

use crate::{VideoError, VideoFrame};

/// Highest clip or output frame rate accepted.
pub const MAX_FPS: f64 = 240.0;

/// How many frames a clip has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipLength {
    /// One picture that never ends.
    Still,
    Frames(u64),
    /// A stream whose end has not been reached yet.
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClipMetadata {
    pub length: ClipLength,
    pub fps: f64,
}

/// A clip that can be asked for any frame by index.
pub trait VideoSource: Send {
    fn metadata(&self) -> ClipMetadata;

    /// The frame at `index`, or `None` past the end of the clip. A source that decodes in the
    /// background answers with the frame it has while the wanted one is on its way.
    fn frame_at(&mut self, index: u64) -> Result<Option<VideoFrame>, VideoError>;

    /// The last [`VideoSource::frame_at`] gave nothing only because nothing is decoded yet.
    fn is_pending(&self) -> bool {
        false
    }

    /// Finds the length of a clip that does not know it yet; may block while it reads.
    fn resolve_length(&mut self) -> Result<ClipLength, VideoError> {
        Ok(self.metadata().length)
    }
}

pub(crate) fn check_fps(fps: f64) -> Result<f64, VideoError> {
    if fps.is_finite() && fps > 0.0 && fps <= MAX_FPS {
        Ok(fps)
    } else {
        Err(VideoError::InvalidConfig(
            "frame rate must be above 0 and at most 240",
        ))
    }
}
