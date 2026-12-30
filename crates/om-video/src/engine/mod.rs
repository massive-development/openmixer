//! Four video decks and the mixer. Owned by one control or worker thread.

mod deck;

pub use deck::{ClipConfig, DeckStatus};

use std::ffi::OsString;

use self::deck::Deck;
use crate::{OutputConfig, VideoError, VideoFrame, VideoMixer, VideoSource};

/// Video decks, one per audio deck.
pub const DECKS: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeckSlot {
    A,
    B,
    C,
    D,
}

impl DeckSlot {
    pub const ALL: [Self; DECKS] = [Self::A, Self::B, Self::C, Self::D];

    #[must_use]
    pub fn index(self) -> usize {
        self as usize
    }
}

/// Which end of the crossfader a deck's picture sits on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FadeSide {
    #[default]
    Left,
    Right,
}

/// What one video deck follows on a tick.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct DeckInput {
    /// Track time in seconds; `None` while the deck has no position.
    pub position: Option<f64>,
    pub side: FadeSide,
}

impl DeckInput {
    #[must_use]
    pub fn at(position: Option<f64>, side: FadeSide) -> Self {
        Self { position, side }
    }
}

/// Follows the deck positions and keeps the latest mixed frame.
pub struct VideoEngine {
    mixer: VideoMixer,
    ffmpeg: Option<OsString>,
    decks: [Deck; DECKS],
    last: VideoFrame,
    /// What `last` was mixed from, so an unchanged picture is not mixed again.
    mixed: Option<Mixed>,
}

struct Mixed {
    decks: [Option<(VideoFrame, FadeSide)>; DECKS],
    crossfader: u32,
}

impl Mixed {
    fn same_as(&self, other: &Self) -> bool {
        // By identity: comparing pixels would cost as much as mixing.
        type Shown = Option<(VideoFrame, FadeSide)>;
        let same = |pair: (&Shown, &Shown)| match pair {
            (&Some((ref a, x)), &Some((ref b, y))) => a.shares_pixels(b) && x == y,
            (a, b) => a.is_none() && b.is_none(),
        };
        self.crossfader == other.crossfader && self.decks.iter().zip(&other.decks).all(same)
    }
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
            mixed: None,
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
    pub fn load(&mut self, slot: DeckSlot, clip: &ClipConfig) -> Result<(), VideoError> {
        let opened = deck::open(clip, self.mixer.config(), self.ffmpeg.as_ref());
        let deck = self.deck_mut(slot);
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
        slot: DeckSlot,
        source: Box<dyn VideoSource>,
        offset_seconds: f64,
        loop_clip: bool,
    ) {
        *self.deck_mut(slot) = Deck::new(source, offset_seconds, loop_clip);
    }

    pub fn unload(&mut self, slot: DeckSlot) {
        *self.deck_mut(slot) = Deck::default();
    }

    /// Re-times a loaded clip without reopening it.
    pub fn set_timing(&mut self, slot: DeckSlot, offset_seconds: f64, loop_clip: bool) {
        self.deck_mut(slot).set_timing(offset_seconds, loop_clip);
    }

    /// Renders the frame for these inputs. Failures show in [`VideoEngine::status`] and drop
    /// that deck from the picture. While nothing changes the same frame is returned (the same
    /// pixels, not only equal ones).
    pub fn tick(&mut self, inputs: &[DeckInput; DECKS], crossfader: f32) -> &VideoFrame {
        let config = self.mixer.config();
        let mut decks: [Option<(VideoFrame, FadeSide)>; DECKS] = Default::default();
        for ((deck, input), shown) in self.decks.iter_mut().zip(inputs).zip(&mut decks) {
            *shown = deck
                .fitted_frame(input.position, config)
                .map(|frame| (frame, input.side));
        }
        let mixed = Mixed {
            decks,
            crossfader: crossfader.to_bits(),
        };
        if !self.mixed.as_ref().is_some_and(|last| last.same_as(&mixed)) {
            self.last = self.mix(&mixed.decks, crossfader);
            self.mixed = Some(mixed);
        }
        &self.last
    }

    fn mix(&self, decks: &[Option<(VideoFrame, FadeSide)>; DECKS], crossfader: f32) -> VideoFrame {
        let mut sides: [Vec<VideoFrame>; 2] = Default::default();
        for (frame, side) in decks.iter().flatten() {
            sides[*side as usize].push(frame.clone());
        }
        let [left, right] = sides;
        let left = self.mixer.group(&left);
        let right = self.mixer.group(&right);
        self.mixer.mix(left.as_ref(), right.as_ref(), crossfader)
    }

    /// The most recent mixed frame (black before the first tick).
    #[must_use]
    pub fn last_frame(&self) -> &VideoFrame {
        &self.last
    }

    #[must_use]
    pub fn status(&self, slot: DeckSlot) -> &DeckStatus {
        self.decks[slot.index()].status()
    }

    fn deck_mut(&mut self, slot: DeckSlot) -> &mut Deck {
        &mut self.decks[slot.index()]
    }
}
