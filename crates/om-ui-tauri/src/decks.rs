//! What the front end knows of each deck's track: the track loader and two generations per deck,
//! one counting every change (track, waveform, hot cues, main cue, structure, grid, phrase) and one
//! counting waveform changes only, so the front end fetches and uploads peaks once per waveform. The
//! control thread ticks it; the deck commands read it from Tauri's IPC threads. The library hub
//! (services, loader, browser) stays on the control thread (it is not `Send`), which publishes what
//! each deck shows ([`PublishedDeck`]) after every tick; only those copies sit behind the lock. A
//! load the front end asks for waits in a queue until the control thread, which holds the loader,
//! runs it.

use crate::lock;
use om_analysis::{StructureResult, VocalActivityResult, WaveformData};
use om_core::param_id::HOTCUES_PER_DECK;
use om_core::DeckFault;
use om_engine::grid::PhraseGrid;
use om_engine::DjEngine;
use om_library::{Library, LibraryError};
use om_ui::library::{Cues, LibraryServices, TrackLoader, WaveformProgress};
use om_ui::widgets::deck::TrackInfo;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// The demo library the control thread runs: its services and the loader over them.
pub struct DeckLibrary {
    pub services: LibraryServices,
    pub loader: TrackLoader,
    /// Separates tracks into stems (the model, the cache); `None` when the app has none.
    pub stems: Option<Box<dyn om_ui::stems::StemHost>>,
}

/// Builds the [`DeckLibrary`] on the control thread, where it then lives.
pub type LibrarySetup = Box<dyn FnOnce() -> Option<DeckLibrary> + Send>;

/// Loads the file at the path into the deck; `Err` is the reason, as the front end shows it.
pub(crate) type LoadFile<'a> = dyn FnMut(usize, &Path) -> Result<(), String> + 'a;

/// A hot cue's stored presentation from the library: its ARGB colour (`0` when none) and label.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HotcueMeta {
    pub colour_argb: u32,
    pub label: String,
}

/// The longest saved cue label kept for display, in characters.
pub(crate) const MAX_LABEL_CHARS: usize = 64;

/// What one deck shows of its loaded track, copied off the loader by the control thread.
#[derive(Debug, Clone, Default)]
pub struct PublishedDeck {
    pub track_id: Option<i64>,
    pub waveform: Option<Arc<WaveformData>>,
    /// Whether the waveform is complete, filling in, pending or failed.
    pub waveform_progress: WaveformProgress,
    /// The cached structure (sections unaligned to the grid), when the track has one.
    pub structure: Option<Arc<StructureResult>>,
    /// The cached vocal-activity result, when the track has one.
    pub vocal_activity: Option<Arc<VocalActivityResult>>,
    /// Confidence of the analysed beat grid, cleared for a stored/manual grid.
    pub grid_confidence: Option<f64>,
    pub track: TrackInfo,
    /// Saved cue presentation by slot, shared with the cache; empty without a loaded track.
    pub hotcue_meta: Arc<Vec<HotcueMeta>>,
    /// Suggested cue positions in source frames (#316); empty without a loaded track.
    pub cue_suggestions: Arc<Vec<i64>>,
}

impl PublishedDeck {
    /// What `loader` holds for `deck` right now, with the cached cue metadata.
    pub fn of(loader: &TrackLoader, deck: usize, hotcue_meta: Arc<Vec<HotcueMeta>>) -> Self {
        Self {
            track_id: loader.loaded_track(deck).map(|t| t.id),
            waveform: loader.waveform(deck).cloned(),
            waveform_progress: loader.waveform_progress(deck),
            structure: loader.structure(deck).cloned(),
            vocal_activity: loader.vocal_activity(deck).cloned(),
            grid_confidence: loader.grid_confidence(deck),
            track: loader.track_info(deck),
            hotcue_meta,
            cue_suggestions: Arc::default(),
        }
    }
}

/// Per-deck cached cue metadata, refreshed only when the track, its cue bank or the cue table
/// changed. Control thread only.
#[derive(Debug, Default)]
pub(crate) struct CueMetaCache {
    decks: Vec<DeckCueCache>,
}

#[derive(Debug, Default)]
struct DeckCueCache {
    track_id: Option<i64>,
    hotcues: Cues,
    revision: Option<(u64, u64)>,
    meta: Arc<Vec<HotcueMeta>>,
}

impl CueMetaCache {
    /// The saved metadata for `deck`'s loaded track. A quiet tick returns the cached copy without
    /// touching the database; a failed refresh keeps the previous metadata for the same track.
    /// `revision` pairs the cue table's write count with the services' change count.
    pub(crate) fn metadata(
        &mut self,
        deck: usize,
        library: &Library,
        track_id: Option<i64>,
        hotcues: Cues,
        revision: (u64, u64),
    ) -> Arc<Vec<HotcueMeta>> {
        if deck >= self.decks.len() {
            self.decks.resize_with(deck + 1, DeckCueCache::default);
        }
        let entry = &mut self.decks[deck];
        let same_track = entry.track_id == track_id;
        let changed = !same_track || entry.hotcues != hotcues || entry.revision != Some(revision);
        if !changed {
            return Arc::clone(&entry.meta);
        }
        entry.track_id = track_id;
        entry.hotcues = hotcues;
        entry.revision = Some(revision);
        let Some(track_id) = track_id else {
            entry.meta = Arc::new(Vec::new());
            return Arc::clone(&entry.meta);
        };
        match saved_cue_meta(library, track_id) {
            Ok(meta) => entry.meta = Arc::new(meta),
            Err(error) => {
                tracing::warn!(track_id, %error, "could not read saved hotcues");
                if !same_track {
                    entry.meta = Arc::new(Vec::new());
                }
            }
        }
        Arc::clone(&entry.meta)
    }
}

/// Everything a deck's suggestions depend on; equal keys give equal suggestions.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct SuggestionKey {
    pub(crate) track_id: Option<i64>,
    /// The deck's length, which the engine may report after the track id.
    pub(crate) length_frames: i64,
    pub(crate) hotcues: Cues,
    pub(crate) main_cue: Option<i64>,
    /// The cue table's write count and the services' change count.
    pub(crate) revision: (u64, u64),
    /// Addresses of the vocal-activity result and beat grid; never dereferenced.
    pub(crate) vocal: usize,
    pub(crate) grid: usize,
}

/// Per-deck cached suggestions, so a quiet tick reads no database. Control thread only.
#[derive(Debug, Default)]
pub(crate) struct SuggestionCache {
    decks: Vec<(SuggestionKey, Arc<Vec<i64>>)>,
}

impl SuggestionCache {
    pub(crate) fn get(
        &mut self,
        deck: usize,
        key: SuggestionKey,
        compute: impl FnOnce() -> Vec<i64>,
    ) -> Arc<Vec<i64>> {
        if deck >= self.decks.len() {
            self.decks.resize_with(deck + 1, Default::default);
        }
        let entry = &mut self.decks[deck];
        // The default key is an empty deck, whose suggestions are empty too.
        if entry.0 != key {
            *entry = (key, Arc::new(compute()));
        }
        Arc::clone(&entry.1)
    }
}

/// The saved hotcues' colour and label by slot, default for slots with no row.
fn saved_cue_meta(library: &Library, track_id: i64) -> Result<Vec<HotcueMeta>, LibraryError> {
    let mut slots = vec![HotcueMeta::default(); HOTCUES_PER_DECK as usize];
    for cue in library.cues().cues(track_id)? {
        let Some(slot) = usize::try_from(cue.slot)
            .ok()
            .and_then(|index| slots.get_mut(index))
        else {
            continue;
        };
        *slot = HotcueMeta {
            colour_argb: cue.colour_argb,
            label: sanitise_label(&cue.label),
        };
    }
    Ok(slots)
}

/// A cue label from the database as shown: no control, bidi or zero-width format characters,
/// whitespace collapsed and trimmed, then capped so invisible text never truncates visible text.
fn sanitise_label(raw: &str) -> String {
    let mut out = String::new();
    let mut chars = 0;
    let mut pending_space = false;
    for ch in raw.chars() {
        if is_invisible_format(ch) {
            continue;
        }
        if ch.is_control() || ch.is_whitespace() || matches!(ch, '\u{2028}' | '\u{2029}') {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        let needed = if pending_space { 2 } else { 1 };
        if chars + needed > MAX_LABEL_CHARS {
            break;
        }
        if pending_space {
            out.push(' ');
            chars += 1;
            pending_space = false;
        }
        out.push(ch);
        chars += 1;
    }
    out
}

fn is_invisible_format(ch: char) -> bool {
    matches!(
        ch,
        '\u{00AD}'
            | '\u{061C}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206F}'
            | '\u{FEFF}'
            | '\u{FFF9}'..='\u{FFFB}'
            | '\u{E0001}'
            | '\u{E0020}'..='\u{E007F}'
    )
}

/// Payload of the `load-failed` event: the deck and why its load did not happen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LoadFailed {
    pub deck: usize,
    pub file: String,
    pub reason: String,
}

/// A load the front end asked for, waiting for the control thread.
#[derive(Debug, Clone, PartialEq, Eq)]
struct LoadRequest {
    deck: usize,
    path: PathBuf,
}

/// Payload of the `deck-changed` event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct DeckChanged {
    pub deck: usize,
    pub generation: u64,
}

/// One deck as the deck commands read it.
#[derive(Debug, Clone, Default)]
pub(crate) struct DeckView {
    pub(crate) generation: u64,
    /// Changes only with the waveform, the peaks `deck_peaks` returns.
    pub(crate) peaks_generation: u64,
    /// The library track loaded in the deck, for its cover art.
    pub(crate) track_id: Option<i64>,
    pub(crate) track: TrackInfo,
    /// Confidence of the analysed grid; `None` for a stored/manual grid.
    pub(crate) grid_confidence: Option<f64>,
    pub(crate) waveform: Option<Arc<WaveformData>>,
    pub(crate) waveform_progress: WaveformProgress,
    pub(crate) structure: Option<Arc<StructureResult>>,
    pub(crate) vocal_activity: Option<Arc<VocalActivityResult>>,
    pub(crate) hotcue_meta: Arc<Vec<HotcueMeta>>,
    pub(crate) cue_suggestions: Arc<Vec<i64>>,
}

/// What a change is measured against: the track, the waveform's address and progress, the hot and
/// main cues and the hot cues' stored presentation, the structure (same address or equal content),
/// and the grid and phrase identities (a grid or phrase correction changes the aligned sections and
/// zoom plan even when the structure is the same).
#[derive(Debug, Clone, Default)]
struct Seen {
    track: Option<i64>,
    waveform: usize,
    waveform_progress: WaveformProgress,
    hotcues: Cues,
    main_cue: Option<i64>,
    fault: Option<DeckFault>,
    hotcue_meta: Arc<Vec<HotcueMeta>>,
    cue_suggestions: Arc<Vec<i64>>,
    structure: Option<Arc<StructureResult>>,
    vocal_activity: Option<Arc<VocalActivityResult>>,
    grid_confidence: Option<f64>,
    grid: usize,
    phrase: Option<PhraseGrid>,
}

impl PartialEq for Seen {
    fn eq(&self, other: &Self) -> bool {
        let same_structure = match (&self.structure, &other.structure) {
            (None, None) => true,
            (Some(a), Some(b)) => Arc::ptr_eq(a, b) || a.as_ref() == b.as_ref(),
            _ => false,
        };
        let same_vocal = match (&self.vocal_activity, &other.vocal_activity) {
            (None, None) => true,
            (Some(a), Some(b)) => Arc::ptr_eq(a, b) || a.as_ref() == b.as_ref(),
            _ => false,
        };
        self.track == other.track
            && self.waveform == other.waveform
            && self.waveform_progress == other.waveform_progress
            && self.hotcues == other.hotcues
            && self.main_cue == other.main_cue
            && self.fault == other.fault
            && self.hotcue_meta == other.hotcue_meta
            && self.cue_suggestions == other.cue_suggestions
            && same_structure
            && same_vocal
            && self.grid_confidence == other.grid_confidence
            && self.grid == other.grid
            && self.phrase == other.phrase
    }
}

#[derive(Debug, Default)]
struct Watch {
    seen: Seen,
    generation: u64,
    peaks_generation: u64,
}

impl Watch {
    /// Takes in what the deck is now; true when anything changed. Only a different waveform
    /// (including none, or a first one) moves the peaks generation.
    fn advance(&mut self, now: Seen) -> bool {
        if self.seen == now {
            return false;
        }
        if self.seen.waveform != now.waveform {
            self.peaks_generation += 1;
        }
        self.seen = now;
        self.generation += 1;
        true
    }
}

struct DeckState {
    /// One per deck once a library publishes; empty before (and without one).
    published: Vec<PublishedDeck>,
    watches: Vec<Watch>,
}

/// The shared deck state; see the module doc.
pub(crate) struct Decks {
    state: Mutex<DeckState>,
    loads: Mutex<Vec<LoadRequest>>,
}

impl Decks {
    /// Generation 0 for every deck, measured from the engine as it is now.
    pub(crate) fn new(engine: &DjEngine) -> Self {
        let mut state = DeckState {
            published: Vec::new(),
            watches: Vec::new(),
        };
        state.watches = (0..engine.num_decks())
            .map(|deck| Watch {
                seen: seen(&state, engine, deck),
                ..Watch::default()
            })
            .collect();
        Self {
            state: Mutex::new(state),
            loads: Mutex::new(Vec::new()),
        }
    }

    /// Takes in what the decks show now and returns the decks that changed since the last call.
    /// The measuring happens under the same lock, so a read never pairs a waveform with the
    /// generation from before it.
    pub(crate) fn publish(
        &self,
        engine: &DjEngine,
        published: Vec<PublishedDeck>,
    ) -> Vec<DeckChanged> {
        let mut state = lock(&self.state);
        state.published = published;
        observe_all(&mut state, engine)
    }

    /// The decks that changed since the last tick, with nothing new published (no library).
    pub(crate) fn tick(&self, engine: &DjEngine) -> Vec<DeckChanged> {
        observe_all(&mut lock(&self.state), engine)
    }

    /// Queues a load of `path` into `deck` for the control thread; `Err` for a deck that does not
    /// exist.
    pub(crate) fn request_load(&self, deck: usize, path: PathBuf) -> Result<(), String> {
        if deck >= lock(&self.state).watches.len() {
            return Err(format!("no deck {deck}"));
        }
        lock(&self.loads).push(LoadRequest { deck, path });
        Ok(())
    }

    /// Runs the queued loads through `load` on the control thread, which owns the loader; returns
    /// the ones that failed. Without a library (`None`) every load fails, saying so.
    pub(crate) fn run_loads(&self, mut load: Option<&mut LoadFile<'_>>) -> Vec<LoadFailed> {
        let requests = std::mem::take(&mut *lock(&self.loads));
        requests
            .into_iter()
            .filter_map(|request| {
                let result = match load.as_deref_mut() {
                    Some(load) => load(request.deck, &request.path),
                    None => Err("no library is open".to_owned()),
                };
                result.err().map(|reason| failed(&request, reason))
            })
            .collect()
    }

    /// Deck `deck` as the commands report it; `None` when there is no such deck.
    pub(crate) fn read(&self, deck: usize) -> Option<DeckView> {
        let state = lock(&self.state);
        let watch = state.watches.get(deck)?;
        let shown = state.published.get(deck);
        Some(DeckView {
            generation: watch.generation,
            peaks_generation: watch.peaks_generation,
            track_id: shown.and_then(|d| d.track_id),
            track: shown.map(|d| d.track.clone()).unwrap_or_default(),
            waveform: shown.and_then(|d| d.waveform.clone()),
            waveform_progress: shown.map(|d| d.waveform_progress).unwrap_or_default(),
            structure: shown.and_then(|d| d.structure.clone()),
            vocal_activity: shown.and_then(|d| d.vocal_activity.clone()),
            grid_confidence: shown.and_then(|d| d.grid_confidence),
            hotcue_meta: shown.map(|d| d.hotcue_meta.clone()).unwrap_or_default(),
            cue_suggestions: shown.map(|d| d.cue_suggestions.clone()).unwrap_or_default(),
        })
    }
}

fn failed(request: &LoadRequest, reason: String) -> LoadFailed {
    let file = request
        .path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| request.path.display().to_string());
    LoadFailed {
        deck: request.deck,
        file,
        reason,
    }
}

fn observe_all(state: &mut DeckState, engine: &DjEngine) -> Vec<DeckChanged> {
    (0..state.watches.len())
        .filter_map(|deck| observe(state, engine, deck))
        .collect()
}

fn observe(state: &mut DeckState, engine: &DjEngine, deck: usize) -> Option<DeckChanged> {
    let now = seen(state, engine, deck);
    let watch = &mut state.watches[deck];
    if !watch.advance(now) {
        return None;
    }
    Some(DeckChanged {
        deck,
        generation: watch.generation,
    })
}

fn seen(state: &DeckState, engine: &DjEngine, deck: usize) -> Seen {
    let shown = state.published.get(deck);
    let snapshot = engine.deck_snapshot(deck);
    Seen {
        track: shown.and_then(|d| d.track_id),
        // The address tells one waveform from the next; it is never dereferenced.
        waveform: shown
            .and_then(|d| d.waveform.as_ref())
            .map_or(0, |w| Arc::as_ptr(w) as usize),
        waveform_progress: shown.map(|d| d.waveform_progress).unwrap_or_default(),
        hotcues: snapshot.map(|s| s.hotcues).unwrap_or_default(),
        main_cue: snapshot.and_then(|s| s.main_cue),
        fault: snapshot.and_then(|s| s.fault),
        hotcue_meta: shown.map(|d| d.hotcue_meta.clone()).unwrap_or_default(),
        cue_suggestions: shown.map(|d| d.cue_suggestions.clone()).unwrap_or_default(),
        structure: shown.and_then(|d| d.structure.clone()),
        vocal_activity: shown.and_then(|d| d.vocal_activity.clone()),
        grid_confidence: shown.and_then(|d| d.grid_confidence),
        // The address tells one grid from the next; it is never dereferenced.
        grid: engine
            .deck_control(deck)
            .grid()
            .as_ref()
            .map_or(0, |g| Arc::as_ptr(g) as *const () as usize),
        phrase: engine.sync().phrase(deck),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use om_library::{core_migrations, CuePoint, OpenMode, TrackRecord};
    use om_ui::library::WaveformState;

    fn engine() -> DjEngine {
        DjEngine::new(2).0
    }

    #[test]
    fn a_quiet_engine_reports_nothing() {
        let engine = engine();
        let decks = Decks::new(&engine);
        assert!(decks.tick(&engine).is_empty());
        assert_eq!(decks.read(0).map(|v| v.generation), Some(0));
    }

    #[test]
    fn a_hot_cue_change_bumps_that_decks_generation_once() {
        let engine = engine();
        let decks = Decks::new(&engine);
        engine.deck(1).set_hotcue(2, 44_100);
        let changes = decks.tick(&engine);
        assert_eq!(
            changes,
            vec![DeckChanged {
                deck: 1,
                generation: 1
            }]
        );
        assert!(decks.tick(&engine).is_empty(), "reported once");
        engine.deck(1).set_hotcue(2, 88_200);
        assert_eq!(decks.tick(&engine)[0].generation, 2);
        assert_eq!(decks.read(1).map(|v| v.generation), Some(2));
        assert_eq!(decks.read(0).map(|v| v.generation), Some(0));
    }

    #[test]
    fn a_main_cue_change_bumps_that_decks_generation_once() {
        let engine = engine();
        let decks = Decks::new(&engine);
        engine.deck(0).set_main_cue(12_345);
        assert_eq!(
            decks.tick(&engine),
            vec![DeckChanged {
                deck: 0,
                generation: 1
            }]
        );
        assert!(decks.tick(&engine).is_empty(), "reported once");
        engine.deck(0).set_main_cue(23_456);
        assert_eq!(decks.tick(&engine)[0].generation, 2);
        let mut hotcues = Cues::default();
        hotcues[0] = Some(1);
        let watched = Seen {
            track: Some(1),
            waveform: 0x10,
            hotcues,
            main_cue: Some(12_345),
            ..Seen::default()
        };
        let mut watch = watching(watched.clone());
        assert!(watch.advance(Seen {
            main_cue: Some(23_456),
            ..watched
        }));
        assert_eq!((watch.generation, watch.peaks_generation), (1, 0));
    }

    fn seen_with(waveform: usize, cue: Option<i64>) -> Seen {
        let mut hotcues = Cues::default();
        hotcues[0] = cue;
        Seen {
            track: Some(1),
            waveform,
            waveform_progress: WaveformProgress::default(),
            hotcues,
            ..Seen::default()
        }
    }

    fn watching(seen: Seen) -> Watch {
        Watch {
            seen,
            ..Watch::default()
        }
    }

    #[test]
    fn a_stored_cue_label_or_colour_change_bumps_the_generation_without_peaks() {
        let engine = engine();
        let decks = Decks::new(&engine);
        let mut shown = vec![PublishedDeck::default(), PublishedDeck::default()];
        shown[0].track_id = Some(1);
        shown[0].hotcue_meta = Arc::new(vec![
            HotcueMeta {
                colour_argb: 0xFF28_E214,
                label: "Drop".into(),
            },
            HotcueMeta::default(),
            HotcueMeta {
                colour_argb: 0xFFFF_3B30,
                label: "Intro".into(),
            },
        ]);
        let changes = decks.publish(&engine, shown.clone());
        assert_eq!(changes.iter().map(|c| c.deck).collect::<Vec<_>>(), [0]);
        let first = decks.read(0).unwrap();
        assert_eq!((first.generation, first.peaks_generation), (1, 0));
        assert_eq!(
            (
                first.hotcue_meta[0].label.as_str(),
                first.hotcue_meta[2].label.as_str()
            ),
            ("Drop", "Intro"),
            "slots keep their order"
        );
        shown[0].hotcue_meta = Arc::new(vec![
            HotcueMeta {
                colour_argb: 0xFF28_E214,
                label: "Break".into(),
            },
            HotcueMeta::default(),
            HotcueMeta {
                colour_argb: 0xFFFF_3B30,
                label: "Intro".into(),
            },
        ]);
        let changes = decks.publish(&engine, shown.clone());
        let label_changed = decks.read(0).unwrap();
        assert_eq!(
            (label_changed.generation, label_changed.peaks_generation),
            (2, 0)
        );
        assert_eq!(changes.len(), 1, "only the deck whose cue changed");
        assert_eq!(label_changed.hotcue_meta[0].label, "Break");
        shown[0].hotcue_meta = Arc::new(vec![
            HotcueMeta {
                colour_argb: 0xFF00_00FF,
                label: "Break".into(),
            },
            HotcueMeta::default(),
            HotcueMeta {
                colour_argb: 0xFFFF_3B30,
                label: "Intro".into(),
            },
        ]);
        decks.publish(&engine, shown);
        let colour_changed = decks.read(0).unwrap();
        assert_eq!(
            (colour_changed.generation, colour_changed.peaks_generation),
            (3, 0)
        );
        assert_eq!(colour_changed.hotcue_meta[0].colour_argb, 0xFF00_00FF);
    }

    fn cue_library() -> (Library, i64) {
        let library = Library::open(":memory:", OpenMode::ReadWrite, core_migrations())
            .expect("open library");
        let track_id = library
            .tracks()
            .insert(&TrackRecord {
                path: "/m/a.wav".into(),
                ..TrackRecord::default()
            })
            .expect("track");
        (library, track_id)
    }

    #[test]
    fn saved_cue_colours_and_labels_are_read_by_slot() {
        let (library, track_id) = cue_library();
        for (slot, colour_argb, label) in [
            (5, 0xFF00_00FF, "Break"),
            (2, 0xFF28_E214, "Drop"),
            (0, 0xFFFF_3B30, "Intro"),
        ] {
            library
                .cues()
                .set_cue(&CuePoint {
                    track_id,
                    slot,
                    position_frames: 4_410,
                    colour_argb,
                    label: label.into(),
                })
                .expect("cue");
        }
        library
            .cues()
            .set_cue(&CuePoint {
                track_id,
                slot: 99,
                ..CuePoint::default()
            })
            .expect("out-of-range slot");
        let meta = saved_cue_meta(&library, track_id).expect("meta");
        assert_eq!(meta.len(), HOTCUES_PER_DECK as usize);
        assert_eq!(
            meta[0],
            HotcueMeta {
                colour_argb: 0xFFFF_3B30,
                label: "Intro".into(),
            }
        );
        assert_eq!(
            meta[2],
            HotcueMeta {
                colour_argb: 0xFF28_E214,
                label: "Drop".into(),
            }
        );
        assert_eq!(
            meta[5],
            HotcueMeta {
                colour_argb: 0xFF00_00FF,
                label: "Break".into(),
            }
        );
        assert!(
            meta.iter()
                .enumerate()
                .all(|(slot, m)| matches!(slot, 0 | 2 | 5) || *m == HotcueMeta::default()),
            "unset slots keep the palette fallback and empty label"
        );
    }

    #[test]
    fn cue_labels_are_sanitised_for_display() {
        let (library, track_id) = cue_library();
        library
            .cues()
            .set_cue(&CuePoint {
                track_id,
                slot: 1,
                label: "  hi\u{0007}\n\u{202E}there\u{2066}  ".into(),
                ..Default::default()
            })
            .expect("cue");
        let long = "x".repeat(MAX_LABEL_CHARS + 10);
        library
            .cues()
            .set_cue(&CuePoint {
                track_id,
                slot: 2,
                label: long,
                ..Default::default()
            })
            .expect("long cue");
        let meta = saved_cue_meta(&library, track_id).expect("meta");
        assert_eq!(meta[1].label, "hi there");
        assert_eq!(meta[2].label.chars().count(), MAX_LABEL_CHARS);
    }

    #[test]
    fn invisible_formats_are_stripped_before_the_label_cap() {
        assert_eq!(
            sanitise_label("\u{FEFF}\u{200B}Dr\u{200D}o\u{00AD}p "),
            "Drop"
        );
        assert_eq!(
            sanitise_label(&format!("{}Pulse", " ".repeat(MAX_LABEL_CHARS * 2))),
            "Pulse",
            "leading whitespace never eats the visible cap"
        );
        assert_eq!(
            sanitise_label(&format!("Intro{} Drop", " ".repeat(MAX_LABEL_CHARS * 2))),
            "Intro Drop"
        );
        let capped = sanitise_label(&format!("{} b", "a".repeat(MAX_LABEL_CHARS - 1)));
        assert_eq!(capped.chars().count(), MAX_LABEL_CHARS - 1);
        assert!(!capped.ends_with(' '), "no trailing space at the cap");
        assert_eq!(
            sanitise_label(&format!("{}X", "a".repeat(MAX_LABEL_CHARS + 5))),
            "a".repeat(MAX_LABEL_CHARS)
        );
    }

    #[test]
    fn cue_meta_cache_reads_once_and_refreshes_on_load_edit_and_cue_change() {
        let (library, track_id) = cue_library();
        library
            .cues()
            .set_cue(&CuePoint {
                track_id,
                slot: 0,
                position_frames: 100,
                colour_argb: 0xFF28_E214,
                label: "Drop".into(),
            })
            .expect("cue");
        let mut cache = CueMetaCache::default();
        let mut hotcues = Cues::default();
        hotcues[0] = Some(100);
        let revision = (library.cue_revision(), 0);
        let first = cache.metadata(0, &library, Some(track_id), hotcues, revision);
        assert_eq!(first[0].label, "Drop");
        // A cue edit moves the cue revision; holding the old revision proves a quiet read is cached.
        library
            .cues()
            .set_cue(&CuePoint {
                track_id,
                slot: 0,
                position_frames: 100,
                colour_argb: 0xFF00_00FF,
                label: "Break".into(),
            })
            .expect("edit");
        let cached = cache.metadata(0, &library, Some(track_id), hotcues, revision);
        assert!(Arc::ptr_eq(&cached, &first), "no query on a quiet tick");
        assert_eq!(cached[0].label, "Drop");
        let edited = cache.metadata(
            0,
            &library,
            Some(track_id),
            hotcues,
            (library.cue_revision(), 0),
        );
        assert_eq!(edited[0].label, "Break");
        assert_eq!(edited[0].colour_argb, 0xFF00_00FF);
        // A library change notification refreshes the same track too.
        library
            .cues()
            .set_cue(&CuePoint {
                track_id,
                slot: 0,
                position_frames: 100,
                colour_argb: 0xFF00_00FF,
                label: "Library".into(),
            })
            .expect("edit");
        let refreshed = cache.metadata(
            0,
            &library,
            Some(track_id),
            hotcues,
            (library.cue_revision(), 1),
        );
        assert_eq!(refreshed[0].label, "Library");
        // A cue-bank change refreshes even before the database revision moves.
        library
            .database()
            .exec(&format!(
                "UPDATE cues SET label='Raw', colour_argb=4294901760 WHERE track_id={track_id};"
            ))
            .expect("raw edit");
        let mut moved = hotcues;
        moved[1] = Some(200);
        let after_move = cache.metadata(
            0,
            &library,
            Some(track_id),
            moved,
            (library.cue_revision(), 1),
        );
        assert_eq!(after_move[0].label, "Raw");
        // Loading another track reads its own cues.
        let next_id = library
            .tracks()
            .insert(&TrackRecord {
                path: "/m/b.wav".into(),
                ..TrackRecord::default()
            })
            .expect("track b");
        library
            .cues()
            .set_cue(&CuePoint {
                track_id: next_id,
                slot: 4,
                label: "Next".into(),
                ..Default::default()
            })
            .expect("cue b");
        let next = cache.metadata(
            0,
            &library,
            Some(next_id),
            moved,
            (library.cue_revision(), 1),
        );
        assert_eq!(next[4].label, "Next");
        let unloaded = cache.metadata(
            0,
            &library,
            None,
            Cues::default(),
            (library.cue_revision(), 1),
        );
        assert!(unloaded.is_empty());
    }

    #[test]
    fn cue_meta_cache_preserves_metadata_when_a_refresh_fails() {
        let (library, track_id) = cue_library();
        library
            .cues()
            .set_cue(&CuePoint {
                track_id,
                slot: 2,
                position_frames: 100,
                colour_argb: 0xFF28_E214,
                label: "Drop".into(),
            })
            .expect("cue");
        let mut cache = CueMetaCache::default();
        let mut hotcues = Cues::default();
        hotcues[2] = Some(100);
        let revision = (library.cue_revision(), 0);
        let first = cache.metadata(0, &library, Some(track_id), hotcues, revision);
        library
            .database()
            .exec("ALTER TABLE cues RENAME TO cues_broken;")
            .expect("break cues table");
        let mut moved = hotcues;
        moved[1] = Some(200);
        let kept = cache.metadata(0, &library, Some(track_id), moved, (revision.0 + 1, 0));
        assert_eq!(kept.as_slice(), first.as_slice());
        assert!(Arc::ptr_eq(&kept, &first), "previous metadata kept");
        let again = cache.metadata(0, &library, Some(track_id), moved, (revision.0 + 1, 0));
        assert!(Arc::ptr_eq(&again, &kept), "no retry on every tick");
        // A quiet tick still does not read once the table is back; a revision moves it.
        library
            .database()
            .exec(
                "UPDATE cues_broken SET label='Recovered'; ALTER TABLE cues_broken RENAME TO cues;",
            )
            .expect("restore cues table");
        let quiet = cache.metadata(0, &library, Some(track_id), moved, (revision.0 + 1, 0));
        assert!(Arc::ptr_eq(&quiet, &kept), "quiet tick stays cached");
        let recovered = cache.metadata(0, &library, Some(track_id), moved, (revision.0 + 2, 0));
        assert_eq!(recovered[2].label, "Recovered");
        let other_track =
            cache.metadata(0, &library, Some(track_id + 1), moved, (revision.0 + 2, 0));
        assert!(
            other_track
                .iter()
                .all(|meta| *meta == HotcueMeta::default()),
            "a new track never shows the old one's cues"
        );
    }

    #[test]
    fn suggestions_are_recomputed_only_when_their_key_changes() {
        let mut cache = SuggestionCache::default();
        let mut key = SuggestionKey {
            track_id: Some(1),
            ..SuggestionKey::default()
        };
        assert_eq!(*cache.get(0, key.clone(), || vec![5]), vec![5]);
        assert_eq!(*cache.get(0, key.clone(), || panic!("cached")), vec![5]);
        key.revision = (1, 0);
        assert!(cache.get(0, key, Vec::new).is_empty());
    }

    #[test]
    fn new_suggestions_bump_the_generation_and_are_read_back() {
        let engine = engine();
        let decks = Decks::new(&engine);
        let deck = PublishedDeck {
            cue_suggestions: Arc::new(vec![44_100]),
            ..PublishedDeck::default()
        };
        let changes = decks.publish(&engine, vec![deck, PublishedDeck::default()]);
        assert_eq!(changes.iter().map(|c| c.deck).collect::<Vec<_>>(), [0]);
        assert_eq!(*decks.read(0).unwrap().cue_suggestions, vec![44_100]);
    }

    #[test]
    fn unloaded_decks_publish_no_cue_metadata() {
        let engine = engine();
        let decks = Decks::new(&engine);
        decks.tick(&engine);
        assert!(decks.read(0).unwrap().hotcue_meta.is_empty());
    }

    #[test]
    fn a_hot_cue_change_leaves_the_peaks_generation() {
        let mut watch = watching(seen_with(0x10, None));
        assert!(watch.advance(seen_with(0x10, Some(44_100))));
        assert_eq!((watch.generation, watch.peaks_generation), (1, 0));
        assert!(!watch.advance(seen_with(0x10, Some(44_100))), "no change");
        assert_eq!((watch.generation, watch.peaks_generation), (1, 0));
    }

    #[test]
    fn a_new_structure_bumps_the_generation_but_not_the_peaks() {
        let mut watch = watching(seen_with(0x10, None));
        let mut structured = seen_with(0x10, None);
        structured.structure = Some(Arc::new(StructureResult {
            mix_in_seconds: 1.0,
            ..StructureResult::default()
        }));
        assert!(watch.advance(structured.clone()));
        assert_eq!((watch.generation, watch.peaks_generation), (1, 0));
        assert!(!watch.advance(structured), "no change");
        // A fresh Arc with equal content is not a change either.
        let mut same = seen_with(0x10, None);
        same.structure = Some(Arc::new(StructureResult {
            mix_in_seconds: 1.0,
            ..StructureResult::default()
        }));
        assert!(!watch.advance(same), "equal content does not bump");
    }

    #[test]
    fn grid_and_phrase_changes_bump_the_generation_once() {
        let engine = engine();
        let decks = Decks::new(&engine);
        let grid = Arc::new(om_engine::grid::FixedTempoGrid::new(120.0, 44_100.0, 0));
        engine.set_grid(0, Some(grid));
        assert_eq!(
            decks.tick(&engine),
            vec![DeckChanged {
                deck: 0,
                generation: 1
            }]
        );
        assert!(decks.tick(&engine).is_empty(), "reported once");
        engine.set_phrase(
            0,
            Some(PhraseGrid {
                first_beat: 0.0,
                beats: 32,
            }),
        );
        assert_eq!(decks.tick(&engine)[0].generation, 2);
        assert!(decks.tick(&engine).is_empty(), "phrase reported once");
        engine.set_phrase(
            0,
            Some(PhraseGrid {
                first_beat: 0.0,
                beats: 16,
            }),
        );
        assert_eq!(decks.tick(&engine)[0].generation, 3);
        assert!(decks.tick(&engine).is_empty());
        // A new grid drops the old phrase and moves both identities in one change.
        engine.set_grid(
            0,
            Some(Arc::new(om_engine::grid::FixedTempoGrid::new(
                124.0, 44_100.0, 0,
            ))),
        );
        assert_eq!(decks.tick(&engine)[0].generation, 4);
        assert!(decks.tick(&engine).is_empty());
    }

    #[test]
    fn publishing_the_same_structure_again_reports_nothing() {
        let engine = engine();
        let decks = Decks::new(&engine);
        let structure = Arc::new(StructureResult::default());
        let loaded = PublishedDeck {
            track_id: Some(1),
            structure: Some(structure),
            ..PublishedDeck::default()
        };
        assert_eq!(
            decks
                .publish(&engine, vec![loaded.clone(), PublishedDeck::default()])
                .len(),
            1
        );
        assert!(
            decks
                .publish(&engine, vec![loaded, PublishedDeck::default()])
                .is_empty(),
            "unchanged PublishedDeck does not bump the generation"
        );
    }

    #[test]
    fn a_new_waveform_bumps_both_generations() {
        let mut watch = watching(seen_with(0x10, None));
        assert!(watch.advance(seen_with(0x20, None)));
        assert_eq!((watch.generation, watch.peaks_generation), (1, 1));
    }

    #[test]
    fn waveform_progress_changes_bump_the_generation_only() {
        let mut watch = watching(seen_with(0x10, None));
        let mut pending = seen_with(0x10, None);
        pending.waveform_progress = WaveformProgress {
            state: WaveformState::Pending,
            coverage: 0.0,
            version: 1,
            attempt: 4,
            revision: 0,
        };
        assert!(watch.advance(pending.clone()));
        assert_eq!((watch.generation, watch.peaks_generation), (1, 0));
        let mut partial = pending;
        partial.waveform_progress.state = WaveformState::Partial;
        partial.waveform_progress.coverage = 0.4;
        partial.waveform_progress.revision = 1;
        assert!(watch.advance(partial.clone()));
        assert_eq!((watch.generation, watch.peaks_generation), (2, 0));
        assert!(!watch.advance(partial), "same progress reported once");
    }

    #[test]
    fn unloading_or_a_first_waveform_bumps_both_generations() {
        let mut watch = watching(seen_with(0x10, None));
        let mut unloaded = seen_with(0, None);
        unloaded.track = None;
        assert!(watch.advance(unloaded));
        assert_eq!((watch.generation, watch.peaks_generation), (1, 1));
        assert!(watch.advance(seen_with(0x30, None)));
        assert_eq!((watch.generation, watch.peaks_generation), (2, 2));
    }

    #[test]
    fn a_vocal_activity_refresh_bumps_generation_without_bumping_peaks() {
        let engine = engine();
        let decks = Decks::new(&engine);
        let activity = |end: f64| {
            Arc::new(VocalActivityResult {
                source: om_analysis::VocalActivitySource::SeparatedVocals,
                regions: vec![om_analysis::VocalRegion {
                    start_seconds: 1.0,
                    end_seconds: end,
                    confidence: 0.8,
                }],
                stem_id: None,
            })
        };
        let loaded = PublishedDeck {
            track_id: Some(1),
            vocal_activity: Some(activity(2.0)),
            ..PublishedDeck::default()
        };
        assert_eq!(
            decks
                .publish(&engine, vec![loaded.clone(), PublishedDeck::default()])
                .len(),
            1
        );
        let view = decks.read(0).unwrap();
        assert_eq!((view.generation, view.peaks_generation), (1, 0));
        assert_eq!(view.vocal_activity.as_ref().unwrap().regions.len(), 1);
        assert!(
            decks
                .publish(&engine, vec![loaded, PublishedDeck::default()])
                .is_empty(),
            "same content does not bump the generation"
        );
        let updated = PublishedDeck {
            track_id: Some(1),
            vocal_activity: Some(activity(3.0)),
            ..PublishedDeck::default()
        };
        assert_eq!(
            decks
                .publish(&engine, vec![updated, PublishedDeck::default()])
                .len(),
            1
        );
        let view = decks.read(0).unwrap();
        assert_eq!((view.generation, view.peaks_generation), (2, 0));
    }

    #[test]
    fn a_title_only_change_leaves_the_peaks_generation() {
        let mut watch = watching(seen_with(0x10, None));
        let mut retitled = seen_with(0x10, None);
        retitled.track = Some(2);
        assert!(watch.advance(retitled));
        assert_eq!((watch.generation, watch.peaks_generation), (1, 0));
    }

    #[test]
    fn a_hot_cue_change_on_the_engine_reads_back_without_a_peaks_bump() {
        let engine = engine();
        let decks = Decks::new(&engine);
        engine.deck(0).set_hotcue(1, 1_000);
        decks.tick(&engine);
        let view = decks.read(0).unwrap();
        assert_eq!((view.generation, view.peaks_generation), (1, 0));
    }

    #[test]
    fn an_unknown_deck_reads_none() {
        let engine = engine();
        assert!(Decks::new(&engine).read(2).is_none());
    }

    #[test]
    fn without_a_loader_a_deck_is_empty() {
        let engine = engine();
        let view = Decks::new(&engine).read(0).unwrap();
        assert_eq!(view.track, TrackInfo::default());
        assert!(view.waveform.is_none());
    }

    #[test]
    fn a_load_for_a_deck_that_does_not_exist_is_refused() {
        let engine = engine();
        let decks = Decks::new(&engine);
        assert!(decks.request_load(2, PathBuf::from("/m/a.wav")).is_err());
        assert!(decks.request_load(1, PathBuf::from("/m/a.wav")).is_ok());
    }

    #[test]
    fn without_a_library_a_queued_load_fails_once_naming_the_file() {
        let engine = engine();
        let decks = Decks::new(&engine);
        decks
            .request_load(1, PathBuf::from("/music/set/intro.flac"))
            .unwrap();
        let failures = decks.run_loads(None);
        assert_eq!(
            failures,
            vec![LoadFailed {
                deck: 1,
                file: "intro.flac".to_owned(),
                reason: "no library is open".to_owned(),
            }]
        );
        assert!(decks.run_loads(None).is_empty(), "the queue drained");
    }
}
