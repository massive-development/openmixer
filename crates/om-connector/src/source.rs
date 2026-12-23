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
