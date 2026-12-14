//! Stem pad changes made while a deck's live stems are still separating. Until the deck reports
//! separated stems it plays the fallback, a quarter of the mix on each stem bus, so a real mute
//! would only drop the level. The changes wait here instead (the latest value per control, in the
//! order they were last touched) and reach the engine when the deck reports its live stems ready.
//! A new track, or live stems turning off, drops them. Control threads only; nothing here runs on
//! the audio thread.

use om_core::LiveStemState;
use om_dsp::STEM_COUNT;

use crate::stem_binding::{filter_detent, SoloState, StemBinding, MAX_VOLUME};

/// One press or move on a deck's stem pads.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum StemChange {
    Mute {
        stem: usize,
        muted: bool,
    },
    /// Resolved to a [`StemChange::Mute`] against the pads as they will stand when queued.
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

impl StemChange {
    fn stem(&self) -> Option<usize> {
        match *self {
            Self::Mute { stem, .. }
            | Self::ToggleMute { stem }
            | Self::Volume { stem, .. }
            | Self::Filter { stem, .. }
            | Self::Solo { stem } => Some(stem),
            Self::AllOn => None,
        }
    }

    /// Both change the same value, so the later one replaces the earlier.
    fn same_control(&self, other: &Self) -> bool {
        use StemChange::{Filter, Mute, Volume};
        match (self, other) {
            (Mute { stem: a, .. }, Mute { stem: b, .. })
            | (Volume { stem: a, .. }, Volume { stem: b, .. })
            | (Filter { stem: a, .. }, Filter { stem: b, .. }) => a == b,
            _ => false,
        }
    }
}

/// The pads of one deck as plain values: what they show now, or will show once the queue is
/// applied.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PadsView {
    pub muted: [bool; STEM_COUNT],
    pub gain: [f32; STEM_COUNT],
    pub filter: [f32; STEM_COUNT],
    pub solo: SoloState,
}

impl Default for PadsView {
    fn default() -> Self {
        Self {
            muted: [false; STEM_COUNT],
            gain: [1.0; STEM_COUNT],
            filter: [0.0; STEM_COUNT],
            solo: SoloState::default(),
        }
    }
}

impl PadsView {
    /// The view after `change`, by the pads' own rules (clamps, detent, solo).
    pub fn apply(&mut self, change: StemChange) {
        match change {
            StemChange::Mute { stem, muted } if stem < STEM_COUNT => {
                self.solo.note_mute(stem, muted);
                self.muted[stem] = muted;
            }
            StemChange::ToggleMute { stem } if stem < STEM_COUNT => {
                self.apply(StemChange::Mute {
                    stem,
                    muted: !self.muted[stem],
                });
            }
            StemChange::Volume { stem, gain } if stem < STEM_COUNT => {
                self.gain[stem] = gain.clamp(0.0, MAX_VOLUME) as f32;
            }
            StemChange::Filter { stem, position } if stem < STEM_COUNT => {
                self.filter[stem] = filter_detent(position) as f32;
            }
            StemChange::Solo { stem } if stem < STEM_COUNT => {
                let (solo, muted) = self.solo.press(stem, self.muted);
                self.solo = solo;
                self.muted = muted;
            }
            StemChange::AllOn => *self = Self::default(),
            _ => {}
        }
    }
}

/// Where queued changes go: a deck's stem pads, or a stand-in in tests.
pub trait StemPads {
    /// The pads as the engine and the solo state have them now.
    fn view(&self) -> PadsView;
    /// Sends one change; `false` when the engine did not take it.
    fn send(&self, change: StemChange) -> bool;
}

impl StemPads for StemBinding {
    fn view(&self) -> PadsView {
        let stems = self.stems();
        PadsView {
            muted: stems.map(|s| s.muted),
            gain: stems.map(|s| s.gain),
            filter: stems.map(|s| s.filter),
            solo: self.solo_state(),
        }
    }

    fn send(&self, change: StemChange) -> bool {
        match change {
            StemChange::Mute { stem, muted } => self.set_mute(stem, muted),
            StemChange::ToggleMute { stem } => self.toggle_mute(stem),
            StemChange::Volume { stem, gain } => self.set_volume(stem, gain),
            StemChange::Filter { stem, position } => self.set_filter(stem, position),
            StemChange::Solo { stem } => self.solo(stem),
            StemChange::AllOn => self.all_on(),
        }
    }
}

/// What is queued for one stem, for its row's words.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct QueuedPad {
    /// The mute it will get.
    pub mute: Option<bool>,
    /// A solo press on this stem: `Some(true)` when it will play alone, `Some(false)` when its
    /// solo will end.
    pub solo: Option<bool>,
    pub volume: bool,
    pub filter: bool,
    /// The all-on reset is queued.
    pub all_on: bool,
}

/// One deck's changes waiting for its live stems, and the live registration they belong to.
#[derive(Debug, Default)]
pub struct PendingStemChanges {
    changes: Vec<StemChange>,
    owner: Option<u64>,
}

impl PendingStemChanges {
    /// The queued changes, in the order they will be sent.
    pub fn changes(&self) -> &[StemChange] {
        &self.changes
    }

    pub fn is_empty(&self) -> bool {
        self.changes.is_empty()
    }

    /// A change from the pads: queued while the deck's live stems are `Pending`, else sent now,
    /// after anything still queued. `false` when it was refused or the engine did not take it.
    pub fn route(
        &mut self,
        state: LiveStemState,
        change: StemChange,
        pads: &impl StemPads,
    ) -> bool {
        if state == LiveStemState::Pending {
            return self.push(change, pads.view());
        }
        let flushed = self.flush(pads);
        pads.send(change) && flushed
    }

    /// The control thread's step for the deck: a new live registration (another track, or none)
    /// drops the queue, live stems that are off or unavailable drop it, and ready stems take it.
    pub fn observe(
        &mut self,
        state: LiveStemState,
        registration: Option<u64>,
        pads: &impl StemPads,
    ) {
        if registration != self.owner {
            self.owner = registration;
            self.changes.clear();
        }
        match state {
            LiveStemState::Pending => {}
            LiveStemState::Ready => {
                self.flush(pads);
            }
            LiveStemState::Off | LiveStemState::Unavailable => self.changes.clear(),
        }
    }

    /// `base` with the queue applied: what the pads will show once the stems are ready.
    pub fn overlay(&self, base: PadsView) -> PadsView {
        self.changes.iter().fold(base, |mut view, change| {
            view.apply(*change);
            view
        })
    }

    /// What is queued for `stem`; `base` tells a solo from the end of one.
    pub fn queued(&self, stem: usize, base: PadsView) -> QueuedPad {
        let mut pad = QueuedPad::default();
        for change in &self.changes {
            match *change {
                StemChange::Mute { stem: s, muted } if s == stem => pad.mute = Some(muted),
                StemChange::Volume { stem: s, .. } if s == stem => pad.volume = true,
                StemChange::Filter { stem: s, .. } if s == stem => pad.filter = true,
                StemChange::Solo { stem: s } if s == stem => {
                    pad.solo = Some(self.overlay(base).solo.stem == Some(stem));
                }
                StemChange::AllOn => pad.all_on = true,
                _ => {}
            }
        }
        pad
    }

    /// Queues `change` (latest value per control, moved to the end). A mute toggle is resolved
    /// against the pads as queued so far; a second solo press on the same stem cancels the first.
    fn push(&mut self, change: StemChange, base: PadsView) -> bool {
        if change.stem().is_some_and(|stem| stem >= STEM_COUNT) {
            return false;
        }
        let change = match change {
            StemChange::ToggleMute { stem } => StemChange::Mute {
                stem,
                muted: !self.overlay(base).muted[stem],
            },
            other => other,
        };
        match change {
            StemChange::AllOn => self.changes.clear(),
            StemChange::Solo { .. } => {
                // One solo press stands for the last: pressing the same stem again cancels it.
                if let Some(i) = self
                    .changes
                    .iter()
                    .position(|c| matches!(c, StemChange::Solo { .. }))
                {
                    if self.changes.remove(i) == change {
                        return true;
                    }
                }
            }
            _ => self.changes.retain(|queued| !queued.same_control(&change)),
        }
        self.changes.push(change);
        true
    }

    /// Sends the queued changes in order; `false` when any was not taken (the rest still go).
    fn flush(&mut self, pads: &impl StemPads) -> bool {
        let mut ok = true;
        for change in self.changes.drain(..) {
            ok &= pads.send(change);
        }
        ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// Pads that record what reaches them and keep a view like the engine's.
    #[derive(Default)]
    struct Pads {
        sent: RefCell<Vec<StemChange>>,
        view: RefCell<PadsView>,
    }

    impl StemPads for Pads {
        fn view(&self) -> PadsView {
            *self.view.borrow()
        }
        fn send(&self, change: StemChange) -> bool {
            self.sent.borrow_mut().push(change);
            self.view.borrow_mut().apply(change);
            true
        }
    }

    use LiveStemState::{Off, Pending, Ready};

    fn mute(stem: usize, muted: bool) -> StemChange {
        StemChange::Mute { stem, muted }
    }

    #[test]
    fn changes_while_separating_wait_and_reach_nothing() {
        let pads = Pads::default();
        let mut queue = PendingStemChanges::default();
        queue.observe(Pending, Some(1), &pads);
        assert!(queue.route(Pending, mute(0, true), &pads));
        assert!(queue.route(Pending, StemChange::Volume { stem: 1, gain: 0.5 }, &pads));
        assert!(
            pads.sent.borrow().is_empty(),
            "the fallback keeps its level"
        );
        assert_eq!(queue.changes().len(), 2);
    }

    #[test]
    fn ready_stems_take_the_queue_in_the_order_it_was_touched() {
        let pads = Pads::default();
        let mut queue = PendingStemChanges::default();
        queue.observe(Pending, Some(1), &pads);
        queue.route(Pending, mute(1, true), &pads);
        queue.route(Pending, StemChange::Solo { stem: 2 }, &pads);
        queue.route(
            Pending,
            StemChange::Filter {
                stem: 0,
                position: 0.5,
            },
            &pads,
        );
        queue.observe(Ready, Some(1), &pads);
        assert_eq!(
            *pads.sent.borrow(),
            vec![
                mute(1, true),
                StemChange::Solo { stem: 2 },
                StemChange::Filter {
                    stem: 0,
                    position: 0.5
                }
            ]
        );
        assert!(queue.is_empty());
        // The solo on stem 2 mutes the rest, over stem 1's queued mute.
        assert_eq!(pads.view().muted, [true, true, false, true]);
    }

    #[test]
    fn the_latest_value_of_a_control_wins_and_moves_to_the_end() {
        let pads = Pads::default();
        let mut queue = PendingStemChanges::default();
        queue.route(Pending, StemChange::Volume { stem: 0, gain: 0.2 }, &pads);
        queue.route(Pending, mute(3, true), &pads);
        queue.route(Pending, StemChange::Volume { stem: 0, gain: 0.9 }, &pads);
        queue.route(Pending, StemChange::ToggleMute { stem: 3 }, &pads);
        assert_eq!(
            queue.changes(),
            [StemChange::Volume { stem: 0, gain: 0.9 }, mute(3, false)]
        );
    }

    #[test]
    fn a_mute_toggle_reads_the_queued_state_not_the_engine() {
        let pads = Pads::default();
        let mut queue = PendingStemChanges::default();
        queue.route(Pending, StemChange::ToggleMute { stem: 2 }, &pads);
        assert_eq!(queue.changes(), [mute(2, true)]);
        assert_eq!(queue.queued(2, pads.view()).mute, Some(true));
        assert!(queue.overlay(pads.view()).muted[2]);
    }

    #[test]
    fn a_second_solo_press_on_the_same_stem_cancels_the_first() {
        let pads = Pads::default();
        let mut queue = PendingStemChanges::default();
        queue.route(Pending, StemChange::Solo { stem: 1 }, &pads);
        assert_eq!(queue.queued(1, pads.view()).solo, Some(true));
        queue.route(Pending, StemChange::Solo { stem: 1 }, &pads);
        assert!(queue.is_empty());
        queue.route(Pending, StemChange::Solo { stem: 1 }, &pads);
        queue.route(Pending, StemChange::Solo { stem: 3 }, &pads);
        assert_eq!(queue.changes(), [StemChange::Solo { stem: 3 }]);
    }

    #[test]
    fn all_on_replaces_everything_queued_before_it() {
        let pads = Pads::default();
        let mut queue = PendingStemChanges::default();
        queue.route(Pending, mute(0, true), &pads);
        queue.route(Pending, StemChange::AllOn, &pads);
        queue.route(Pending, mute(1, true), &pads);
        assert_eq!(queue.changes(), [StemChange::AllOn, mute(1, true)]);
        assert!(queue.queued(0, pads.view()).all_on);
    }

    #[test]
    fn another_track_or_live_stems_off_drops_the_queue() {
        let pads = Pads::default();
        let mut queue = PendingStemChanges::default();
        queue.observe(Pending, Some(1), &pads);
        queue.route(Pending, mute(0, true), &pads);
        queue.observe(Pending, Some(2), &pads);
        assert!(queue.is_empty(), "a new registration is a new track");
        queue.route(Pending, mute(0, true), &pads);
        queue.observe(Off, Some(2), &pads);
        assert!(queue.is_empty(), "live stems went off");
        queue.route(Pending, mute(0, true), &pads);
        queue.observe(LiveStemState::Unavailable, Some(2), &pads);
        assert!(queue.is_empty());
        assert!(pads.sent.borrow().is_empty());
    }

    #[test]
    fn a_direct_change_sends_anything_still_queued_first() {
        let pads = Pads::default();
        let mut queue = PendingStemChanges::default();
        queue.route(Pending, mute(0, true), &pads);
        // Ready before the control thread's step saw it.
        queue.route(Ready, mute(1, true), &pads);
        assert_eq!(*pads.sent.borrow(), vec![mute(0, true), mute(1, true)]);
        assert!(queue.is_empty());
    }

    #[test]
    fn file_stems_are_never_queued() {
        let pads = Pads::default();
        let mut queue = PendingStemChanges::default();
        assert!(queue.route(Off, mute(2, true), &pads));
        assert_eq!(*pads.sent.borrow(), vec![mute(2, true)]);
    }

    #[test]
    fn an_unknown_stem_is_refused() {
        let pads = Pads::default();
        let mut queue = PendingStemChanges::default();
        assert!(!queue.route(Pending, mute(STEM_COUNT, true), &pads));
        assert!(!queue.route(Pending, StemChange::ToggleMute { stem: 9 }, &pads));
        assert!(queue.is_empty());
    }

    #[test]
    fn the_overlay_shows_the_values_that_will_apply() {
        let pads = Pads::default();
        let mut queue = PendingStemChanges::default();
        queue.route(Pending, StemChange::Volume { stem: 2, gain: 9.0 }, &pads);
        queue.route(
            Pending,
            StemChange::Filter {
                stem: 2,
                position: 0.03,
            },
            &pads,
        );
        let view = queue.overlay(pads.view());
        assert_eq!(view.gain[2], MAX_VOLUME as f32);
        assert_eq!(view.filter[2], 0.0, "the centre detent applies");
        let queued = queue.queued(2, pads.view());
        assert!(queued.volume && queued.filter && queued.mute.is_none());
    }
}
