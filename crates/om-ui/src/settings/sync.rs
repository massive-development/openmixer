//! The Sync page: how far a follower locks, and what keeps its sync on. The words live here; the
//! values are the engine's [`SyncSettings`]. A MIDI map can change them too, so an edit starts from
//! the settings in use, not from the stored ones.

use super::set_if_changed;
use om_engine::{SyncMode, SyncSettings};

/// What the page calls a mode.
pub fn sync_mode_label(mode: SyncMode) -> &'static str {
    match mode {
        SyncMode::Tempo => "Tempo only",
        SyncMode::Beat => "Tempo and beat",
        SyncMode::Bar => "Tempo and bar",
        SyncMode::Phrase => "Tempo and phrase",
    }
}

/// The modes as the page lists them: from the loosest lock to the tightest.
pub const SYNC_MODE_ORDER: [SyncMode; 4] = [
    SyncMode::Tempo,
    SyncMode::Beat,
    SyncMode::Bar,
    SyncMode::Phrase,
];

/// The line under the mode, saying what it does.
pub fn sync_mode_note(mode: SyncMode) -> &'static str {
    match mode {
        SyncMode::Tempo => "Matches the tempo and leaves the beat to you.",
        SyncMode::Beat => "Matches the tempo and keeps the beats together.",
        SyncMode::Bar => "Also puts the first beats of the bars together.",
        SyncMode::Phrase => {
            "Also puts the starts of the phrases together. Uses the bar when a track has no phrases."
        }
    }
}

/// An event sync can stay on across.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeepEvent {
    Pause,
    Jump,
    Load,
}

impl KeepEvent {
    pub const ALL: [Self; 3] = [Self::Pause, Self::Jump, Self::Load];

    /// The name the window's messages use, the same as in `sync.keep.<id>`.
    pub fn id(self) -> &'static str {
        match self {
            Self::Pause => "pause",
            Self::Jump => "jump",
            Self::Load => "load",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|e| e.id() == id)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Pause => "When the deck is paused",
            Self::Jump => "After a hot cue or a jump in the track",
            Self::Load => "When a new track is loaded",
        }
    }

    pub fn is_kept(self, s: &SyncSettings) -> bool {
        match self {
            Self::Pause => s.keep.on_pause,
            Self::Jump => s.keep.on_jump,
            Self::Load => s.keep.on_load,
        }
    }

    /// `true` when this changed the setting.
    pub fn set(self, s: &mut SyncSettings, on: bool) -> bool {
        let slot = match self {
            Self::Pause => &mut s.keep.on_pause,
            Self::Jump => &mut s.keep.on_jump,
            Self::Load => &mut s.keep.on_load,
        };
        set_if_changed(slot, on)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_lists_every_mode_once() {
        for mode in SyncMode::ALL {
            let n = SYNC_MODE_ORDER.iter().filter(|m| **m == mode).count();
            assert_eq!(n, 1, "{mode:?}");
        }
    }

    #[test]
    fn each_event_reads_and_writes_its_own_setting() {
        for event in KeepEvent::ALL {
            let mut s = SyncSettings::default();
            assert!(event.set(&mut s, false));
            assert!(!event.set(&mut s, false), "no change the second time");
            for other in KeepEvent::ALL {
                assert_eq!(other.is_kept(&s), other != event);
            }
            assert_eq!(KeepEvent::from_id(event.id()), Some(event));
        }
    }
}
