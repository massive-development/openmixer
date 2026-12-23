use std::path::{Path, PathBuf};

/// Cloneable so a source or deck can keep reporting the failure that stopped it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum VideoError {
    #[error("invalid frame size {width}x{height}")]
    InvalidDimensions { width: u32, height: u32 },
    #[error("pixel buffer holds {actual} bytes, expected {expected}")]
    BufferLength { expected: usize, actual: usize },
    #[error("invalid video setting: {0}")]
    InvalidConfig(&'static str),
    #[error("cannot read {}: {message}", path.display())]
    Io { path: PathBuf, message: String },
    #[error("bad PNG: {0}")]
    Png(String),
    #[error("no PNG files in {}", .0.display())]
    EmptySequence(PathBuf),
    #[error("the ffmpeg executable was not found (set OPENMIXER_FFMPEG to its path)")]
    FfmpegMissing,
    #[error("ffmpeg could not decode the video: {0}")]
    FfmpegFailed(String),
}

impl VideoError {
    pub(crate) fn io(path: &Path, error: &std::io::Error) -> Self {
        Self::Io {
            path: path.to_owned(),
            message: error.to_string(),
        }
    }
}
