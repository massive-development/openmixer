//! What the user chooses about sync: how far a follower locks, and what turns its sync off.

/// How far a follower locks to the leader. The codes are the values of `sync.mode`; beat and bar
/// keep the ones saved MIDI maps already use, so new modes are only ever appended.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SyncMode {
    /// Tempo and the beat.
    #[default]
    Beat,
    /// Tempo and the bar.
    Bar,
    /// Tempo and the phrase; the bar while either deck has no phrase. A whole-bar distance to the
    /// phrase moves the playhead in one step; the part inside the bar is steered by the rate.
    Phrase,
    /// Tempo only: the phase is the DJ's.
    Tempo,
}

impl SyncMode {
    /// Every mode, in code order.
    pub const ALL: [Self; 4] = [Self::Beat, Self::Bar, Self::Phrase, Self::Tempo];

    /// The name preferences store.
    pub fn id(self) -> &'static str {
        match self {
            Self::Beat => "beat",
            Self::Bar => "bar",
            Self::Phrase => "phrase",
            Self::Tempo => "tempo",
        }
    }

    /// The mode a stored name stands for.
    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.id() == id)
    }

    /// The value of `sync.mode` for this mode.
    pub fn code(self) -> u8 {
        self as u8
    }

    /// The mode nearest to a `sync.mode` value: below 0.5 beat, below 1.5 bar, below 2.5 phrase,
    /// else tempo only.
    pub fn from_value(value: f64) -> Self {
        // The cast saturates (and takes NaN to 0), so any value lands on a mode.
        let code = (value.round() as usize).min(Self::ALL.len() - 1);
        Self::ALL[code]
    }
}

/// Whether a deck's sync stays on across each event. All on by default: that is how sync behaved
/// before these settings existed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeepSync {
    pub on_pause: bool,
    /// Seeks and hot cue jumps.
    pub on_jump: bool,
    /// A new track on the deck, or none.
    pub on_load: bool,
}

impl Default for KeepSync {
    fn default() -> Self {
        Self {
            on_pause: true,
            on_jump: true,
            on_load: true,
        }
    }
}

/// The settings the app stores for sync.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SyncSettings {
    pub mode: SyncMode,
    pub keep: KeepSync,
}
