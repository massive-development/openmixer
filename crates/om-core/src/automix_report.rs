//! The structured readiness and queue report automix publishes beside its snapshot: why a
//! transition waits, falls back or cannot happen, and what the queue left out.
//!
//! Plain data; any thread. `message` is for people, `kind` and `level` for code.

/// What a gate is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AutomixGateKind {
    /// A deck has no beat grid.
    Grid,
    /// A deck has no usable tempo, or the pair is too far apart.
    Tempo,
    /// Not enough track left to mix out of, or after the cue to mix into.
    Room,
    /// No free deck for the next track.
    FreeDeck,
    /// The decks cannot be put on opposite crossfader sides.
    Routing,
    /// The queue has nothing to offer or could not be read.
    Queue,
    /// An analysis has not finished yet.
    PendingAnalysis,
    /// The track could not be loaded.
    Load,
    /// The user moved the cue or took over a deck.
    Cue,
    /// An audio underrun cancelled the transition.
    Underrun,
    /// A style needs stems or an effect unit that is not there.
    Style,
}

/// How much a gate holds things up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AutomixGateLevel {
    /// Automix will go on by itself once this clears.
    Waiting,
    /// A plan was made, but not the one asked for.
    Fallback,
    /// No transition for this track.
    Blocked,
}

/// One reason in the readiness report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutomixGate {
    pub kind: AutomixGateKind,
    pub level: AutomixGateLevel,
    /// The deck it is about, when it is about one.
    pub deck: Option<u8>,
    pub message: String,
}

/// Why the queue left a track out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AutomixSkipReason {
    Recent,
    NotAnalysed,
    MissingFile,
    Tempo,
}

impl AutomixSkipReason {
    pub fn label(self) -> &'static str {
        match self {
            Self::Recent => "played recently",
            Self::NotAnalysed => "not analysed yet",
            Self::MissingFile => "file is missing",
            Self::Tempo => "tempo too far apart",
        }
    }
}

/// One track the last pick passed over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutomixSkip {
    pub track_id: i64,
    pub title: String,
    pub reason: AutomixSkipReason,
}

/// A track the queue may play next.
#[derive(Debug, Clone, PartialEq)]
pub struct AutomixCandidate {
    pub track_id: i64,
    pub title: String,
    pub artist: String,
    pub bpm: Option<f64>,
    pub key: String,
    /// The user chose it to go next.
    pub chosen: bool,
}

/// The queue as readers see it. Lists are bounded by the queue that fills them.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AutomixQueueReport {
    /// The source in words, for example `Playlist: Friday`.
    pub source: String,
    /// Playlists keep their order; other sources are shuffled.
    pub in_order: bool,
    /// Position of the next playlist entry, and how many entries there are (0 when shuffled).
    pub cursor: usize,
    pub total: usize,
    /// In order for a playlist; the eligible pool for a shuffled source.
    pub upcoming: Vec<AutomixCandidate>,
    pub skips: Vec<AutomixSkip>,
    /// Tracks waiting for analysis, and tracks automix gave up analysing.
    pub pending_analysis: usize,
    pub given_up: usize,
    pub error: String,
}
