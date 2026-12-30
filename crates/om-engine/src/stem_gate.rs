//! Stem changes made while a deck's live stems are still separating. Until the deck plays
//! separated stems every stem bus carries a quarter of the mix, so a mute would only drop the
//! level. Changes from every writer (window, controller, Automix) wait here instead, the latest
//! value per control, and reach the mixer when the stems are ready. Another load, or live stems
//! turning off, drops them. Control threads only.

use crate::deck::Deck;
use om_core::param_id::StemParam;
use om_core::sync::LockExt;
use om_core::{LiveStemState, StemSnapshot};
use om_dsp::{StemMixerControl, MAX_STEM_GAIN, STEM_COUNT};
use std::sync::{Arc, Mutex};

/// What waits for one stem.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct QueuedStem {
    /// The mute it will get.
    pub mute: Option<bool>,
    pub volume: bool,
    pub filter: bool,
}

struct Change {
    stem: usize,
    p: StemParam,
    value: f32,
}

#[derive(Default)]
struct Waiting {
    /// The live source the changes were made for.
    source: Option<u64>,
    changes: Vec<Change>,
}

pub(crate) struct StemGate {
    decks: Vec<Arc<Deck>>,
    waiting: Vec<Mutex<Waiting>>,
}

impl StemGate {
    pub(crate) fn new(decks: &[Arc<Deck>]) -> Self {
        Self {
            decks: decks.to_vec(),
            waiting: decks.iter().map(|_| Mutex::default()).collect(),
        }
    }

    /// One write to `stem.<deck>.<stem>.<p>`. `false` for an unknown deck or stem, or a value
    /// that is not finite.
    pub(crate) fn set(&self, deck: usize, stem: usize, p: StemParam, value: f64) -> bool {
        let (Some(target), Some(waiting)) = (self.decks.get(deck), self.waiting.get(deck)) else {
            return false;
        };
        if stem >= STEM_COUNT || !value.is_finite() {
            return false;
        }
        let change = Change {
            stem,
            p,
            value: clamped(p, value),
        };
        let control = target.stem_control();
        let mut waiting = waiting.lock_unpoisoned();
        if settle(target, &mut waiting) == LiveStemState::Pending {
            waiting.push(change, &control);
        } else {
            apply(&control, &change);
        }
        true
    }

    /// The control tick: hands ready decks their changes and drops those that cannot apply.
    pub(crate) fn service(&self) {
        for (deck, waiting) in self.decks.iter().zip(&self.waiting) {
            settle(deck, &mut waiting.lock_unpoisoned());
        }
    }

    /// `stems` as they will be once the deck's waiting changes apply.
    pub(crate) fn overlay(&self, deck: usize, stems: &mut [StemSnapshot; STEM_COUNT]) {
        self.read(deck, |change| {
            let stem = &mut stems[change.stem];
            match change.p {
                StemParam::Volume => stem.gain = change.value,
                StemParam::Mute => stem.muted = change.value >= 0.5,
                StemParam::Filter => stem.filter = change.value,
            }
        });
    }

    pub(crate) fn queued(&self, deck: usize, stem: usize) -> QueuedStem {
        let mut queued = QueuedStem::default();
        self.read(deck, |change| {
            if change.stem != stem {
                return;
            }
            match change.p {
                StemParam::Volume => queued.volume = true,
                StemParam::Mute => queued.mute = Some(change.value >= 0.5),
                StemParam::Filter => queued.filter = true,
            }
        });
        queued
    }

    /// Calls `each` for the changes still meant for what the deck plays now.
    fn read(&self, deck: usize, each: impl FnMut(&Change)) {
        let (Some(target), Some(waiting)) = (self.decks.get(deck), self.waiting.get(deck)) else {
            return;
        };
        let waiting = waiting.lock_unpoisoned();
        if waiting.source == target.live_source() {
            waiting.changes.iter().for_each(each);
        }
    }
}

impl Waiting {
    /// Latest value per control, in the order last touched; a value the mixer already has waits
    /// for nothing.
    fn push(&mut self, change: Change, control: &StemMixerControl) {
        self.changes
            .retain(|c| c.stem != change.stem || c.p != change.p);
        if current(control, change.stem, change.p) != change.value {
            self.changes.push(change);
        }
    }
}

/// Brings the queue in line with what the deck plays now, and returns where its stems stand.
fn settle(deck: &Deck, waiting: &mut Waiting) -> LiveStemState {
    let source = deck.live_source();
    if waiting.source != source {
        waiting.changes.clear();
        waiting.source = source;
    }
    let state = deck.live_stems().state;
    match state {
        LiveStemState::Pending => {}
        LiveStemState::Ready => {
            let control = deck.stem_control();
            for change in waiting.changes.drain(..) {
                apply(&control, &change);
            }
        }
        LiveStemState::Off | LiveStemState::Unavailable => waiting.changes.clear(),
    }
    state
}

fn clamped(p: StemParam, value: f64) -> f32 {
    match p {
        StemParam::Volume => value.clamp(0.0, f64::from(MAX_STEM_GAIN)) as f32,
        StemParam::Mute => f32::from(u8::from(value >= 0.5)),
        StemParam::Filter => value.clamp(-1.0, 1.0) as f32,
    }
}

fn current(control: &StemMixerControl, stem: usize, p: StemParam) -> f32 {
    match p {
        StemParam::Volume => control.gain(stem),
        StemParam::Mute => f32::from(u8::from(control.is_muted(stem))),
        StemParam::Filter => control.filter(stem),
    }
}

fn apply(control: &StemMixerControl, change: &Change) {
    match change.p {
        StemParam::Volume => control.set_gain(change.stem, change.value),
        StemParam::Mute => control.set_muted(change.stem, change.value >= 0.5),
        StemParam::Filter => control.set_filter(change.stem, change.value),
    }
}
