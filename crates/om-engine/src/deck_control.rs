//! Deck-level performance controls that need more than the [`Deck`]: sync, quantized loops and slip.
//! Handles the `deck.<d>.*` ids it owns and passes the rest to the deck.
//!
//! Params: `sync` (>= 0.5 follows the leader), `sync.master` (>= 0.5 makes this deck the leader, < 0.5
//! releases it), `loop.quantized.<beats>` (>= 0.5 loops `<beats>` from the nearest grid step),
//! `slip` (>= 0.5 on), `quantize` (>= 0.5 snaps quantized loop starts to the grid, the default;
//! < 0.5 starts exactly at the playhead).
//!
//! Threads: control threads only. Several may call it (MIDI, UI, timer); the slip mutex guards
//! slip state and is never taken on the audio thread.

use crate::deck::Deck;
use crate::grid::{BeatGrid, FixedTempoGrid};
use crate::quantizer::make_quantized_loop;
use crate::slip::SlipTracker;
use crate::sync::Sync;
use om_core::param_id::DeckParam;
use om_core::sync::LockExt;
use om_core::{ParamId, ParamTarget, ParameterTarget};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

/// Range accepted for an edited grid tempo, matching `om_analysis::beat_grid`.
const MIN_EDIT_GRID_BPM: f64 = 10.0;
const MAX_EDIT_GRID_BPM: f64 = 1000.0;
const MAX_BEATS_PER_BAR: i32 = 16;
/// Grid nudge size: one sixteenth of a beat.
const GRID_NUDGE_BEATS: f64 = 1.0 / 16.0;

pub struct DeckControl {
    deck: Arc<Deck>,
    sync: Arc<Sync>,
    index: usize,
    quantize: AtomicBool,
    /// The slip tracker and the load count it belongs to.
    slip: Mutex<(SlipTracker, u32)>,
}

impl DeckControl {
    /// `index` is this deck's position in `sync` (its grid and leader slot).
    pub fn new(deck: Arc<Deck>, sync: Arc<Sync>, index: usize) -> Self {
        sync.watch(index, deck.touches());
        Self {
            deck,
            sync,
            index,
            quantize: AtomicBool::new(true),
            slip: Mutex::default(),
        }
    }

    pub fn deck(&self) -> &Deck {
        &self.deck
    }

    /// Plug-in point for the analysis pipeline. `None` removes the grid (no sync or quantize).
    pub fn set_grid(&self, grid: Option<Arc<dyn BeatGrid>>) {
        self.sync.set_grid(self.index, grid);
    }

    pub fn grid(&self) -> Option<Arc<dyn BeatGrid>> {
        self.sync.grid(self.index)
    }

    /// Loops `length_beats` from the nearest grid step to the playhead. False when there is no grid
    /// or the length is not positive.
    pub fn set_quantized_loop(&self, length_beats: f64) -> bool {
        let grid = self.grid();
        // Snap the start to the loop's own length, but never coarser than a beat; 0 = no snapping.
        let division = if self.is_quantize() {
            length_beats.min(1.0)
        } else {
            0.0
        };
        let loop_ = make_quantized_loop(
            grid.as_deref(),
            self.deck.position_frames(),
            length_beats,
            division,
        );
        loop_.valid() && self.deck.set_loop(loop_)
    }

    pub fn set_slip(&self, on: bool) {
        let resume = {
            let mut slip = self.slip_lock();
            if on {
                slip.0.begin(self.deck.position_frames());
                None
            } else {
                slip.0.end(self.deck.length_frames())
            }
        };
        if let Some(resume) = resume {
            self.deck.exit_loop();
            self.deck.resume_at(resume);
        }
    }

    pub fn is_slipping(&self) -> bool {
        self.slip_lock().0.is_active()
    }

    pub fn set_quantize(&self, on: bool) {
        self.quantize.store(on, Relaxed);
    }

    pub fn is_quantize(&self) -> bool {
        self.quantize.load(Relaxed)
    }

    /// Control-timer step: moves the slip ghost playhead by elapsed time at the rate the deck is
    /// sounding at, including sync's temporary correction.
    pub fn tick(&self, elapsed_seconds: f64) {
        if !self.deck.is_playing() {
            return;
        }
        let frames = elapsed_seconds * self.deck.effective_rate() * self.deck.file_sample_rate();
        self.slip_lock().0.advance(frames);
    }

    /// The slip state of the track that is loaded now: another track starts with slip off.
    fn slip_lock(&self) -> std::sync::MutexGuard<'_, (SlipTracker, u32)> {
        let mut slip = self.slip.lock_unpoisoned();
        let loads = self.deck.load_count();
        if slip.1 != loads {
            *slip = (SlipTracker::default(), loads);
        }
        slip
    }

    fn set_leader(&self, on: bool) {
        if on {
            self.sync.set_leader(Some(self.index));
        } else if self.sync.leader() == Some(self.index) {
            // Only the current leader can be released.
            self.sync.set_leader(None);
        }
    }

    /// Applies one deck parameter. Returns `false` when the parameter is not valid here (a quantized
    /// loop with no grid reports failure on press).
    pub fn set_deck_param(&self, p: &DeckParam, value: f64) -> bool {
        match p {
            DeckParam::Sync => {
                self.sync.set_enabled(self.index, value >= 0.5);
                true
            }
            DeckParam::SyncMaster => {
                self.set_leader(value >= 0.5);
                true
            }
            DeckParam::Slip => {
                self.set_slip(value >= 0.5);
                true
            }
            DeckParam::Quantize => {
                self.set_quantize(value >= 0.5);
                true
            }
            // Release is a no-op; press reports whether a loop was set.
            DeckParam::LoopQuantized(beats) => value < 0.5 || self.set_quantized_loop(*beats),
            DeckParam::GridDouble
            | DeckParam::GridHalf
            | DeckParam::GridDownbeatHere
            | DeckParam::GridNudgeBack
            | DeckParam::GridNudgeForward
            | DeckParam::GridBeatsPerBar => self.edit_grid(p, value),
            _ => self.deck.set_deck_param(p, value),
        }
    }

    /// Applies a beat-grid correction as a new immutable constant-tempo snapshot on the deck's
    /// sync slot. The audio path sees a whole new `Arc`, so no grid is mutated while it is read.
    /// A trigger below 0.5 is a release and does nothing.
    fn edit_grid(&self, p: &DeckParam, value: f64) -> bool {
        let Some(grid) = self.grid() else {
            return false;
        };
        if !matches!(p, DeckParam::GridBeatsPerBar) && value < 0.5 {
            return true;
        }
        let Some(edit) = GridEdit::from_grid(grid.as_ref()) else {
            return false;
        };
        let position = self.deck.position_frames();
        let Some(next) = edit.apply(p, value, position) else {
            return false;
        };
        self.set_grid(Some(Arc::new(next)));
        true
    }
}

/// The first-step grid correction works on a constant-tempo snapshot: the current grid's tempo,
/// downbeat frame, meter and source rate are kept, and edits that change only one of them produce
/// a fresh [`FixedTempoGrid`].
struct GridEdit {
    bpm: f64,
    source_sample_rate: f64,
    first_beat_frame: i64,
    beats_per_bar: i32,
}

impl GridEdit {
    fn from_grid(grid: &dyn BeatGrid) -> Option<Self> {
        let bpm = grid.bpm();
        let mut rate = grid.source_sample_rate();
        if !(rate.is_finite() && rate > 0.0) {
            let beat = grid.segment_at(0).beats_per_frame;
            rate = 60.0 / bpm / beat;
        }
        (bpm.is_finite() && bpm > 0.0 && rate.is_finite() && rate > 0.0 && grid.beats_per_bar() > 0)
            .then(|| Self {
                bpm,
                source_sample_rate: rate,
                first_beat_frame: grid.frame_at_beat(0.0),
                beats_per_bar: grid.beats_per_bar(),
            })
    }

    fn frames_per_beat(&self) -> f64 {
        self.source_sample_rate * 60.0 / self.bpm
    }

    fn apply(mut self, p: &DeckParam, value: f64, position: i64) -> Option<FixedTempoGrid> {
        match p {
            DeckParam::GridDouble => self.bpm *= 2.0,
            DeckParam::GridHalf => self.bpm /= 2.0,
            DeckParam::GridDownbeatHere => {
                let bar = f64::from(self.beats_per_bar);
                let nearest = (position - self.first_beat_frame) as f64 / self.frames_per_beat();
                let nearest = nearest.round();
                let offset = nearest - bar * (nearest / bar).floor();
                self.first_beat_frame = self.frame_of_beat(offset).round() as i64;
            }
            DeckParam::GridNudgeBack => {
                self.first_beat_frame -= self.nudge_frames();
            }
            DeckParam::GridNudgeForward => {
                self.first_beat_frame += self.nudge_frames();
            }
            DeckParam::GridBeatsPerBar => {
                if !value.is_finite() {
                    return None;
                }
                self.beats_per_bar = (value.round() as i32).clamp(1, MAX_BEATS_PER_BAR);
            }
            _ => return None,
        }
        (MIN_EDIT_GRID_BPM..=MAX_EDIT_GRID_BPM)
            .contains(&self.bpm)
            .then(|| {
                FixedTempoGrid::with_beats_per_bar(
                    self.bpm,
                    self.source_sample_rate,
                    self.first_beat_frame,
                    self.beats_per_bar,
                )
            })
    }

    fn frame_of_beat(&self, beat: f64) -> f64 {
        self.first_beat_frame as f64 + beat * self.frames_per_beat()
    }

    fn nudge_frames(&self) -> i64 {
        (self.frames_per_beat() * GRID_NUDGE_BEATS).round().max(1.0) as i64
    }
}

impl ParamTarget for DeckControl {
    /// Handles `deck.<d>.<param>` ids; the deck index is the owner's concern.
    fn set_param(&self, id: &ParamId, value: f64) -> bool {
        match id {
            ParamId::Deck { p, .. } => self.set_deck_param(p, value),
            _ => false,
        }
    }
}

impl ParameterTarget for DeckControl {
    /// The id after `deck.<d>.`: `sync.master`, `loop.quantized.2`, `hotcue1`, and so on.
    fn set_parameter(&self, id: &str, value: f64) -> bool {
        match id.parse::<DeckParam>() {
            Ok(p) => self.set_deck_param(&p, value),
            Err(_) => false,
        }
    }
}

/// Every deck of the engine, routed by the deck index of a `deck.<d>.*` id.
pub(crate) struct DeckBank {
    controls: Vec<Arc<DeckControl>>,
}

impl DeckBank {
    pub(crate) fn new(controls: Vec<Arc<DeckControl>>) -> Self {
        Self { controls }
    }
}

impl ParamTarget for DeckBank {
    fn set_param(&self, id: &ParamId, value: f64) -> bool {
        match id {
            ParamId::Deck { deck, .. } => self
                .controls
                .get(usize::from(*deck))
                .is_some_and(|control| control.set_param(id, value)),
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grid::FixedTempoGrid;
    use crate::DjEngine;
    use om_core::param_id::DeckParam;

    #[test]
    fn grid_edits_change_tempo_phase_meter_and_nothing_without_a_grid() {
        let (engine, _audio) = DjEngine::new(1);
        let control = engine.deck_control(0);
        assert!(!control.set_deck_param(&DeckParam::GridDouble, 1.0));
        assert!(!control.set_deck_param(&DeckParam::GridBeatsPerBar, 3.0));

        let first = 1_000;
        engine.set_grid(
            0,
            Some(Arc::new(FixedTempoGrid::new(120.0, 44_100.0, first))),
        );
        assert!(control.set_deck_param(&DeckParam::GridDouble, 1.0));
        let doubled = control.grid().expect("grid");
        assert_eq!(doubled.bpm(), 240.0);
        assert_eq!(doubled.frame_at_beat(0.0), first);

        assert!(control.set_deck_param(&DeckParam::GridHalf, 1.0));
        let halved = control.grid().expect("grid");
        assert_eq!(halved.bpm(), 120.0);
        assert_eq!(halved.frame_at_beat(0.0), first);

        // 120 BPM at 44.1 kHz is 22050 frames per beat; 1/16 beat rounds to 1378 frames.
        assert!(control.set_deck_param(&DeckParam::GridNudgeForward, 1.0));
        let nudged = control.grid().expect("grid").frame_at_beat(0.0);
        assert_eq!(nudged, first + 1_378);
        assert!(control.set_deck_param(&DeckParam::GridNudgeBack, 0.0));
        assert_eq!(
            control.grid().expect("grid").frame_at_beat(0.0),
            nudged,
            "a release below 0.5 does nothing"
        );
        assert!(control.set_deck_param(&DeckParam::GridNudgeBack, 1.0));
        assert_eq!(control.grid().expect("grid").frame_at_beat(0.0), first);

        // The playhead is at frame 0; put beat 5 there so "downbeat here" has to move the
        // grid's bar phase by one beat.
        let fps: f64 = 44_100.0 * 60.0 / 120.0;
        let first = -(5.0 * fps) as i64;
        engine.set_grid(
            0,
            Some(Arc::new(FixedTempoGrid::new(120.0, 44_100.0, first))),
        );
        let target = engine.deck(0).position_frames();
        assert!(control.set_deck_param(&DeckParam::GridDownbeatHere, 1.0));
        let corrected = control.grid().expect("grid");
        let beat = corrected.beat_at_frame(target).round();
        assert_eq!(beat % f64::from(corrected.beats_per_bar()), 0.0);
        assert_eq!(
            corrected.frame_at_beat(0.0),
            first + fps.round() as i64,
            "the origin moves to the bar start that holds the playhead beat"
        );

        assert!(control.set_deck_param(&DeckParam::GridBeatsPerBar, 3.0));
        assert_eq!(control.grid().expect("grid").beats_per_bar(), 3);
        assert!(!control.set_deck_param(&DeckParam::GridBeatsPerBar, f64::NAN));
        // Tempo edits past the accepted range are refused rather than leaving the grid broken.
        engine.set_grid(0, Some(Arc::new(FixedTempoGrid::new(600.0, 44_100.0, 0))));
        assert!(!control.set_deck_param(&DeckParam::GridDouble, 1.0));
        assert_eq!(control.grid().expect("grid").bpm(), 600.0);
    }
}
