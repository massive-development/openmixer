//! `om-video`: clean-room video mixing that follows the mix.
//!
//! Frames are straight-alpha RGBA8. Everything here runs on a control or worker thread, never the
//! audio thread: decoding allocates, and the ffmpeg source blocks on a subprocess.

mod config;
mod engine;
mod error;
mod fit;
mod frame;
mod i420;
mod mixer;
mod png_codec;
mod source;
mod sync;

pub use config::OutputConfig;
pub use engine::{ClipConfig, DeckInput, DeckSlot, DeckStatus, FadeSide, VideoEngine, DECKS};
pub use error::VideoError;
pub use frame::{VideoFrame, MAX_HEIGHT, MAX_WIDTH};
pub use mixer::VideoMixer;
pub use source::{
    BackgroundSource, ClipLength, ClipMetadata, FfmpegSource, PngSource, VideoSource, MAX_FPS,
};
pub use sync::clip_frame_index;
