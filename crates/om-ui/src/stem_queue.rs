//! Stem pad presses as values, and what of them still waits for a deck's live stems. The wait
//! itself is in the engine's `stem` target, so the window, controllers and Automix share it.
//! Control threads only.

use om_dsp::STEM_COUNT;

use crate::stem_binding::StemBinding;

/// One press or move on a deck's stem pads.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum StemChange {
    Mute {
        stem: usize,
        muted: bool,
    },
    ToggleMute {
        stem: usize,
    },
    Volume {
        stem: usize,
        gain: f64,
    },
    Filter {
        stem: usize,
        position: f64,
    },
    /// Pressing solo: plays the stem alone, or ends its solo.
    Solo {
        stem: usize,
    },
    /// Every stem unmuted at unity gain with the filter off, no solo.
    AllOn,
}

/// What is queued for one stem, for its row's words.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct QueuedPad {
    /// The mute it will get.
    pub mute: Option<bool>,
    /// It will play alone.
    pub solo: bool,
    pub volume: bool,
    pub filter: bool,
}

impl StemBinding {
    /// Sends one press or move; `false` when the engine did not take it.
    pub fn change(&self, change: StemChange) -> bool {
        match change {
            StemChange::Mute { stem, muted } => self.set_mute(stem, muted),
            StemChange::ToggleMute { stem } => self.toggle_mute(stem),
            StemChange::Volume { stem, gain } => self.set_volume(stem, gain),
            StemChange::Filter { stem, position } => self.set_filter(stem, position),
            StemChange::Solo { stem } => self.solo(stem),
            StemChange::AllOn => self.all_on(),
        }
    }

    pub fn queued_pad(&self, stem: usize) -> QueuedPad {
        let own = self.queued(stem);
        // A solo waits while its mutes do: the others still to mute, or this stem to unmute.
        let mutes_waiting = own.mute == Some(false)
            || (0..STEM_COUNT).any(|other| self.queued(other).mute == Some(true));
        QueuedPad {
            mute: own.mute,
            solo: mutes_waiting && self.soloed() == Some(stem),
            volume: own.volume,
            filter: own.filter,
        }
    }
}
