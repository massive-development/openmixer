//! The automix host over the app's library: the queue picks, the track loader loads, the analysis
//! cache says where the beats, the key and the structure of each deck are. [`AppAutomixHost`] is
//! the [`om_automix::AutomixHost`] the window steps; it is generic over [`AutomixLibrary`] so the
//! tests run it over an in-memory library with no window.
//!
//! Threads: the window thread. The library and the track loader are not `Send` (the services hold
//! `Rc` state), so the host lives beside them, and [`AutomixRunner`](crate::automix_service::AutomixRunner)
//! is stepped from the window's frame tick. Loads are synchronous (the loader decodes on the
//! caller), so [`AutomixHost::poll_load`] is always ready once `start_load` succeeded.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use om_analysis::{arrange, Section as AnalysisSection, VocalActivityResult};
use om_automix::queue::{AutomixQueue, QueueTrack};
use om_automix::{
    AutomixHost, Camelot, DeckInfo, GridView, LoadPoll, NextTrack, Phrase, Section, SectionKind,
    VocalRegion,
};
use om_core::AutomixQueueReport;
use om_engine::grid::BeatGrid;
use om_engine::DjEngine;
use om_library::{PrepStatus, TrackRecord};
use om_ui::library::{LibraryServices, TrackLoader};

use crate::automix_queue::{LibraryQueue, QueueSettings, SharedQueueSettings};

/// What the host needs from the window's library: the services and the loader, borrowed together.
pub trait AutomixLibrary {
    fn parts(&self) -> (&LibraryServices, &TrackLoader);
    fn parts_mut(&mut self) -> (&mut LibraryServices, &mut TrackLoader);
}

/// How often a library change may rebuild the queue preview.
const PREVIEW_PERIOD: Duration = Duration::from_secs(5);

/// The engine's grid as the planner's view (same four methods).
struct EngineGrid(Arc<dyn BeatGrid>);

impl GridView for EngineGrid {
    fn bpm(&self) -> f64 {
        self.0.bpm()
    }
    fn beats_per_bar(&self) -> i32 {
        self.0.beats_per_bar()
    }
    fn beat_at_frame(&self, frame: i64) -> f64 {
        self.0.beat_at_frame(frame)
    }
    fn frame_at_beat(&self, beat: f64) -> i64 {
        self.0.frame_at_beat(beat)
    }
}

/// Beats this close to a whole one are whole: an aligned boundary passes through whole frames on
/// its way here, which costs up to half a frame, and 31.99999 beats must still count as 32.
const WHOLE_BEAT_TOLERANCE: f64 = 0.001;

fn beat_at(seconds: f64, rate: f64, grid: &dyn BeatGrid) -> f64 {
    let beat = grid.beat_at_frame((seconds * rate).round() as i64);
    let whole = beat.round();
    if (beat - whole).abs() <= WHOLE_BEAT_TOLERANCE {
        whole
    } else {
        beat
    }
}

/// Vocal regions in beats on the deck's grid. Fallback regions stay marked as estimates so the
/// planner never lets one move a stem.
fn vocal_regions_of(
    activity: &VocalActivityResult,
    rate: f64,
    grid: &dyn BeatGrid,
) -> Vec<VocalRegion> {
    let stem_derived = !activity.source.is_fallback();
    activity
        .regions
        .iter()
        .filter_map(|region| {
            let start = beat_at(region.start_seconds, rate, grid);
            let end = beat_at(region.end_seconds, rate, grid);
            (start.is_finite() && end.is_finite() && end > start).then_some(VocalRegion {
                start_beat: start,
                end_beat: end,
                confidence: region.confidence as f32,
                stem_derived,
            })
        })
        .collect()
}

/// `DeckInfo` for the track on a deck, from the library's cache and the engine's deck state.
/// Returns `None` when the deck is empty.
fn deck_info_for<L: AutomixLibrary>(library: &L, engine: &DjEngine, deck: u8) -> Option<DeckInfo> {
    let (services, loader) = library.parts();
    let track = loader.loaded_track(usize::from(deck))?;
    let snap = engine.deck_snapshot(usize::from(deck))?;
    let rate = if snap.file_sample_rate > 0.0 {
        snap.file_sample_rate
    } else {
        44_100.0
    };
    let analysis = services.analysis_for(track);
    let grid = analysis.grid;
    let vocal_activity = analysis.vocal_activity;
    // Aligned here, to the grid read just above, so a corrected grid needs no re-analysis.
    let structure = services
        .structure_for(track)
        .map(|s| arrange(&s, grid.as_deref(), rate));
    let to_beat = |seconds: f64, grid: &dyn BeatGrid| beat_at(seconds, rate, grid);
    let (bpm, length_beats, sections, vocal_regions, mix_in, mix_out) = match &grid {
        Some(g) => {
            let sections = structure
                .as_ref()
                .map(|s| {
                    s.sections
                        .iter()
                        .map(|sec: &AnalysisSection| Section {
                            start_beat: to_beat(sec.start_seconds, g.as_ref()),
                            end_beat: to_beat(sec.end_seconds, g.as_ref()),
                            kind: SectionKind::from_label(&sec.label),
                            energy: sec.energy,
                        })
                        .collect()
                })
                .unwrap_or_default();
            let vocal_regions = vocal_activity
                .as_deref()
                .map(|activity| vocal_regions_of(activity, rate, g.as_ref()))
                .unwrap_or_default();
            let (mix_in, mix_out) = structure.as_ref().map_or((None, None), |s| {
                (
                    Some(to_beat(s.mix_in_seconds, g.as_ref())),
                    Some(to_beat(s.mix_out_seconds, g.as_ref())),
                )
            });
            (
                g.bpm(),
                g.beat_at_frame(snap.length_frames),
                sections,
                vocal_regions,
                mix_in,
                mix_out,
            )
        }
        None => (
            track.bpm.unwrap_or(0.0),
            0.0,
            Vec::new(),
            Vec::new(),
            None,
            None,
        ),
    };
    let has_grid = grid.is_some();
    Some(DeckInfo {
        deck,
        grid: grid.map(|g| Arc::new(EngineGrid(g)) as Arc<dyn GridView>),
        // Unparsable codes are unknown to the planner; keep the record's text only when it parses.
        camelot: if Camelot::parse(&track.camelot).is_some() {
            track.camelot.trim().to_owned()
        } else {
            String::new()
        },
        sections,
        vocal_regions,
        mix_out,
        mix_in,
        user_cue: None,
        phrase: structure
            .as_ref()
            .and_then(|s| s.phrase)
            .filter(|_| has_grid)
            .map(|p| Phrase {
                first_beat: p.first_beat,
                beats: f64::from(p.beats),
            }),
        has_stems: engine.deck(usize::from(deck)).has_stems(),
        length_beats,
        bpm,
        loaded_track_id: Some(track.id),
    })
}

/// The queue track of a loaded record, for the queue's key and tempo preference.
fn current_track(track: &TrackRecord) -> QueueTrack {
    QueueTrack {
        id: track.id,
        title: track.title.clone(),
        artist: track.artist.clone(),
        path: track.path.clone(),
        bpm: track.bpm,
        camelot: track.camelot.clone(),
        has_grid: true,
    }
}

/// The automix host over the window's library.
pub struct AppAutomixHost<L: AutomixLibrary + 'static> {
    engine: Arc<DjEngine>,
    library: Rc<RefCell<L>>,
    queue: LibraryQueue,
    /// The Automix page's queue settings, read before each pick. `None` keeps the queue as built.
    shared_queue: Option<SharedQueueSettings>,
    /// Why the last load failed, for the controller's `last_error` (the controller also says it).
    last_load_error: Option<String>,
    applied_queue: Option<QueueSettings>,
    preview_due: bool,
    preview_revision: u64,
    previewed_at: Instant,
}

impl<L: AutomixLibrary + 'static> AppAutomixHost<L> {
    /// A host that picks from `queue` and loads through `library`. The queue's beat-grid check is
    /// the analysis cache's (a BPM alone does not count): this sets it.
    pub fn new(engine: Arc<DjEngine>, library: Rc<RefCell<L>>, mut queue: LibraryQueue) -> Self {
        let check_library = Rc::clone(&library);
        queue = queue
            .with_grid_check(move |track| check_library.borrow().parts().0.has_beat_grid(track))
            .with_file_check(|track| std::path::Path::new(&track.path).is_file());
        Self {
            engine,
            library,
            queue,
            shared_queue: None,
            last_load_error: None,
            applied_queue: None,
            preview_due: true,
            preview_revision: 0,
            previewed_at: Instant::now(),
        }
    }

    /// Takes the queue settings from `settings` before every pick.
    pub fn with_shared_queue(mut self, settings: SharedQueueSettings) -> Self {
        self.shared_queue = Some(settings);
        self
    }

    /// Takes the page's queue settings; a change makes the preview due.
    fn apply_shared_queue(&mut self) {
        let Some(shared) = &self.shared_queue else {
            return;
        };
        let settings = shared.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if self.applied_queue.as_ref() != Some(&settings) {
            self.queue.apply(&settings);
            self.applied_queue = Some(settings);
            self.preview_due = true;
        }
    }

    /// The queue, for changing its source or reading its skips.
    pub fn queue_mut(&mut self) -> &mut LibraryQueue {
        &mut self.queue
    }

    /// The reason the last `start_load` failed, if any.
    pub fn last_load_error(&self) -> Option<&str> {
        self.last_load_error.as_deref()
    }
}

impl<L: AutomixLibrary + 'static> AutomixHost for AppAutomixHost<L> {
    fn next_track(&mut self, playing_deck: u8, tempo_gate: Option<f64>) -> Option<NextTrack> {
        self.queue.set_tempo_gate(tempo_gate);
        self.apply_shared_queue();
        let current = {
            let library = self.library.borrow();
            library
                .parts()
                .1
                .loaded_track(usize::from(playing_deck))
                .map(current_track)
        };
        let pick = self.queue.next_track(current.as_ref());
        // A pick (or a failed one) moves the position, so the preview is out of date.
        self.preview_due = true;
        let pick = pick?;
        Some(NextTrack {
            id: pick.id,
            title: pick.title,
            bpm: pick.bpm,
            key: pick.camelot,
        })
    }

    fn start_load(&mut self, deck: u8, track: &NextTrack) -> Result<(), String> {
        let mut library = self.library.borrow_mut();
        let (services, loader) = library.parts_mut();
        let result = loader
            .load(&self.engine, services, usize::from(deck), track.id, false)
            .map_err(|error| error.to_string());
        self.last_load_error = result.as_ref().err().cloned();
        result
    }

    fn poll_load(&mut self, _deck: u8) -> LoadPoll {
        // Loads are synchronous: `start_load` returned, so the deck holds the track.
        LoadPoll::Ready
    }

    fn analysis_pending(&mut self, deck: u8) -> bool {
        let library = self.library.borrow();
        let (services, loader) = library.parts();
        let Some(track) = loader.loaded_track(usize::from(deck)) else {
            return false;
        };
        matches!(
            services.library().prep_queue().find(track.id),
            Ok(Some(entry)) if matches!(entry.status, PrepStatus::Queued | PrepStatus::Running)
        )
    }

    fn choose_next(&mut self, track_id: Option<i64>) {
        self.queue.choose_next(track_id);
        self.preview_due = true;
    }

    fn queue_report(&mut self) -> AutomixQueueReport {
        self.apply_shared_queue();
        let revision = self.library.borrow().parts().0.revision();
        // A library change (a playlist edit, a finished analysis) is picked up at most this often:
        // an import bumps the revision for every track.
        let stale =
            revision != self.preview_revision && self.previewed_at.elapsed() >= PREVIEW_PERIOD;
        if self.preview_due || stale {
            self.preview_due = false;
            self.preview_revision = revision;
            self.previewed_at = Instant::now();
            self.queue.refresh_preview();
        }
        self.queue.report().clone()
    }

    fn deck_info(&mut self, deck: u8) -> Option<DeckInfo> {
        let library = self.library.borrow();
        deck_info_for(&*library, &self.engine, deck)
    }

    fn deck_title(&mut self, deck: u8) -> String {
        let library = self.library.borrow();
        library
            .parts()
            .1
            .loaded_track(usize::from(deck))
            .map(|t| t.title.clone())
            .unwrap_or_default()
    }

    fn underruns(&self, deck: u8) -> u64 {
        let deck = usize::from(deck);
        if deck >= self.engine.num_decks() {
            return 0;
        }
        u64::from(self.engine.deck(deck).underrun_count())
    }
}

impl AutomixLibrary for om_ui::library::hub::LibraryHub {
    fn parts(&self) -> (&LibraryServices, &TrackLoader) {
        (&self.services, &self.loader)
    }

    fn parts_mut(&mut self) -> (&mut LibraryServices, &mut TrackLoader) {
        (&mut self.services, &mut self.loader)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use om_analysis::{
        AnalysedBeatGrid, BeatGridModel, VocalActivitySource, VocalRegion as AnalysisVocalRegion,
    };

    #[test]
    fn a_bar_line_reads_as_a_whole_beat_at_any_tempo() {
        let rate = 44_100.0;
        for bpm in [87.3, 123.45, 128.0, 173.9] {
            let grid = AnalysedBeatGrid::new(BeatGridModel::constant(bpm, rate, 1234.5, 4));
            for bar in 0..200 {
                let beat = f64::from(bar) * 4.0;
                let seconds = grid.frame_at_beat(beat) as f64 / rate;
                assert_eq!(beat_at(seconds, rate, &grid), beat, "{bpm} BPM");
            }
            let between = grid.frame_at_beat(10.25) as f64 / rate;
            assert!((beat_at(between, rate, &grid) - 10.25).abs() < 0.001);
        }
    }

    #[test]
    fn vocal_regions_convert_to_beats_and_keep_their_source() {
        let rate = 44_100.0;
        let grid = AnalysedBeatGrid::new(BeatGridModel::constant(120.0, rate, 0.0, 4));
        let activity = |source| VocalActivityResult {
            source,
            regions: vec![AnalysisVocalRegion {
                start_seconds: 2.0,
                end_seconds: 4.0,
                confidence: 0.8,
            }],
            stem_id: None,
        };
        let stem = vocal_regions_of(&activity(VocalActivitySource::SeparatedVocals), rate, &grid);
        assert_eq!(stem.len(), 1);
        // 120 BPM, 2 s per beat: 2 s is beat 4 and 4 s is beat 8.
        assert_eq!((stem[0].start_beat, stem[0].end_beat), (4.0, 8.0));
        assert!((stem[0].confidence - 0.8).abs() < 1e-6);
        assert!(stem[0].stem_derived && stem[0].eligible_for_stem_move());

        let fallback = vocal_regions_of(&activity(VocalActivitySource::FullMix), rate, &grid);
        assert_eq!(fallback.len(), 1);
        assert!(!fallback[0].stem_derived);
        assert!(!fallback[0].eligible_for_stem_move());
    }
}
