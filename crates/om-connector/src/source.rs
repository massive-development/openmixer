//! What the host feeds the connector: the engine snapshot plus the track text it does not carry.

use om_core::EngineSnapshot;

/// Metadata of the track on a deck; unknown values stay empty or `None`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TrackMeta {
    /// Library id.
    pub id: Option<i64>,
    pub title: String,
    pub artist: String,
    /// The track's own tempo, at rate 1.0.
    pub bpm: Option<f64>,
    pub key: String,
    /// Where the deck is on its beat grid; `None` without one.
    pub beat: Option<BeatPosition>,
}

/// A position on a deck's beat grid, where beat 0 is a downbeat.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BeatPosition {
    pub beat: f64,
    pub beats_per_bar: u8,
}

impl BeatPosition {
    /// 1 is the bar that starts at beat 0.
    pub fn bar(self) -> i64 {
        (self.beat / f64::from(self.beats_per_bar.max(1))).floor() as i64 + 1
    }

    /// 1 to `beats_per_bar`.
    pub fn beat_in_bar(self) -> u8 {
        self.beat.rem_euclid(f64::from(self.beats_per_bar.max(1))) as u8 + 1
    }
}

/// One reading of the mixer.
#[derive(Debug, Clone, PartialEq)]
pub struct SourceState {
    pub engine: EngineSnapshot,
    /// Indexed like `engine.decks`; a missing or `None` entry means nothing is known.
    pub tracks: Vec<Option<TrackMeta>>,
}

/// Called about ten times a second on a connector thread. `None` means not ready yet.
pub type SnapshotSource = Box<dyn FnMut() -> Option<SourceState> + Send>;
