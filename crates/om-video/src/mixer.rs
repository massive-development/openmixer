use crate::frame::BLACK;
use crate::{OutputConfig, VideoFrame};

/// Combines two deck pictures into one opaque output frame.
#[derive(Debug, Clone, Copy, Default)]
pub struct VideoMixer {
    config: OutputConfig,
}

impl VideoMixer {
    #[must_use]
    pub fn new(config: OutputConfig) -> Self {
        Self { config }
    }

    #[must_use]
    pub fn config(&self) -> OutputConfig {
        self.config
    }

    /// The frame shown when no deck has a picture.
    #[must_use]
    pub fn black(&self) -> VideoFrame {
        VideoFrame::filled(self.config.width(), self.config.height(), BLACK)
    }

    /// The even mix of one side's pictures, which must already be fitted to the output;
    /// `None` for no pictures.
    #[must_use]
    pub(crate) fn group(&self, frames: &[VideoFrame]) -> Option<VideoFrame> {
        match frames {
            [] => None,
            [only] => Some(only.clone()),
            [first, rest @ ..] => {
                let mut sum: Vec<u16> = first.data().iter().map(|&c| u16::from(c)).collect();
                for frame in rest {
                    for (total, &c) in sum.iter_mut().zip(frame.data()) {
                        *total += u16::from(c);
                    }
                }
                let n = frames.len() as u16;
                let data = sum.iter().map(|&t| ((t + n / 2) / n) as u8).collect();
                Some(VideoFrame::unchecked(first.width(), first.height(), data))
            }
        }
    }

    /// Letterboxes each input over black; with both, blends `a * (1 - x) + b * x`.
    /// A lone input shows at full strength whatever the crossfader says.
    #[must_use]
    pub fn mix(
        &self,
        a: Option<&VideoFrame>,
        b: Option<&VideoFrame>,
        crossfader: f32,
    ) -> VideoFrame {
        let prepare = |frame: &VideoFrame| {
            frame
                .fitted(self.config.width(), self.config.height())
                .flattened()
        };
        match (a, b) {
            (Some(a), Some(b)) => prepare(a).blend_same_size(&prepare(b), crossfader),
            (Some(only), None) | (None, Some(only)) => prepare(only),
            (None, None) => self.black(),
        }
    }
}
