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
