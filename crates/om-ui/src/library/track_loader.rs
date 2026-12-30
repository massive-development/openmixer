//! Loads library tracks into decks. The file goes to the engine deck; the track metadata, the cached
//! waveform and the cached beat grid follow. A track that is not analysed yet is queued in the prep
//! queue with priority, and when the queue reports it done the deck is refreshed from the library.
//!
//! The waveform and track metadata are kept per deck for the deck widgets to read ([`Self::waveform`],
//! [`Self::track_info`]); the beat grid is set on the engine, which owns the clock. The loader holds
//! a subscription to the services and must be pumped ([`Self::pump`]) after the services are.
//!
//! A load also restores the track's saved cues (hotcues and main cue) into the deck, and each pump
//! writes cue edits back ([`CueSaver`]) and counts playing time for the play history ([`PlayTracker`]).
//!
//! Stems on load (ADR 0010): the track's cached stem set when there is one (and `stems.autoLoad`
//! is on), else live stems when the live provider is ready (the track is registered for live
//! separation and the deck attaches the window it gets), else the plain track with a status note.
//! Live separation of a deck stops when it loads another track or its stems are switched off.
//! While live stems are still starting, a stopped deck gets them on a later pump.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use om_analysis::{BeatGridModel, StructureResult, VocalActivityResult, WaveformData};
use om_core::param_id::HOTCUES_PER_DECK;
use om_core::{Command, CommandSink, StemSetRef};
use om_engine::deck::STEM_FILES;
use om_engine::grid::{BeatGrid, PhraseGrid};
use om_engine::DjEngine;
use om_library::{
    Ingestor, Library, LibraryError, MetadataReaderRegistry, PrepEntry, PrepStatus, TrackRecord,
    MAIN_CUE_SLOT,
};

use super::cue_saver::{CueSaver, DeckCues};
use super::play_tracker::PlayTracker;
use super::services::{LibraryEvent, LibraryServices, TrackAnalysis};
use super::waveform_progress::{WaveformDisplay, WaveformProgress, WaveformState};
use crate::stems::{current_stem_row, LiveRegistration, LiveStemProvider, LiveStemsState};
use crate::widgets::deck::TrackInfo;

mod suggestions;
pub use suggestions::SuggestionError;

/// Why a track could not be loaded into a deck. The display text is shown in the status line.
#[derive(Debug, thiserror::Error)]
pub enum LoadError {
    /// Nothing is wired to load tracks (no deck handler).
    #[error("loading is not available")]
    Unavailable,
    #[error("unknown track {0}")]
    UnknownTrack(i64),
    #[error("no such deck")]
    NoSuchDeck,
    /// A playing deck refuses a load unless forced.
    #[error("deck is playing")]
    DeckPlaying,
    #[error("file is missing")]
    FileMissing,
    #[error("cannot decode {file}")]
    Decode { file: String },
    /// The track has no complete cached stem set for the separator. The status line says so.
    #[error("no stems \u{2014} Prepare stems")]
    NoStems,
    /// Stems switch only while the deck is stopped.
    #[error("stop the deck to switch stems")]
    StemsWhilePlaying,
    /// The stem files would not load. The deck keeps its plain track.
    #[error("stems failed: {0}")]
    Stems(String),
    #[error(transparent)]
    Library(#[from] LibraryError),
}

/// Where the stem cache is, and which separator's output the loader looks for.
impl LoadError {
    /// What a library row says about a track this error leaves unplayable, in words (errors are
    /// not shown in red). `None` for an error about the deck or the moment, not the file.
    pub fn row_reason(&self) -> Option<&'static str> {
        match self {
            LoadError::FileMissing => Some("file is missing"),
            LoadError::Decode { .. } => Some("can't read file"),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StemSource {
    /// The cache root; a track's stem set is `root/<dir>` from its `track_stems` row.
    pub root: PathBuf,
    pub sep_id: String,
    pub version: i32,
}

/// A deck's beat grid and the phrases counted on it.
#[derive(Default)]
struct Timing {
    grid: Option<Arc<dyn BeatGrid>>,
    phrase: Option<PhraseGrid>,
}

impl Timing {
    /// Grid first: the engine drops the phrase with the grid it was counted on.
    fn give_to(&self, engine: &DjEngine, deck: usize) {
        engine.set_grid(deck, self.grid.clone());
        engine.set_phrase(deck, self.phrase);
    }
}

#[derive(Default)]
struct Slot {
    track: Option<TrackRecord>,
    /// Queued for analysis; refreshed when the queue reports it done.
    awaiting_analysis: bool,
    /// The cached waveform or the running analyser's prefix, with its progress state.
    waveform: WaveformDisplay,
    vocal_activity: Option<Arc<VocalActivityResult>>,
    /// The cached structure for `track`, unaligned to the grid; refreshed when analysis finishes.
    structure: Option<Arc<StructureResult>>,
    /// What the deck was given for `track`; put back if a later load fails.
    timing: Timing,
    /// Why the track's stems did not load after the last load, for the status line.
    stem_note: Option<String>,
    /// The analysed grid's confidence, cleared once the user corrects the grid.
    grid_confidence: Option<f64>,
    /// The deck's live separation, while it has one.
    live: Option<LiveRegistration>,
    /// A track waiting for live stems to finish starting.
    live_waiting: Option<PathBuf>,
}

pub struct TrackLoader {
    slots: Vec<Slot>,
    events: Receiver<LibraryEvent>,
    plays: Vec<PlayTracker>,
    /// Plays that crossed the threshold while the library could not be written to (an import
    /// merge), as `(track_id, deck, played_ms)`; written on a later pump once writes are free.
    pending_plays: Vec<(i64, Option<u8>, i64)>,
    cues: CueSaver,
    /// When the previous pump ran; the playing time credited to the decks is measured from here.
    last_pump: Option<Instant>,
    stem_source: Option<StemSource>,
    stem_auto_load: bool,
    /// Carries `Command::LoadStems`; `None` loads the deck directly.
    stem_sink: Option<Arc<dyn CommandSink>>,
    /// Stem directories registered with the engine, so each is registered once.
    stem_sets: HashMap<PathBuf, StemSetRef>,
    /// Live separation for tracks without cached stems; `None` leaves them plain.
    live: Option<Arc<dyn LiveStemProvider>>,
}

impl TrackLoader {
    /// A loader for `num_decks` decks. Subscribes to `services` for analysis completions.
    pub fn new(services: &mut LibraryServices, num_decks: usize) -> Self {
        Self {
            slots: (0..num_decks).map(|_| Slot::default()).collect(),
            events: services.subscribe(),
            plays: vec![PlayTracker::default(); num_decks],
            pending_plays: Vec::new(),
            cues: CueSaver::new(num_decks),
            last_pump: None,
            stem_source: None,
            stem_auto_load: false,
            stem_sink: None,
            stem_sets: HashMap::new(),
            live: None,
        }
    }

    /// Sets the live stem provider tracks without cached stems use (`None`: they load plain).
    /// Control thread.
    pub fn configure_live(&mut self, live: Option<Arc<dyn LiveStemProvider>>) {
        self.live = live;
    }

    /// The live separation id of `deck`, while it has one.
    pub fn live_id(&self, deck: usize) -> Option<u64> {
        self.slots.get(deck)?.live.as_ref().map(|r| r.id)
    }

    /// Sets where cached stems are found, whether a track's stems load with it, and the sink
    /// `Command::LoadStems` goes through (`None` loads the deck directly). Without a source no
    /// track has cached stems. Control thread.
    pub fn configure_stems(
        &mut self,
        source: Option<StemSource>,
        auto_load: bool,
        sink: Option<Arc<dyn CommandSink>>,
    ) {
        self.stem_source = source;
        self.stem_auto_load = auto_load;
        self.stem_sink = sink;
    }

    /// The stem directory of `track_id` when the cache holds every stem file for the configured
    /// separator. A row whose files are gone does not count.
    pub fn cached_stems(&self, library: &Library, track_id: i64) -> Option<PathBuf> {
        let source = self.stem_source.as_ref()?;
        let record = current_stem_row(library, track_id, (&source.sep_id, source.version))?;
        let dir = source.root.join(&record.dir);
        STEM_FILES
            .iter()
            .all(|name| dir.join(name).is_file())
            .then_some(dir)
    }

    /// Why the stems of `deck` did not load with its last track, when they did not.
    pub fn stem_note(&self, deck: usize) -> Option<&str> {
        self.slots.get(deck)?.stem_note.as_deref()
    }

    /// The explicit 'Load stems' / 'Stems off' action for the loaded track of `deck`. Returns true
    /// when the deck now plays from stems. Refused while the deck plays, so a mode never changes
    /// mid-play; a track without a complete cached set is `NoStems`, and a failed load leaves the
    /// deck plain.
    pub fn toggle_stems(
        &mut self,
        engine: &DjEngine,
        services: &LibraryServices,
        deck: usize,
    ) -> Result<bool, LoadError> {
        if deck >= self.slots.len() {
            return Err(LoadError::NoSuchDeck);
        }
        if engine.deck(deck).is_playing() {
            return Err(LoadError::StemsWhilePlaying);
        }
        self.slots[deck].stem_note = None;
        self.slots[deck].live_waiting = None;
        if engine.deck(deck).has_stems() {
            engine.deck(deck).clear_stems();
            self.release_live(deck);
            return Ok(false);
        }
        let track = self.slots[deck].track.clone().ok_or(LoadError::NoStems)?;
        if let Some(dir) = self.cached_stems(services.library(), track.id) {
            self.start_stems(engine, deck, &dir)?;
            return Ok(true);
        }
        if !self.live.as_ref().is_some_and(|l| l.state().is_ready()) {
            return Err(LoadError::NoStems);
        }
        self.attach_live(engine, deck, Path::new(&track.path))?;
        Ok(true)
    }

    /// Ends the deck's live separation: the worker stops serving it and its window closes.
    fn release_live(&mut self, deck: usize) {
        self.slots[deck].live_waiting = None;
        let Some(registration) = self.slots[deck].live.take() else {
            return;
        };
        registration.window.close();
        if let Some(live) = &self.live {
            live.unregister(registration.id);
        }
    }

    /// Hands decks whose separation stopped (live stems switched off, restarted, failed or too
    /// slow) back to the plain track, without a break in the audio.
    fn release_stopped_live(&mut self, engine: &DjEngine) {
        let Some(live) = self.live.clone() else {
            return;
        };
        for deck in 0..self.slots.len() {
            let registration = self.slots[deck].live.as_ref();
            if registration.is_none_or(|r| live.is_live(r.id)) {
                continue;
            }
            engine.deck(deck).retire_live_stems();
            self.release_live(deck);
            let why = match live.state() {
                LiveStemsState::Unavailable(why) => why.line(),
                _ => "live stems stopped".to_owned(),
            };
            self.slots[deck].stem_note = Some(format!("{why}; playing the plain track"));
        }
    }

    /// Registers `track` for live separation and attaches its window to `deck`, through the
    /// command sink when there is one. A failed attach unregisters again.
    fn attach_live(
        &mut self,
        engine: &DjEngine,
        deck: usize,
        track: &Path,
    ) -> Result<(), LoadError> {
        let live = self.live.clone().ok_or(LoadError::NoStems)?;
        if engine.deck(deck).is_playing() {
            return Err(LoadError::StemsWhilePlaying);
        }
        let registration = live.register(track).map_err(LoadError::Stems)?;
        let window = Arc::clone(&registration.window);
        let attached = match self.stem_sink.clone() {
            None => engine
                .deck(deck)
                .load_live_stems(track, window)
                .map_err(|error| LoadError::Stems(error.to_string())),
            Some(sink) => {
                let set = engine.register_live_stem_set(track, window);
                let deck_number = u8::try_from(deck).map_err(|_| LoadError::NoSuchDeck)?;
                sink.send(Command::LoadStems {
                    deck: deck_number,
                    set,
                })
                .map_err(|error| LoadError::Stems(error.to_string()))
            }
        };
        if let Err(error) = attached {
            registration.window.close();
            live.unregister(registration.id);
            return Err(error);
        }
        self.slots[deck].live = Some(registration);
        Ok(())
    }

    /// The live step of a track load: attach when live stems are ready, wait when they are
    /// starting, or note why the deck plays plain. Off says nothing.
    fn start_live(&mut self, engine: &DjEngine, deck: usize, track: &Path) {
        let Some(live) = self.live.clone() else {
            return;
        };
        let note = match live.state() {
            LiveStemsState::Off => None,
            LiveStemsState::Starting => {
                self.slots[deck].live_waiting = Some(track.to_owned());
                Some("live stems are starting; playing the plain track until they are ready".into())
            }
            LiveStemsState::Unavailable(why) => {
                Some(format!("{}; playing the plain track", why.line()))
            }
            LiveStemsState::Ready(_) => self
                .attach_live(engine, deck, track)
                .err()
                .map(|error| format!("live stems: {error}; playing the plain track")),
        };
        self.slots[deck].stem_note = note;
    }

    /// Attaches live stems to stopped decks whose track waited for them to start.
    fn retry_live(&mut self, engine: &DjEngine) {
        for deck in 0..self.slots.len() {
            let Some(track) = self.slots[deck].live_waiting.clone() else {
                continue;
            };
            if engine.deck(deck).has_stems() {
                self.slots[deck].live_waiting = None;
                continue;
            }
            let state = self
                .live
                .as_ref()
                .map_or(LiveStemsState::Off, |l| l.state());
            match state {
                LiveStemsState::Starting => continue,
                LiveStemsState::Ready(_) if engine.deck(deck).is_playing() => continue,
                _ => {}
            }
            self.slots[deck].live_waiting = None;
            self.start_live(engine, deck, &track);
        }
    }

    /// Loads the stem set in `dir` into `deck`, through the command sink when there is one.
    fn start_stems(&mut self, engine: &DjEngine, deck: usize, dir: &Path) -> Result<(), LoadError> {
        // The entry is in use now: keep it from the LRU eviction that follows the next separation.
        touch_stem_entry(dir);
        let Some(sink) = self.stem_sink.clone() else {
            return engine
                .deck(deck)
                .load_stems(dir)
                .map_err(|error| LoadError::Stems(error.to_string()));
        };
        let set = match self.stem_sets.get(dir) {
            Some(set) => *set,
            None => {
                let set = engine.register_stem_set(dir);
                self.stem_sets.insert(dir.to_owned(), set);
                set
            }
        };
        let deck_number = u8::try_from(deck).map_err(|_| LoadError::NoSuchDeck)?;
        sink.send(Command::LoadStems {
            deck: deck_number,
            set,
        })
        .map_err(|error| LoadError::Stems(error.to_string()))
    }

    /// Stems after a track loaded: its cached stems when the cache has them (and the auto-load
    /// preference is on), else live stems ([`Self::start_live`]). A cached track never separates
    /// live. Any problem is kept as the deck's status note; the track stays loaded.
    fn auto_load_stems(
        &mut self,
        engine: &DjEngine,
        library: &Library,
        deck: usize,
        track: &TrackRecord,
    ) {
        let Some(dir) = self.cached_stems(library, track.id) else {
            self.start_live(engine, deck, Path::new(&track.path));
            return;
        };
        if !self.stem_auto_load {
            return;
        }
        if engine.deck(deck).is_playing() {
            self.slots[deck].stem_note = Some(LoadError::StemsWhilePlaying.to_string());
            return;
        }
        if let Err(error) = self.start_stems(engine, deck, &dir) {
            self.slots[deck].stem_note = Some(format!("{error}; playing the plain track"));
        }
    }

    /// Loads a library track by id into `deck`. See [`Self::load_track`] for `force`.
    pub fn load(
        &mut self,
        engine: &DjEngine,
        services: &mut LibraryServices,
        deck: usize,
        track_id: i64,
        force: bool,
    ) -> Result<(), LoadError> {
        let track = services
            .library()
            .tracks()
            .find_by_id(track_id)?
            .ok_or(LoadError::UnknownTrack(track_id))?;
        self.load_track(engine, services, deck, &track, force)
    }

    /// Loads a track into `deck`. A missing file or an undecodable one fails without touching the
    /// deck. A track without cached analysis is queued with priority; the deck is loaded and
    /// playable either way.
    ///
    /// A playing deck refuses the load ("deck is playing") unless `force` is set, since loading
    /// stops it. The deck's grid is cleared before the file changes, so a synced deck never runs
    /// the old grid over the new audio; if the file then fails to decode, the old grid comes back.
    pub fn load_track(
        &mut self,
        engine: &DjEngine,
        services: &mut LibraryServices,
        deck: usize,
        track: &TrackRecord,
        force: bool,
    ) -> Result<(), LoadError> {
        if deck >= self.slots.len() {
            return Err(LoadError::NoSuchDeck);
        }
        if !force && engine.deck(deck).is_playing() {
            return Err(LoadError::DeckPlaying);
        }
        let path = Path::new(&track.path);
        if !path.is_file() {
            return Err(LoadError::FileMissing);
        }
        // Hotcue edits since the last pump belong to the outgoing track. Write them before the
        // deck's bank is cleared by the load.
        self.save_cue_edits(engine, services.library(), deck);
        let previous = std::mem::take(&mut self.slots[deck].timing);
        engine.set_grid(deck, None);
        if engine.deck(deck).load(path).is_err() {
            previous.give_to(engine, deck);
            self.slots[deck].timing = previous;
            return Err(LoadError::Decode {
                file: file_name(path),
            });
        }
        // The deck closed the old track's live window; the worker stops serving it too.
        self.release_live(deck);
        // Cues still waiting to move off an old grid (analysis finished while the app closed) do now.
        if let Err(error) = services.follow_old_grid(track.id) {
            eprintln!("library: could not move cues to the new beat grid: {error}");
        }
        let saved = restore_cues(engine, services.library(), deck, track.id);
        self.cues.bind(deck, track.id, saved);
        self.plays[deck].reset(Some(track.id));
        let found = services.analysis_for(track);
        let phrase = services.phrase_for(track);
        let structure = services.structure_for(track);
        let slot = &mut self.slots[deck];
        slot.track = Some(track.clone());
        slot.awaiting_analysis = !found.analysed;
        slot.stem_note = None;
        apply(engine, slot, deck, track, &found, phrase, structure);
        apply_auto_gain(engine, deck, track, services.auto_gain());
        self.sync_watched(services);
        self.auto_load_stems(engine, services.library(), deck, track);
        // An outdated structure still serves automix, so the deck does not wait for the new one.
        if !found.analysed
            || services.structure_outdated(track)
            || services.vocal_activity_outdated(track)
        {
            services.analyse(track.id, true)?;
        }
        Ok(())
    }

    /// Loads the audio file at `path` into `deck`. A file the library already holds (matched by
    /// its path) loads as that track, with its analysis, cues and play history. Any other file
    /// loads plainly: the deck plays it, with no metadata, grid, waveform or cues, and the old
    /// track's cue edits are still saved first. `force` and the failure cases are as in
    /// [`Self::load_track`].
    pub fn load_path(
        &mut self,
        engine: &DjEngine,
        services: &mut LibraryServices,
        deck: usize,
        path: &Path,
        force: bool,
    ) -> Result<(), LoadError> {
        if deck >= self.slots.len() {
            return Err(LoadError::NoSuchDeck);
        }
        if !force && engine.deck(deck).is_playing() {
            return Err(LoadError::DeckPlaying);
        }
        if !path.is_file() {
            return Err(LoadError::FileMissing);
        }
        let known = services
            .library()
            .tracks()
            .find_by_path(&path.to_string_lossy())?;
        match known {
            Some(track) => self.load_track(engine, services, deck, &track, force),
            None => self.load_plain(engine, services, deck, path),
        }
    }

    /// Loads the audio file at `path` into `deck` as a library track: a file the library does not
    /// hold yet is added first, so it is analysed (grid, waveform, key) like any other and keeps
    /// its cues. `force` and the failure cases are as in [`Self::load_track`]; a file the library
    /// cannot read fails with [`LoadError::Library`] and leaves the deck alone.
    pub fn load_file(
        &mut self,
        engine: &DjEngine,
        services: &mut LibraryServices,
        deck: usize,
        path: &Path,
        force: bool,
    ) -> Result<(), LoadError> {
        if deck >= self.slots.len() {
            return Err(LoadError::NoSuchDeck);
        }
        if !force && engine.deck(deck).is_playing() {
            return Err(LoadError::DeckPlaying);
        }
        if !path.is_file() {
            return Err(LoadError::FileMissing);
        }
        let readers = MetadataReaderRegistry::with_defaults();
        let (stored, artwork_changed) =
            match Ingestor::new(services.library(), &readers).ingest_one_with_artwork(path) {
                Ok(result) => result,
                // A new file cannot be added while an import writes; nothing is wrong with the file.
                Err(_) if services.writes_held() => return Err(LibraryError::Busy.into()),
                Err(error) => return Err(error.into()),
            };
        if let Some(track_id) = artwork_changed {
            services.note_artwork_changed(track_id);
        }
        self.load_path(engine, services, deck, &stored, force)
    }

    /// Loads a file that is not in the library: the deck gets the audio and nothing else.
    fn load_plain(
        &mut self,
        engine: &DjEngine,
        services: &LibraryServices,
        deck: usize,
        path: &Path,
    ) -> Result<(), LoadError> {
        self.save_cue_edits(engine, services.library(), deck);
        let previous = std::mem::take(&mut self.slots[deck].timing);
        engine.set_grid(deck, None);
        if engine.deck(deck).load(path).is_err() {
            previous.give_to(engine, deck);
            self.slots[deck].timing = previous;
            return Err(LoadError::Decode {
                file: file_name(path),
            });
        }
        self.release_live(deck);
        self.cues.unbind(deck);
        self.plays[deck].reset(None);
        self.slots[deck] = Slot::default();
        self.sync_watched(services);
        self.start_live(engine, deck, path);
        Ok(())
    }

    /// Applies analysis completions delivered since the last call, then does the control-side
    /// bookkeeping for playback: plays, and cue edits to write back.
    pub fn pump(&mut self, engine: &DjEngine, services: &LibraryServices) {
        loop {
            match self.events.try_recv() {
                Ok(LibraryEvent::PrepEntryChanged(entry)) => {
                    self.on_prep_entry(engine, services, &entry);
                }
                Ok(LibraryEvent::LibraryChanged) => {}
                Ok(LibraryEvent::CuesMoved(track_id)) => {
                    self.reload_cues(engine, services, track_id);
                }
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
            }
        }
        self.sync_watched(services);
        self.poll_waveform(services);
        self.release_stopped_live(engine);
        self.retry_live(engine);
        let now = Instant::now();
        let elapsed = self
            .last_pump
            .map_or(Duration::ZERO, |last| now.duration_since(last));
        self.last_pump = Some(now);
        // While an import writes, no database write may happen, but playing time still counts:
        // plays that cross the threshold are kept back, and cue edits stay on the deck (the
        // saver's baseline is untouched, so it finds them once writes are free again).
        if services.writes_held() {
            self.count_plays(engine, elapsed);
            return;
        }
        self.persist_grid_edits(engine, services);
        if let Err(error) = self.cues.save_parked(services.library()) {
            eprintln!("library: could not save cues: {error}");
        }
        self.flush_plays(services.library());
        self.observe_playback(engine, services.library(), elapsed);
    }

    /// Credits playing time for one tick without writing: a play that crosses the threshold is
    /// remembered in [`Self::pending_plays`] for the first pump that may write again.
    fn count_plays(&mut self, engine: &DjEngine, elapsed: Duration) {
        for deck in 0..self.slots.len() {
            let Some(snapshot) = engine.deck_snapshot(deck) else {
                continue;
            };
            if let Some(track_id) = self.plays[deck].observe(&snapshot, elapsed) {
                self.pending_plays
                    .push((track_id, u8::try_from(deck).ok(), now_ms()));
            }
        }
    }

    /// Writes the plays kept back while the library was busy. A busy library keeps them for the
    /// next pump; any other failure is reported and the play dropped, as with parked cues.
    fn flush_plays(&mut self, library: &Library) {
        let mut kept = Vec::new();
        for (track_id, deck, played_ms) in std::mem::take(&mut self.pending_plays) {
            match library.tracks().record_play(track_id, deck, played_ms) {
                Ok(()) => {}
                Err(LibraryError::Busy) => kept.push((track_id, deck, played_ms)),
                Err(error) => {
                    eprintln!("library: could not record a play of track {track_id}: {error}")
                }
            }
        }
        self.pending_plays = kept;
    }

    /// One control tick of playback bookkeeping. `elapsed` is the wall time since the previous
    /// tick. Each deck that has played its loaded track for 30 s gets one play recorded, and each
    /// deck's cue edits are written to its track. [`Self::pump`] calls this; it is public so a
    /// host with its own clock, and the tests, can drive it.
    pub fn observe_playback(&mut self, engine: &DjEngine, library: &Library, elapsed: Duration) {
        for deck in 0..self.slots.len() {
            let Some(snapshot) = engine.deck_snapshot(deck) else {
                continue;
            };
            if let Some(track_id) = self.plays[deck].observe(&snapshot, elapsed) {
                let deck_number = u8::try_from(deck).ok();
                match library
                    .tracks()
                    .record_play(track_id, deck_number, now_ms())
                {
                    Ok(()) => {}
                    // The tracker has fired, so keep the play for the next pump or it is lost.
                    Err(LibraryError::Busy) => {
                        self.pending_plays.push((track_id, deck_number, now_ms()));
                    }
                    Err(error) => {
                        eprintln!("library: could not record a play of track {track_id}: {error}");
                    }
                }
            }
            if let Err(error) =
                self.cues
                    .save_changes(deck, DeckCues::from_snapshot(&snapshot), library)
            {
                eprintln!("library: could not save cues: {error}");
            }
        }
    }

    /// Writes the deck's cue edits to the track it holds (before the deck's cues change).
    fn save_cue_edits(&mut self, engine: &DjEngine, library: &Library, deck: usize) {
        let cues = deck_cues_of(engine, deck);
        match self.cues.save_changes(deck, cues, library) {
            Ok(_) => {}
            Err(LibraryError::Busy) => self.cues.park(deck, cues),
            Err(error) => eprintln!("library: could not save cues: {error}"),
        }
    }

    /// The library moved the cues of `track_id`: decks holding it take the new positions.
    fn reload_cues(&mut self, engine: &DjEngine, services: &LibraryServices, track_id: i64) {
        for deck in 0..self.slots.len() {
            if self.slots[deck]
                .track
                .as_ref()
                .is_none_or(|t| t.id != track_id)
            {
                continue;
            }
            // Pad edits since the last pump are newer than the move, so they are written first.
            self.save_cue_edits(engine, services.library(), deck);
            let saved = restore_cues(engine, services.library(), deck, track_id);
            self.cues.bind(deck, track_id, saved);
        }
    }

    fn on_prep_entry(&mut self, engine: &DjEngine, services: &LibraryServices, entry: &PrepEntry) {
        for deck in 0..self.slots.len() {
            let track = self.slots[deck].track.as_ref();
            if track.is_none_or(|t| t.id != entry.track_id) {
                continue;
            }
            match entry.status {
                PrepStatus::Done => {
                    if self.slots[deck].awaiting_analysis {
                        self.refresh_from_library(engine, services, deck);
                    } else {
                        self.refresh_phrase(engine, services, deck);
                    }
                }
                PrepStatus::Failed | PrepStatus::Cancelled => {
                    // A preserved complete waveform keeps whether a successful retry must refresh
                    // metadata and grid; only a cleared pending/partial display stops awaiting.
                    if self.slots[deck].waveform.fail() {
                        self.slots[deck].awaiting_analysis = false;
                    }
                }
                PrepStatus::Queued | PrepStatus::Running => {
                    // A structure-only renewal keeps its complete waveform and grid; a track still
                    // waiting for stats or retried after a failure pends again and remembers that
                    // its Done refresh must read the library.
                    if self.slots[deck].waveform.progress.state != WaveformState::Complete {
                        self.slots[deck].awaiting_analysis = true;
                        self.slots[deck].waveform.requeued();
                    }
                }
            }
        }
    }

    /// Tells the prep queue which tracks a deck is showing, so only their jobs publish partial
    /// waveform snapshots while background library analysis stays cheap.
    fn sync_watched(&self, services: &LibraryServices) {
        services.prep_queue().set_watched_tracks(
            self.slots
                .iter()
                .filter_map(|slot| slot.track.as_ref().map(|track| track.id)),
        );
    }

    /// Reads the running analysis job's latest partial waveform for each deck whose track is in
    /// analysis. The control thread polls this; the worker only swaps one bounded snapshot, so no
    /// work ever waits on the audio thread or blocks the UI.
    fn poll_waveform(&mut self, services: &LibraryServices) {
        for slot in &mut self.slots {
            let Some(track_id) = slot.track.as_ref().map(|t| t.id) else {
                continue;
            };
            let Some(job) = services.prep_queue().running_job(track_id) else {
                continue;
            };
            slot.waveform.begin_job(job.attempt());
            if let Some(partial) = job.partial_waveform() {
                slot.waveform.accept_partial(&partial);
            }
        }
    }

    /// A renewed analysis changes the phrase, the cached sections and the vocal activity. The grid
    /// stays as it is, because setting it again would make sync choose the tempo multiple of a
    /// playing deck anew.
    fn refresh_phrase(&mut self, engine: &DjEngine, services: &LibraryServices, deck: usize) {
        let slot = &mut self.slots[deck];
        let track = slot.track.as_ref();
        let phrase = track.and_then(|t| services.phrase_for(t));
        let structure = track.and_then(|t| services.structure_for(t));
        let vocal_activity = track
            .and_then(|t| services.vocal_activity_for(t))
            .map(Arc::new);
        slot.vocal_activity = vocal_activity;
        if slot.timing.phrase != phrase {
            slot.timing.phrase = phrase;
            engine.set_phrase(deck, phrase);
        }
        replace_structure(slot, structure);
    }

    /// Re-reads the row (analysis wrote bpm and key back) and the cache, then updates the deck.
    fn refresh_from_library(&mut self, engine: &DjEngine, services: &LibraryServices, deck: usize) {
        let Some(id) = self.slots[deck].track.as_ref().map(|t| t.id) else {
            return;
        };
        let Ok(Some(fresh)) = services.library().tracks().find_by_id(id) else {
            return;
        };
        let found = services.analysis_for(&fresh);
        let phrase = services.phrase_for(&fresh);
        let structure = services.structure_for(&fresh);
        let slot = &mut self.slots[deck];
        slot.awaiting_analysis = !found.analysed;
        apply(engine, slot, deck, &fresh, &found, phrase, structure);
        slot.track = Some(fresh.clone());
        apply_auto_gain(engine, deck, &fresh, services.auto_gain());
    }

    /// The track last loaded into `deck`.
    pub fn loaded_track(&self, deck: usize) -> Option<&TrackRecord> {
        self.slots.get(deck)?.track.as_ref()
    }

    /// The cached or in-progress waveform of the track in `deck`, once there is one.
    pub fn waveform(&self, deck: usize) -> Option<&Arc<WaveformData>> {
        self.slots.get(deck)?.waveform.waveform.as_ref()
    }

    /// The waveform progress state of the track in `deck` (none, pending, partial, complete or
    /// failed), with coverage and snapshot order.
    pub fn waveform_progress(&self, deck: usize) -> WaveformProgress {
        self.slots
            .get(deck)
            .map(|slot| slot.waveform.progress)
            .unwrap_or_default()
    }

    /// The cached vocal-activity regions of the track in `deck`, for cues, Automix and overlays.
    pub fn vocal_activity(&self, deck: usize) -> Option<&Arc<VocalActivityResult>> {
        self.slots.get(deck)?.vocal_activity.as_ref()
    }

    /// The cached structure of the track in `deck`, once it is known.
    pub fn structure(&self, deck: usize) -> Option<&Arc<StructureResult>> {
        self.slots.get(deck)?.structure.as_ref()
    }

    /// Confidence of the analysed beat grid on `deck`, when it came from analysis.
    pub fn grid_confidence(&self, deck: usize) -> Option<f64> {
        self.slots.get(deck)?.grid_confidence
    }

    /// Saves a grid correction made on the engine as the track's own library grid. The engine
    /// swaps a new immutable grid on an edit, so a pointer change here is a user correction; the
    /// library grid then wins over analysis on every later load.
    fn persist_grid_edits(&mut self, engine: &DjEngine, services: &LibraryServices) {
        for deck in 0..self.slots.len() {
            let Some(track) = self.slots[deck].track.clone() else {
                continue;
            };
            let current = engine.deck_control(deck).grid();
            let unchanged = match (&self.slots[deck].timing.grid, &current) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            };
            if unchanged {
                continue;
            }
            let Some(grid) = current else {
                continue;
            };
            let Some(model) = grid_model_from_engine(grid.as_ref()) else {
                continue;
            };
            let mut updated = track;
            updated.beat_grid = Some(model);
            if let Err(error) = services.library().tracks().set_colour_and_grid(
                updated.id,
                updated.colour_argb,
                updated.beat_grid.as_ref(),
            ) {
                eprintln!("library: could not save beat grid: {error}");
                continue;
            }
            updated.bpm = Some(grid.bpm());
            let phrase = services.phrase_for(&updated);
            self.slots[deck].track = Some(updated);
            self.slots[deck].timing.grid = Some(Arc::clone(&grid));
            self.slots[deck].timing.phrase = phrase;
            self.slots[deck].grid_confidence = None;
            engine.set_phrase(deck, phrase);
        }
    }

    /// Header metadata for `deck`; empty when nothing is loaded.
    pub fn track_info(&self, deck: usize) -> TrackInfo {
        self.loaded_track(deck)
            .map(|t| TrackInfo {
                title: t.title.clone(),
                artist: t.artist.clone(),
                key: t.key.clone(),
                camelot: t.camelot.clone(),
                bpm: t.bpm.unwrap_or(0.0),
            })
            .unwrap_or_default()
    }

    /// Where a double-click should load: an empty idle deck, else any idle deck, else deck 0.
    pub fn suggested_deck(&self, engine: &DjEngine) -> usize {
        let mut idle = None;
        for (deck, slot) in self.slots.iter().enumerate() {
            if engine.deck(deck).is_playing() {
                continue;
            }
            if slot.track.is_none() {
                return deck;
            }
            idle.get_or_insert(deck);
        }
        idle.unwrap_or(0)
    }

    /// The track playing now (the first playing deck), else the first loaded deck with a key.
    fn reference_track(&self, engine: &DjEngine) -> Option<&TrackRecord> {
        let mut first_loaded = None;
        for (deck, slot) in self.slots.iter().enumerate() {
            let Some(track) = slot.track.as_ref() else {
                continue;
            };
            if track.camelot.is_empty() {
                continue;
            }
            if engine.deck(deck).is_playing() {
                return Some(track);
            }
            first_loaded.get_or_insert(track);
        }
        first_loaded
    }

    /// Camelot code of the track playing now (the first playing deck), else of the first loaded
    /// deck; empty when neither has a key.
    pub fn reference_camelot(&self, engine: &DjEngine) -> String {
        self.reference_track(engine)
            .map(|t| t.camelot.clone())
            .unwrap_or_default()
    }

    /// Analysed tempo of the same track [`Self::reference_camelot`] reads.
    pub fn reference_bpm(&self, engine: &DjEngine) -> Option<f64> {
        self.reference_track(engine).and_then(|t| t.bpm)
    }
}

/// Marks a stem cache entry as used now, for the LRU order.
fn touch_stem_entry(dir: &Path) {
    om_stems::StemCache::touch_entry(dir);
}

/// Sets the deck's grid and per-deck metadata from an analysis result. An absent grid or waveform
/// clears the old one, so a track with no analysis never shows the previous track's data.
fn apply(
    engine: &DjEngine,
    slot: &mut Slot,
    deck: usize,
    track: &TrackRecord,
    found: &TrackAnalysis,
    phrase: Option<PhraseGrid>,
    structure: Option<StructureResult>,
) {
    slot.grid_confidence = found.grid_confidence;
    slot.timing = Timing {
        grid: found.grid.clone(),
        phrase,
    };
    slot.timing.give_to(engine, deck);
    let awaiting = slot.awaiting_analysis;
    slot.waveform.show_analysis(
        found.waveform.as_ref(),
        found.waveform_cached,
        found.analysed,
        awaiting,
    );
    slot.vocal_activity = found.vocal_activity.clone();
    replace_structure(slot, structure);
    slot.track = Some(track.clone());
}

/// Applies a track's measured loudness as its deck channel trim when auto gain is on. The pure
/// trim helper caps the gain at the true-peak ceiling.
fn apply_auto_gain(engine: &DjEngine, deck: usize, track: &TrackRecord, enabled: bool) {
    if !enabled {
        return;
    }
    let Some(ratio) = track
        .loudness_lufs
        .zip(track.true_peak_dbtp)
        .and_then(|(lufs, peak)| om_analysis::auto_gain_linear(lufs, peak))
    else {
        return;
    };
    engine.mixer().set_trim(deck, ratio as f32);
}

/// Builds the library grid model for an edited engine grid so it can be stored and win over
/// analysis. Edits are constant-tempo first-step corrections.
fn grid_model_from_engine(grid: &dyn BeatGrid) -> Option<BeatGridModel> {
    let bpm = grid.bpm();
    let rate = grid.source_sample_rate();
    let beats = grid.beats_per_bar();
    if !(bpm.is_finite() && bpm > 0.0 && rate.is_finite() && rate > 0.0 && beats > 0) {
        return None;
    }
    let mut model = BeatGridModel::constant(bpm, rate, grid.frame_at_beat(0.0) as f64, beats);
    model.set_manual(true);
    model.is_valid().then_some(model)
}

/// Keeps the existing `Arc` when a prep refresh reads the same structure again, so the deck's
/// generation (which compares the address) does not move for identical content.
fn replace_structure(slot: &mut Slot, structure: Option<StructureResult>) {
    let unchanged = match (&slot.structure, &structure) {
        (None, None) => true,
        (Some(old), Some(new)) => old.as_ref() == new,
        _ => false,
    };
    if !unchanged {
        slot.structure = structure.map(Arc::new);
    }
}

/// The deck's cues as the engine reports them; empty when the deck is unknown.
fn deck_cues_of(engine: &DjEngine, deck: usize) -> DeckCues {
    engine
        .deck_snapshot(deck)
        .map_or(DeckCues::default(), |s| DeckCues::from_snapshot(&s))
}

/// Puts the track's saved cues into the deck and returns what results. Hotcue slots outside the
/// bank are skipped. An unreadable cue table loads the track without cues.
fn restore_cues(engine: &DjEngine, library: &Library, deck: usize, track_id: i64) -> DeckCues {
    let saved = library.cues().cues(track_id).unwrap_or_else(|error| {
        eprintln!("library: could not read the saved cues: {error}");
        Vec::new()
    });
    for cue in saved {
        if cue.slot == MAIN_CUE_SLOT {
            if cue.position_frames >= 0 {
                engine.deck(deck).set_main_cue(cue.position_frames);
            }
            continue;
        }
        let Ok(index) = usize::try_from(cue.slot) else {
            continue;
        };
        if index < HOTCUES_PER_DECK as usize && cue.position_frames >= 0 {
            engine.deck(deck).set_hotcue(index, cue.position_frames);
        }
    }
    deck_cues_of(engine, deck)
}

/// Wall-clock time as Unix milliseconds, for the play history.
fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use om_analysis::Section;

    fn structure(label: &str) -> StructureResult {
        StructureResult {
            sections: vec![Section {
                start_seconds: 0.0,
                end_seconds: 4.0,
                energy: 0.5,
                label: label.to_owned(),
            }],
            ..StructureResult::default()
        }
    }

    #[test]
    fn an_unchanged_structure_keeps_the_same_arc_and_a_changed_one_replaces_it() {
        let mut slot = Slot::default();
        replace_structure(&mut slot, Some(structure("intro")));
        let first = Arc::as_ptr(slot.structure.as_ref().unwrap());
        replace_structure(&mut slot, Some(structure("intro")));
        assert_eq!(
            Arc::as_ptr(slot.structure.as_ref().unwrap()),
            first,
            "identical content does not bump the deck generation"
        );
        replace_structure(&mut slot, Some(structure("main")));
        assert_ne!(
            Arc::as_ptr(slot.structure.as_ref().unwrap()),
            first,
            "changed content replaces the structure"
        );
        let changed_arc = slot.structure.clone().expect("structure");
        let changed = Arc::as_ptr(&changed_arc);
        replace_structure(&mut slot, None);
        assert!(slot.structure.is_none());
        replace_structure(&mut slot, None);
        assert!(slot.structure.is_none(), "none stays none");
        replace_structure(&mut slot, Some(structure("main")));
        assert_ne!(
            Arc::as_ptr(slot.structure.as_ref().unwrap()),
            changed,
            "a structure after none is a new allocation"
        );
        drop(changed_arc);
    }
}
