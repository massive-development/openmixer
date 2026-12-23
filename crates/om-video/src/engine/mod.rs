//! Two video decks and the mixer. Owned by one control or worker thread.

mod deck;

pub use deck::{ClipConfig, DeckStatus};

use std::ffi::OsString;

use self::deck::Deck;
use crate::{OutputConfig, VideoError, VideoFrame, VideoMixer, VideoSource};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeckSide {
    A,
    B,
}

/// Follows two deck positions and keeps the latest mixed frame.
pub struct VideoEngine {
    mixer: VideoMixer,
    ffmpeg: Option<OsString>,
    decks: [Deck; 2],
    last: VideoFrame,
}

impl VideoEngine {
    #[must_use]
    pub fn new(config: OutputConfig) -> Self {
        let mixer = VideoMixer::new(config);
        Self {
            last: mixer.black(),
            mixer,
            ffmpeg: None,
            decks: Default::default(),
        }
    }

    /// Uses this ffmpeg instead of `OPENMIXER_FFMPEG` / `PATH` for clips loaded afterwards.
    #[must_use]
    pub fn with_ffmpeg_binary(mut self, binary: impl Into<OsString>) -> Self {
        self.ffmpeg = Some(binary.into());
        self
    }

    #[must_use]
    pub fn config(&self) -> OutputConfig {
        self.mixer.config()
    }

    /// Loads a clip: a folder or `.png` file as images, anything else through ffmpeg.
    /// On error the deck is left empty with the error as its status.
    pub fn load(&mut self, side: DeckSide, clip: &ClipConfig) -> Result<(), VideoError> {
        let opened = deck::open(clip, self.mixer.config(), self.ffmpeg.as_ref());
        let deck = self.deck_mut(side);
        match opened {
            Ok(source) => {
                *deck = Deck::new(source, clip.offset_seconds, clip.loop_clip);
                Ok(())
            }
            Err(error) => {
                *deck = Deck::failed(error.clone());
                Err(error)
            }
        }
    }

    /// Puts any source on a deck.
    pub fn load_source(
        &mut self,
        side: DeckSide,
        source: Box<dyn VideoSource>,
        offset_seconds: f64,
        loop_clip: bool,
    ) {
        *self.deck_mut(side) = Deck::new(source, offset_seconds, loop_clip);
    }

    pub fn unload(&mut self, side: DeckSide) {
        *self.deck_mut(side) = Deck::default();
    }

    /// Re-times a loaded clip without reopening it.
    pub fn set_timing(&mut self, side: DeckSide, offset_seconds: f64, loop_clip: bool) {
        self.deck_mut(side).set_timing(offset_seconds, loop_clip);
    }

    /// Renders the frame for these deck positions; `None` means the deck has no position.
    /// Failures show in [`VideoEngine::status`] and drop that deck from the picture.
    pub fn tick(
        &mut self,
        deck_a_position_seconds: Option<f64>,
        deck_b_position_seconds: Option<f64>,
        crossfader: f32,
    ) -> &VideoFrame {
        let [a, b] = &mut self.decks;
        let a = a.frame(deck_a_position_seconds);
        let b = b.frame(deck_b_position_seconds);
        self.last = self.mixer.mix(a.as_ref(), b.as_ref(), crossfader);
        &self.last
    }

    /// The most recent mixed frame (black before the first tick).
    #[must_use]
    pub fn last_frame(&self) -> &VideoFrame {
        &self.last
    }

    #[must_use]
    pub fn status(&self, side: DeckSide) -> &DeckStatus {
        self.decks[side as usize].status()
    }

    fn deck_mut(&mut self, side: DeckSide) -> &mut Deck {
        &mut self.decks[side as usize]
    }
}
