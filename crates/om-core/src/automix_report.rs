//! The structured readiness and queue report automix publishes beside its snapshot: why a
//! transition waits, falls back or cannot happen, and what the queue left out.
//!
//! Plain data; any thread. `message` is for people, `kind` and `level` for code.

use crate::snapshot::AutomixStyle;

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
    /// The incoming deck's channel fader is down, so nobody would hear it.
    Fader,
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

/// Where a point of a transition may sit, in beats on that track's own grid.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct AutomixWindow {
    pub earliest: f64,
    /// The point the planner chose.
    pub preferred: f64,
    pub latest: f64,
}

impl AutomixWindow {
    /// Whether `beat` lies inside, tolerating float noise.
    pub fn contains(&self, beat: f64) -> bool {
        beat >= self.earliest - 1e-9 && beat <= self.latest + 1e-9
    }
}

/// Why the transition starts where it does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AutomixStartReason {
    /// The suggested mix-out point.
    #[default]
    MixOut,
    /// The last outro section.
    Outro,
    /// The last breakdown still ahead.
    Breakdown,
    /// Nothing marks it: late in the track.
    Late,
    /// The user asked to start now.
    Asap,
    /// The wanted point was already behind the playhead.
    AfterPlayhead,
    /// The wanted point left too little track: moved earlier.
    EarlierToFit,
}

impl AutomixStartReason {
    pub fn label(self) -> &'static str {
        match self {
            Self::MixOut => "mix-out point",
            Self::Outro => "outro",
            Self::Breakdown => "breakdown",
            Self::Late => "late in the track",
            Self::Asap => "started now",
            Self::AfterPlayhead => "next place ahead of the playhead",
            Self::EarlierToFit => "moved earlier to fit",
        }
    }
}

/// Why the incoming deck is cued where it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AutomixCueReason {
    /// Where the user left the deck.
    UserCue,
    /// The suggested mix-in point.
    #[default]
    MixIn,
    /// Nothing marks it (or the mix-in point leaves too little): the first bar.
    FirstBar,
}

impl AutomixCueReason {
    pub fn label(self) -> &'static str {
        match self {
            Self::UserCue => "your cue",
            Self::MixIn => "mix-in point",
            Self::FirstBar => "first bar",
        }
    }
}

/// Why the transition is as long as it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AutomixLengthReason {
    /// The planner's own pick.
    #[default]
    Picked,
    /// The length set in the settings.
    Asked,
    /// Shortened to end before the outgoing track does.
    FitOutgoing,
    /// Shortened to fit after the incoming cue.
    FitIncoming,
    /// A cut has no length.
    Cut,
}

/// The windows and reasons of a plan.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct AutomixPlanInfo {
    /// Where the mix may start on the outgoing track (`preferred` is the start).
    pub entry: AutomixWindow,
    /// Where it may end on the outgoing track.
    pub exit: AutomixWindow,
    /// Where the incoming deck may be cued (`preferred` is the cue).
    pub cue: AutomixWindow,
    pub length_beats: f64,
    pub start: AutomixStartReason,
    pub cue_reason: AutomixCueReason,
    pub length: AutomixLengthReason,
    /// The recipe the plan was built from (never `Auto`).
    pub style: AutomixStyle,
    /// Why it is not the recipe first chosen.
    pub fallback: Option<AutomixFallbackReason>,
}

/// Why the planner used another recipe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutomixFallbackReason {
    TempoGap,
    NoStems,
    NoEchoUnit,
}

impl AutomixFallbackReason {
    pub fn label(self) -> &'static str {
        match self {
            Self::TempoGap => "tempos too far apart",
            Self::NoStems => "no stems on both decks",
            Self::NoEchoUnit => "no free echo unit",
        }
    }
}
