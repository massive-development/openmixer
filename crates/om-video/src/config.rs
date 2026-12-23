use crate::source::check_fps;
use crate::VideoError;

/// Size and rate of the mixed output.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OutputConfig {
    width: u32,
    height: u32,
    fps: f64,
}

impl Default for OutputConfig {
    fn default() -> Self {
        Self {
            width: 640,
            height: 360,
            fps: 30.0,
        }
    }
}

impl OutputConfig {
    /// Width `16..=3840`, height `16..=2160`, rate above 0 and at most 240.
    pub fn new(width: u32, height: u32, fps: f64) -> Result<Self, VideoError> {
        if !(16..=3840).contains(&width) || !(16..=2160).contains(&height) {
            return Err(VideoError::InvalidDimensions { width, height });
        }
        Ok(Self {
            width,
            height,
            fps: check_fps(fps)?,
        })
    }

    #[must_use]
    pub fn width(&self) -> u32 {
        self.width
    }

    #[must_use]
    pub fn height(&self) -> u32 {
        self.height
    }

    #[must_use]
    pub fn fps(&self) -> f64 {
        self.fps
    }
}
