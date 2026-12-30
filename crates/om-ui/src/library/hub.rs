//! Library glue for the window, with no window types: the shared services and track loader, and the
//! browser's actions as plain calls. The window's events, the deck drop target and the `--smoke`
//! check all go through [`LibraryPanel`], so the behaviour is testable without a window.
//!
//! The services and the loader sit in one [`SharedHub`] that the browser's load handler reaches.
//! The browser itself is a separate field, so nothing borrows the hub while the browser runs.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use crate::library::{
    columns, describe_track_drag, parse_track_drag, LibraryBrowser, LibraryServices, LoadError,
    MixLevel, SearchFeed, TrackLoader, STEMS_COLUMN,
};
use crate::settings::{SettingsError, SettingsResult};
use crate::sidebar::{SidebarKind, SidebarNode};
use crate::stems::{ClearTask, ModelState, StemHost, StemJob, StemQueue};
use crate::widgets::deck::TrackInfo;
use om_analysis::WaveformData;
use om_core::jobs::{JobHandle, JobStatus};
use om_engine::DjEngine;
use om_library::{HistoryRevision, LibraryError, PlayedTrack, PrepStatus, TrackRecord};

/// Auto-prepare: the tracks whose analysis finished this tick are queued for stems when the
/// preference is on (see `StemQueue::on_analysed`). Failures are logged, not shown.
fn run_auto_prepare(analysed: Vec<i64>, hub: &mut LibraryHub) {
    if let Some(host) = hub.stem_host.as_deref_mut() {
        for track_id in analysed {
            if let Err(error) =
                hub.stems
                    .on_analysed(host, hub.services.library(), track_id, PrepStatus::Done)
            {
                eprintln!("openmixer: stems: {error}");
            }
        }
    }
}

/// A finished stem job may have cached a vocal stem: queue only the stale `vocal-activity`
/// analyser for that track now instead of waiting for the next load or Analyze.
fn run_finished_stem_refreshes(hub: &mut LibraryHub) {
    let finished = hub.stems.take_finished_for_refresh();
    for (track_id, status) in finished {
        if status != JobStatus::Done {
            continue;
        }
        if let Err(error) = hub.services.refresh_vocal_activity(track_id) {
            eprintln!("openmixer: vocal activity refresh for track {track_id}: {error}");
        }
    }
}

/// The services and the loader, shared by the browser's handler and the window. The stems host
/// is set by the app once the stems are attached (`None` before, or without a library file).
pub struct LibraryHub {
    pub services: LibraryServices,
    pub loader: TrackLoader,
    pub stems: StemQueue,
    pub stem_host: Option<Box<dyn StemHost>>,
    /// The browser's search text, published for the automix queue's current-search source.
    pub search_feed: SearchFeed,
}

pub type SharedHub = Rc<RefCell<LibraryHub>>;

/// The stems page's view of the stems host in the hub, so the page and the browser act on the same
/// host. Without a host every action says the stems are not available.
pub struct HubStems(pub SharedHub);

impl StemHost for HubStems {
    fn model_state(&self) -> ModelState {
        self.0.borrow().stem_host.as_deref().map_or_else(
            || ModelState::NotInstalled("the library is not available".into()),
            |host| host.model_state(),
        )
    }

    fn licence(&self) -> Option<(String, String)> {
        self.0
            .borrow()
            .stem_host
            .as_deref()
            .and_then(|h| h.licence())
    }

    fn accept_and_download(&mut self) -> SettingsResult<()> {
        match self.0.borrow_mut().stem_host.as_deref_mut() {
            Some(host) => host.accept_and_download(),
            None => Err(SettingsError::StemsUnavailable),
        }
    }

    fn cancel_download(&mut self) {
        if let Some(host) = self.0.borrow_mut().stem_host.as_deref_mut() {
            host.cancel_download();
        }
    }

    fn separator(&self) -> (String, i32) {
        self.0
            .borrow()
            .stem_host
            .as_deref()
            .map_or_else(|| ("none".to_owned(), 0), |h| h.separator())
    }

    fn cache_bytes(&self) -> u64 {
        self.0
            .borrow()
            .stem_host
            .as_deref()
            .map_or(0, |h| h.cache_bytes())
    }

    fn clear_cache(&mut self) -> SettingsResult<usize> {
        self.clear_cache_task()?()
    }

    fn clear_cache_task(&mut self) -> SettingsResult<ClearTask> {
        // Why: clearing deletes files first and waits on the library after, so while an import
        // writes it must refuse at once instead of deleting the cache and then stalling.
        if self.0.borrow().services.writes_held() {
            return Err(LibraryError::Busy.into());
        }
        match self.0.borrow_mut().stem_host.as_deref_mut() {
            Some(host) => host.clear_cache_task(),
            None => Ok(Box::new(|| Ok(0))),
        }
    }

    fn set_max_cache_bytes(&mut self, bytes: u64) {
        if let Some(host) = self.0.borrow_mut().stem_host.as_deref_mut() {
            host.set_max_cache_bytes(bytes);
        }
    }

    fn auto_prepare(&self) -> bool {
        self.0
            .borrow()
            .stem_host
            .as_deref()
            .is_some_and(|h| h.auto_prepare())
    }

    fn set_auto_prepare(&mut self, on: bool) {
        if let Some(host) = self.0.borrow_mut().stem_host.as_deref_mut() {
            host.set_auto_prepare(on);
        }
    }

    fn submit(&mut self, job: StemJob) -> SettingsResult<JobHandle> {
        match self.0.borrow_mut().stem_host.as_deref_mut() {
            Some(host) => host.submit(job),
            None => Err(SettingsError::StemsUnavailable),
        }
    }
}

impl LibraryHub {
    /// Wraps the services with a loader for `num_decks` decks.
    pub fn shared(mut services: LibraryServices, num_decks: usize) -> SharedHub {
        let loader = TrackLoader::new(&mut services, num_decks);
        Self::from_parts(services, loader)
    }

    /// Wraps services and a loader that already hold decks (the demo loads two before the window
    /// opens).
    pub fn from_parts(services: LibraryServices, loader: TrackLoader) -> SharedHub {
        let stems = StemQueue::new(crate::stems::watermark_of(services.library()));
        Rc::new(RefCell::new(Self {
            services,
            loader,
            stems,
            search_feed: SearchFeed::default(),
            stem_host: None,
        }))
    }
}

/// What the table shows for one row.
#[derive(Debug, Clone, PartialEq)]
pub struct RowView {
    /// Position in the table.
    pub row: usize,
    pub track_id: i64,
    /// One string per column of [`columns`], in order.
    pub cells: Vec<String>,
    /// Harmonically compatible with the reference key (the Camelot tint).
    pub compatible: bool,
    /// How strongly the row stands out: key and tempo both fit, key only, or neither.
    pub mix: MixLevel,
    pub selected: bool,
    /// The deck this track is loaded into, if any (the row takes that deck's letter and edge).
    pub on_deck: Option<usize>,
    /// Why the track would not load, in words, when its last load failed on the file.
    pub error: Option<&'static str>,
    /// Imported track colour as opaque ARGB (0xFF...); 0 = none.
    pub colour_argb: u32,
    /// Its file is gone: the row can be located at a new path or removed.
    pub missing: bool,
    /// Drag payload for the row (the library track id).
    pub drag: String,
}

/// One sidebar line: the node and how deep it sits.
#[derive(Debug, Clone, PartialEq)]
pub struct SidebarLine {
    pub depth: usize,
    pub node: SidebarNode,
    pub selected: bool,
}

/// What a key press did to the browser.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyOutcome {
    /// Not a key the browser uses.
    Ignored,
    /// `/`: the window should put the keyboard in the search box.
    Search,
    /// The selection moved.
    Moved,
    /// Enter: the selected row was activated (loaded into the suggested deck).
    Activated,
    /// `p`: stem preparation was started for the selection.
    Edited,
}

/// A playlist name being typed in the search box's place. The text is typed in the box (a text
/// input); the window copies it here as it changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NameEntry {
    /// `Some(id)` renames that playlist or folder; `None` names a new one.
    pub rename: Option<i64>,
    /// A folder (new at the top level, or the one renamed) instead of a playlist.
    pub folder: bool,
    pub text: String,
}

impl NameEntry {
    /// What the box asks for while the name is typed (its placeholder).
    pub fn prompt(&self) -> &'static str {
        if self.rename.is_some() {
            if self.folder {
                "Rename folder"
            } else {
                "Rename playlist"
            }
        } else if self.folder {
            "New folder"
        } else {
            "New playlist"
        }
    }
}

/// One recent play as the history view reads it: the play row, its track, and the live deck state.
pub struct HistoryRow {
    pub play_id: i64,
    pub played_ms: i64,
    /// The deck the play was recorded on, when known.
    pub deck: Option<u8>,
    /// The deck the track is loaded on now, if any.
    pub on_deck: Option<usize>,
    /// Why the track would not load, in words, when its last load failed on the file.
    pub error: Option<&'static str>,
    pub track: TrackRecord,
}

/// One read of the history view: one page of rows, the total in the table, this page's offset,
/// the page size, and any read error instead of an empty history.
pub struct HistoryRead {
    pub rows: Vec<HistoryRow>,
    pub total: usize,
    /// Index of the first row in `rows` within the whole history.
    pub offset: usize,
    /// Rows in one page.
    pub limit: usize,
    pub error: Option<String>,
    /// Changes only when this cached view changes, so the wire DTO can be reused while unchanged.
    pub stamp: u64,
}

impl HistoryRead {
    fn empty(limit: usize) -> Self {
        Self {
            rows: Vec::new(),
            total: 0,
            offset: 0,
            limit,
            error: None,
            stamp: 0,
        }
    }
}

/// Key of the rendered history page: a change in the DB revision, page, or live markers refreshes
/// the cached rows; an unchanged key returns them without querying or cloning.
struct HistoryKey {
    revision: HistoryRevision,
    offset: usize,
    limit: usize,
    unplayable_rev: u64,
    decks: Vec<Option<i64>>,
}

/// How many plays one history page shows. Paging keeps the payload, DOM and serialization bounded
/// however many plays the history holds.
pub const HISTORY_PAGE_SIZE: usize = 100;

static NEXT_PANEL_ID: AtomicU64 = AtomicU64::new(1);

pub struct LibraryPanel {
    hub: SharedHub,
    engine: Arc<DjEngine>,
    pub browser: LibraryBrowser,
    /// A playlist name being typed in the search box's place.
    pub name_entry: Option<NameEntry>,
    /// Set when a stems action needs the model first: the window opens the Library settings page.
    licence_request: bool,
    /// Counts selection moves made by a controller, so the window can scroll to them.
    pub browsed: u64,
    /// Column and direction of the last header click (`true` = ascending).
    sort: Option<(i32, bool)>,
    shown_reference: String,
    /// Tracks whose last load failed on the file, with the reason in words.
    unplayable: Rc<RefCell<HashMap<i64, &'static str>>>,
    /// Bumped when an unplayable mark changes, so the history cache notices the live marker.
    unplayable_revision: Rc<Cell<u64>>,
    /// Offset of the history page shown (0 = newest).
    history_offset: usize,
    /// The cached history page, updated in place only when its key changes.
    history_read: HistoryRead,
    history_key: Option<HistoryKey>,
    history_stamp: u64,
    /// Distinguishes this panel from another opened on the same process for the wire DTO cache.
    instance: u64,
}

impl LibraryPanel {
    /// Builds the browser over the hub's services. Loads go through the hub's loader into the
    /// deck the browser suggests (an idle deck, else deck 0).
    pub fn new(hub: SharedHub, engine: Arc<DjEngine>) -> Self {
        let num_decks = engine.num_decks();
        let mut browser = {
            let mut h = hub.borrow_mut();
            LibraryBrowser::new(&mut h.services, num_decks)
        };
        browser.search_feed = Some(Arc::clone(&hub.borrow().search_feed));
        let load_hub = Rc::clone(&hub);
        let load_engine = Arc::clone(&engine);
        let unplayable: Rc<RefCell<HashMap<i64, &'static str>>> = Rc::default();
        let unplayable_revision = Rc::new(Cell::new(1u64));
        let marks = Rc::clone(&unplayable);
        let marks_revision = Rc::clone(&unplayable_revision);
        browser.on_load_requested = Some(Box::new(move |deck, track| {
            let mut h = load_hub.borrow_mut();
            let LibraryHub {
                services, loader, ..
            } = &mut *h;
            let result = loader.load_track(&load_engine, services, deck, track, false);
            match &result {
                Ok(()) => {
                    if marks.borrow_mut().remove(&track.id).is_some() {
                        bump(&marks_revision);
                    }
                }
                Err(error) => {
                    if let Some(reason) = error.row_reason() {
                        let previous = marks.borrow_mut().insert(track.id, reason);
                        if previous != Some(reason) {
                            bump(&marks_revision);
                        }
                    }
                }
            }
            result
        }));
        let suggest_hub = Rc::clone(&hub);
        let suggest_engine = Arc::clone(&engine);
        browser.default_deck = Some(Box::new(move || {
            suggest_hub.borrow().loader.suggested_deck(&suggest_engine)
        }));
        Self {
            hub,
            engine,
            browser,
            name_entry: None,
            licence_request: false,
            browsed: 0,
            sort: None,
            shown_reference: String::new(),
            unplayable,
            unplayable_revision,
            history_offset: 0,
            history_read: HistoryRead::empty(HISTORY_PAGE_SIZE),
            history_key: None,
            history_stamp: 0,
            instance: NEXT_PANEL_ID.fetch_add(1, Ordering::Relaxed),
        }
    }

    /// This panel's unique id, used to keep the wire DTO cache from crossing panels.
    pub fn instance_id(&self) -> u64 {
        self.instance
    }

    /// The browser's tick: pumps the services and the loader, applies what changed, and follows
    /// the reference key (the key of the playing or first loaded deck).
    pub fn tick(&mut self) {
        {
            let mut h = self.hub.borrow_mut();
            self.browser.flush_pending(&mut h.services);
            run_auto_prepare(self.browser.take_analysed(), &mut h);
            run_finished_stem_refreshes(&mut h);
            let LibraryHub {
                services, loader, ..
            } = &mut *h;
            loader.pump(&self.engine, services);
        }
        let (reference, bpm) = {
            let h = self.hub.borrow();
            (
                h.loader.reference_camelot(&self.engine),
                h.loader.reference_bpm(&self.engine),
            )
        };
        if reference != self.shown_reference {
            self.shown_reference.clone_from(&reference);
            self.browser.model.set_reference_camelot(&reference);
        }
        self.browser.model.set_reference_bpm(bpm);
    }

    /// Whether the history view is selected.
    pub fn is_history(&self) -> bool {
        self.browser.history_shown()
    }

    /// The selected track row, if one is.
    pub fn selected_track(&mut self) -> Option<TrackRecord> {
        self.browser
            .selected_row()
            .and_then(|row| self.browser.model.row_at(row as isize).cloned())
    }

    /// Reads the history view: one page of joined rows newest first, the total, page offset, or the
    /// library error that prevented reading. Nothing is queried, counted or cloned while the
    /// revision, page and live markers are unchanged; metadata updates and new plays change the
    /// revision and refresh the cached rows.
    pub fn history_read(&mut self) -> &HistoryRead {
        let limit = HISTORY_PAGE_SIZE;
        if !self.is_history() {
            self.reset_history_view();
            return &self.history_read;
        }
        let revision = {
            let h = self.hub.borrow();
            h.services.library().tracks().history_revision()
        };
        let revision = match revision {
            Ok(revision) => revision,
            Err(error) => {
                self.set_history_error(&error.to_string(), limit);
                return &self.history_read;
            }
        };
        let decks = self.deck_ids();
        let unplayable_rev = self.unplayable_revision.get();
        let page_same = self.history_key.as_ref().is_some_and(|key| {
            key.revision == revision && key.offset == self.history_offset && key.limit == limit
        });
        let markers_same = self
            .history_key
            .as_ref()
            .is_some_and(|key| key.unplayable_rev == unplayable_rev && key.decks == decks);
        if page_same && markers_same {
            return &self.history_read;
        }
        if page_same {
            self.update_history_markers(&decks);
            if let Some(key) = self.history_key.as_mut() {
                key.unplayable_rev = unplayable_rev;
                key.decks = decks;
            }
            let stamp = self.next_history_stamp();
            self.history_read.stamp = stamp;
            return &self.history_read;
        }
        let same_revision = self
            .history_key
            .as_ref()
            .is_some_and(|key| key.revision == revision);
        let total = if same_revision {
            self.history_read.total
        } else {
            let counted = {
                let h = self.hub.borrow();
                h.services.library().tracks().play_history_count()
            };
            match counted {
                Ok(total) => total,
                Err(error) => {
                    self.set_history_error(&error.to_string(), limit);
                    return &self.history_read;
                }
            }
        };
        let offset = clamp_history_offset(self.history_offset, total, limit);
        self.history_offset = offset;
        let plays = {
            let h = self.hub.borrow();
            h.services
                .library()
                .tracks()
                .recent_plays_with_tracks_page(limit, offset)
        };
        match plays {
            Ok(plays) => {
                let rows = self.build_history_rows(plays, &decks);
                let stamp = self.next_history_stamp();
                self.history_read = HistoryRead {
                    rows,
                    total,
                    offset,
                    limit,
                    error: None,
                    stamp,
                };
                self.history_key = Some(HistoryKey {
                    revision,
                    offset,
                    limit,
                    unplayable_rev,
                    decks,
                });
            }
            Err(error) => self.set_history_error(&error.to_string(), limit),
        }
        &self.history_read
    }

    fn deck_ids(&self) -> Vec<Option<i64>> {
        let h = self.hub.borrow();
        (0..self.engine.num_decks())
            .map(|deck| h.loader.loaded_track(deck).map(|track| track.id))
            .collect()
    }

    fn build_history_rows(
        &self,
        plays: Vec<PlayedTrack>,
        decks: &[Option<i64>],
    ) -> Vec<HistoryRow> {
        let unplayable = self.unplayable.borrow();
        plays
            .into_iter()
            .map(|played| HistoryRow {
                play_id: played.play.id,
                played_ms: played.play.played_ms,
                deck: played.play.deck,
                on_deck: decks.iter().position(|id| *id == Some(played.track.id)),
                error: unplayable.get(&played.track.id).copied(),
                track: played.track,
            })
            .collect()
    }

    fn update_history_markers(&mut self, decks: &[Option<i64>]) {
        let unplayable = self.unplayable.borrow();
        for row in &mut self.history_read.rows {
            row.on_deck = decks.iter().position(|id| *id == Some(row.track.id));
            row.error = unplayable.get(&row.track.id).copied();
        }
    }

    fn set_history_error(&mut self, message: &str, limit: usize) {
        let unchanged = self.history_key.is_none()
            && self.history_read.rows.is_empty()
            && self.history_read.offset == 0
            && self.history_read.limit == limit
            && self.history_read.total == 0
            && self.history_read.error.as_deref() == Some(message);
        if unchanged {
            return;
        }
        self.history_offset = 0;
        self.history_key = None;
        let stamp = self.next_history_stamp();
        self.history_read = HistoryRead {
            rows: Vec::new(),
            total: 0,
            offset: 0,
            limit,
            error: Some(message.to_owned()),
            stamp,
        };
    }

    fn next_history_stamp(&mut self) -> u64 {
        self.history_stamp = self.history_stamp.wrapping_add(1).max(1);
        self.history_stamp
    }

    /// Moves the history view to the next (older) page; returns whether it moved.
    pub fn load_more_history(&mut self) -> bool {
        if !self.is_history() || self.history_read.error.is_some() {
            return false;
        }
        let end = self.history_read.offset + self.history_read.rows.len();
        if end >= self.history_read.total {
            return false;
        }
        let next = self.history_read.offset + HISTORY_PAGE_SIZE;
        if next == self.history_offset {
            return false;
        }
        self.history_offset = next;
        true
    }

    /// Moves the history view to the previous (newer) page; returns whether it moved.
    pub fn newer_history(&mut self) -> bool {
        if self.history_offset == 0 {
            return false;
        }
        self.history_offset = self.history_offset.saturating_sub(HISTORY_PAGE_SIZE);
        true
    }

    /// Double-click, Enter or Load in the history view: loads that play's track into the suggested
    /// deck. A missing or unreadable track leaves a status error instead of being dropped.
    pub fn activate_history_track(&mut self, track_id: i64) -> Result<(), LoadError> {
        let deck = self.browser.default_deck.as_ref().map_or(0, |f| f());
        self.load_track_id(deck, track_id)
    }

    /// True while a playlist name is being typed in the search box's place.
    pub fn is_typing(&self) -> bool {
        self.name_entry.is_some()
    }

    /// The search box's text changed: the query runs on the next tick.
    pub fn set_query(&mut self, text: &str) {
        self.browser.type_search(text);
    }

    /// The search box's text changed and the front end is not waiting for Enter (it already
    /// debounces keystrokes): apply it now. Kept separately from [`Self::set_query`], which still
    /// coalesces on the tick for callers that want that.
    pub fn set_query_now(&mut self, text: &str) {
        let h = self.hub.borrow();
        self.browser.set_search_text(&h.services, text);
    }

    /// Enter in the search box: the query runs now.
    pub fn commit_query(&mut self) {
        let query = self.browser.search_text().to_owned();
        let h = self.hub.borrow();
        self.browser.set_search_text(&h.services, &query);
    }

    /// Escape in the search box: the query is dropped and the whole list shows.
    pub fn clear_query(&mut self) {
        let h = self.hub.borrow();
        self.browser.set_search_text(&h.services, "");
    }

    /// Starts naming a new playlist.
    pub fn begin_new_playlist(&mut self) {
        self.name_entry = Some(NameEntry {
            rename: None,
            folder: false,
            text: String::new(),
        });
    }

    /// Starts naming a new top-level folder; playlists are dragged into it afterwards.
    pub fn begin_new_folder(&mut self) {
        self.name_entry = Some(NameEntry {
            rename: None,
            folder: true,
            text: String::new(),
        });
    }

    /// A playlist dropped on a folder (`Some(id)`) or on the Playlists heading (`None`): it goes
    /// last in that folder. Refusals (into itself or a descendant) show in the status line.
    pub fn drop_playlist_on(&mut self, playlist_id: i64, folder: Option<i64>) -> bool {
        let mut h = self.hub.borrow_mut();
        self.browser
            .move_playlist(&mut h.services, playlist_id, folder, i32::MAX)
    }

    /// The track on table row `source_row` dropped on row `target_row`: reorders the open
    /// playlist (the dragged row, not just its track, so duplicates stay apart).
    pub fn drop_on_row(&mut self, source_row: usize, target_row: usize) -> bool {
        let mut h = self.hub.borrow_mut();
        self.browser
            .move_track_to_row(&mut h.services, source_row, target_row)
    }

    /// Starts renaming the selected folder, else the playlist shown; the status line says so when
    /// there is neither.
    pub fn begin_rename_playlist(&mut self) {
        let target = match self.browser.selected_folder() {
            Some(folder) => Some((folder.playlist_id, true, folder.label.clone())),
            None => self
                .browser
                .selected_playlist()
                .map(|id| (id, false, self.browser.selected_node().label.clone())),
        };
        match target {
            Some((id, folder, text)) => {
                self.name_entry = Some(NameEntry {
                    rename: Some(id),
                    folder,
                    text,
                });
            }
            None => {
                let mut h = self.hub.borrow_mut();
                self.browser.rename_selected_playlist(&mut h.services, "");
            }
        }
    }

    /// Deletes the playlist shown, on the second press (see the browser).
    pub fn delete_playlist(&mut self) {
        let mut h = self.hub.borrow_mut();
        self.browser.delete_selected_playlist(&mut h.services);
    }

    /// Takes the selected rows out of the playlist shown.
    pub fn remove_selected_from_playlist(&mut self) -> usize {
        let mut h = self.hub.borrow_mut();
        self.browser.remove_selected_from_playlist(&mut h.services)
    }

    /// Points a missing track at the file chosen for it; reports why when it cannot.
    pub fn locate_track(&mut self, track_id: i64, path: PathBuf) -> bool {
        let mut h = self.hub.borrow_mut();
        match h.services.locate_track(track_id, &path) {
            Ok(()) => {
                self.browser.refresh(&h.services);
                true
            }
            Err(error) => {
                self.browser
                    .set_status(format!("Couldn't locate the track: {error}"), true);
                false
            }
        }
    }

    /// Removes a missing track from the library; the file itself is never touched.
    pub fn remove_track(&mut self, track_id: i64) -> bool {
        let mut h = self.hub.borrow_mut();
        match h.services.remove_track(track_id) {
            Ok(()) => {
                self.browser.refresh(&h.services);
                true
            }
            Err(error) => {
                self.browser
                    .set_status(format!("Couldn't remove the track: {error}"), true);
                false
            }
        }
    }

    /// A drop on a sidebar playlist: adds the dragged track, or the whole selection when the
    /// dragged track is part of it. `None` when the drag was not a library track.
    pub fn drop_on_playlist(&mut self, playlist_id: i64, description: &str) -> Option<usize> {
        let id = parse_track_drag(description)?;
        let mut h = self.hub.borrow_mut();
        let selected: Vec<i64> = self
            .browser
            .selected_rows()
            .into_iter()
            .filter_map(|row| self.browser.model.row_at(row as isize).map(|t| t.id))
            .collect();
        let ids = if selected.contains(&id) {
            selected
        } else {
            vec![id]
        };
        Some(
            self.browser
                .add_tracks_to_playlist(&mut h.services, playlist_id, &ids),
        )
    }

    /// The name box's text changed.
    pub fn set_name_text(&mut self, text: &str) {
        if let Some(entry) = self.name_entry.as_mut() {
            text.clone_into(&mut entry.text);
        }
    }

    /// Enter in the name box: creates or renames. A refused name stays open so it can be fixed;
    /// the status line says why.
    pub fn submit_name(&mut self) -> KeyOutcome {
        let Some(entry) = self.name_entry.clone() else {
            return KeyOutcome::Ignored;
        };
        let mut h = self.hub.borrow_mut();
        let done = match entry.rename {
            Some(_) => self
                .browser
                .rename_selected_playlist(&mut h.services, &entry.text),
            None if entry.folder => self
                .browser
                .new_folder(&mut h.services, None, &entry.text)
                .is_some(),
            None => self
                .browser
                .create_playlist(&mut h.services, &entry.text)
                .is_some(),
        };
        if done {
            self.name_entry = None;
        }
        KeyOutcome::Edited
    }

    /// Escape in the name box.
    pub fn cancel_name(&mut self) {
        self.name_entry = None;
    }

    pub fn row_count(&self) -> usize {
        self.browser.model.num_rows()
    }

    /// The row at `row`, with its cells, tint and selection. `None` outside the list.
    pub fn row(&mut self, row: usize) -> Option<RowView> {
        let track: TrackRecord = self.browser.model.row_at(row as isize)?.clone();
        let stems = self.stems_label(track.id);
        let missing = self
            .hub
            .borrow()
            .services
            .library()
            .track_files()
            .is_missing(track.id)
            .unwrap_or(false);
        let cells = columns()
            .iter()
            .map(|c| {
                if c.id == STEMS_COLUMN {
                    stems.clone()
                } else {
                    self.browser.model.cell_text(row as isize, c.id)
                }
            })
            .collect();
        Some(RowView {
            row,
            track_id: track.id,
            cells,
            compatible: self.browser.model.is_compatible(&track),
            mix: self.browser.model.mix_level(&track),
            selected: self.browser.selected_rows().contains(&row),
            on_deck: (0..self.engine.num_decks())
                .find(|&deck| self.loaded_track_id(deck) == Some(track.id)),
            error: self.unplayable.borrow().get(&track.id).copied(),
            colour_argb: track.colour_argb,
            missing,
            drag: describe_track_drag(track.id),
        })
    }

    /// The sidebar, flattened depth-first, with the selected node marked.
    pub fn sidebar_lines(&self) -> Vec<SidebarLine> {
        fn walk(
            nodes: &[SidebarNode],
            depth: usize,
            selected: &SidebarNode,
            out: &mut Vec<SidebarLine>,
        ) {
            for node in nodes {
                let is_selected = node.kind == selected.kind
                    && node.playlist_id == selected.playlist_id
                    && node.path == selected.path;
                out.push(SidebarLine {
                    depth,
                    node: node.clone(),
                    selected: is_selected,
                });
                walk(&node.children, depth + 1, selected, out);
            }
        }
        let mut out = Vec::new();
        walk(
            self.browser.sidebar_nodes(),
            0,
            self.browser
                .selected_folder()
                .unwrap_or_else(|| self.browser.selected_node()),
            &mut out,
        );
        out
    }

    /// Selects a sidebar node. Groups are not selectable; returns whether the node was selected.
    pub fn select_sidebar(&mut self, node: &SidebarNode) -> bool {
        self.select_sidebar_kind(node.kind, node.playlist_id, &node.path)
    }

    /// Selects a sidebar node by its stable identity (kind, playlist/folder id, path), not by its
    /// position in the flattened tree, so a tree change between render and click cannot retarget it.
    pub fn select_sidebar_kind(&mut self, kind: SidebarKind, playlist_id: i64, path: &str) -> bool {
        let selected = {
            let h = self.hub.borrow();
            self.browser
                .select_sidebar(&h.services, kind, playlist_id, path)
        };
        if selected && kind != SidebarKind::History {
            self.reset_history_view();
        }
        selected
    }

    /// Clears the history page and cache so the next visit starts at the newest page.
    pub fn reset_history_view(&mut self) {
        self.history_offset = 0;
        self.history_key = None;
        self.history_read = HistoryRead::empty(HISTORY_PAGE_SIZE);
    }

    pub fn select_row(&mut self, row: usize) {
        self.browser.select_row(row);
    }

    /// Moves the selection `rows` down (negative is up), stopping at the ends; with nothing
    /// selected it takes the first row. False when the table is empty.
    pub fn move_selection(&mut self, rows: i64) -> bool {
        let count = self.row_count();
        if count == 0 {
            return false;
        }
        let next = match self.browser.selected_row() {
            None => 0,
            Some(row) => (row as i64).saturating_add(rows).clamp(0, count as i64 - 1) as usize,
        };
        self.browser.select_row(next);
        true
    }

    /// Extends the selection from the first selected row (or `row`) to `row`.
    pub fn extend_selection(&mut self, row: usize) {
        let anchor = self.browser.selected_row().unwrap_or(row);
        self.browser.select_range(anchor, row);
    }

    /// The column and direction of the last header click, for the header marker.
    pub fn sort_indicator(&self) -> Option<(i32, bool)> {
        self.sort
    }

    /// Header click: sorts by the column, flipping direction on a second click on the same one.
    pub fn sort_by_column(&mut self, column_id: i32) -> bool {
        let forwards = match self.sort {
            Some((column, forwards)) if column == column_id => !forwards,
            _ => true,
        };
        self.sort = Some((column_id, forwards));
        let h = self.hub.borrow();
        self.browser.header_sort(&h.services, column_id, forwards)
    }

    /// Activates a row (double-click): loads it into the suggested deck.
    pub fn activate_row(&mut self, row: usize) -> Option<Result<(), LoadError>> {
        self.browser.activate_row(row)
    }

    /// The "Load to deck" buttons: loads the first selected row into `deck`.
    pub fn load_selected(&mut self, deck: usize) {
        self.browser.click_load(deck);
    }

    /// Loads a track by id into `deck` and reports the outcome in the browser's status line. A
    /// missing or unreadable track also leaves its reason there instead of being dropped.
    pub fn load_track_id(&mut self, deck: usize, track_id: i64) -> Result<(), LoadError> {
        let found = {
            let h = self.hub.borrow();
            h.services.library().tracks().find_by_id(track_id)
        };
        let track = match found {
            Ok(Some(track)) => track,
            Ok(None) => {
                let error = LoadError::UnknownTrack(track_id);
                self.browser
                    .set_status(format!("Couldn't load track {track_id}: {error}"), true);
                return Err(error);
            }
            Err(error) => {
                let error = LoadError::from(error);
                self.browser
                    .set_status(format!("Couldn't load track {track_id}: {error}"), true);
                return Err(error);
            }
        };
        self.browser.request_load(deck, &track)
    }

    /// Loads the audio file at `path` into `deck` through the shared loader (see
    /// `TrackLoader::load_path`). A playing deck refuses unless `force`.
    pub fn load_path(
        &mut self,
        deck: usize,
        path: &std::path::Path,
        force: bool,
    ) -> Result<(), LoadError> {
        let mut h = self.hub.borrow_mut();
        let LibraryHub {
            services, loader, ..
        } = &mut *h;
        loader.load_path(&self.engine, services, deck, path, force)
    }

    /// A drop on deck `deck`: loads the library track the description names. `None` when the drag
    /// was not a library track.
    pub fn drop_on_deck(
        &mut self,
        deck: usize,
        description: &str,
    ) -> Option<Result<(), LoadError>> {
        let id = parse_track_drag(description)?;
        Some(self.load_track_id(deck, id))
    }

    /// The explicit 'Load stems' / 'Stems off' action for the loaded track of `deck`. `Ok(true)`
    /// when the deck now plays from stems.
    pub fn toggle_stems(&mut self, deck: usize) -> Result<bool, LoadError> {
        let mut hub = self.hub.borrow_mut();
        let hub = &mut *hub;
        hub.loader.toggle_stems(&self.engine, &hub.services, deck)
    }

    /// Why the stems of `deck` did not load with its last track, for the deck card's caption.
    pub fn stem_note(&self, deck: usize) -> Option<String> {
        self.hub.borrow().loader.stem_note(deck).map(str::to_owned)
    }

    /// The stems indicator of a track: None, Preparing n%, Ready or Failed.
    pub fn stems_label(&self, track_id: i64) -> String {
        let h = self.hub.borrow();
        match h.stem_host.as_deref() {
            None => "None".to_owned(),
            Some(host) => {
                let (sep, version) = host.separator();
                h.stems
                    .label(h.services.library(), track_id, (&sep, version))
                    .text()
            }
        }
    }

    /// Queues stem separation for the selected rows. The error (the model is not ready, or the
    /// stems are not available) carries the status line the Library page shows.
    pub fn stems_selected(&mut self) -> SettingsResult<usize> {
        let mut h = self.hub.borrow_mut();
        let hub = &mut *h;
        let Some(host) = hub.stem_host.as_deref_mut() else {
            return Err(SettingsError::StemsUnavailable);
        };
        self.browser
            .stems_selected(&hub.services, host, &mut hub.stems)
    }

    /// The "Prepare stems" button and the `p` key. When the model is not ready, the browser's status
    /// line says why and the window is asked to open the Library settings page.
    pub fn prepare_stems(&mut self) {
        if let Err(SettingsError::StemsNotReady(_)) = self.stems_selected() {
            self.licence_request = true;
        }
    }

    /// True once after a stems action needed the Library settings page; the window opens it.
    pub fn take_licence_request(&mut self) -> bool {
        std::mem::take(&mut self.licence_request)
    }

    /// Cancels the stem jobs of the selected rows.
    pub fn cancel_stems_selected(&mut self) -> usize {
        let mut h = self.hub.borrow_mut();
        self.browser.cancel_stems_selected(&mut h.stems)
    }

    /// Stem jobs queued or running; the toolbar offers Cancel only while this is above zero.
    pub fn stems_in_flight(&self) -> usize {
        self.hub.borrow().stems.in_flight()
    }

    /// Final statuses of stem jobs that finished since the last call, for the window's announcement.
    pub fn take_finished_stems(&self) -> Vec<JobStatus> {
        self.hub.borrow_mut().stems.take_finished()
    }

    /// Queues the selected rows for analysis.
    pub fn prep_selected(&mut self) -> usize {
        let mut h = self.hub.borrow_mut();
        self.browser.prep_selected(&mut h.services)
    }

    /// Keyboard input for the browser while no text box has the keyboard: `/` asks for the search
    /// box, `p` prepares stems, arrows move the selection and Enter activates it. The text boxes
    /// are inputs of their own (see `library_view`), so typed text never comes through here.
    /// `key` is the key name.
    pub fn handle_key(&mut self, key: &str) -> KeyOutcome {
        match key {
            "/" => KeyOutcome::Search,
            "p" => {
                self.prepare_stems();
                KeyOutcome::Edited
            }
            "up" | "down" => {
                if self.move_selection(if key == "up" { -1 } else { 1 }) {
                    KeyOutcome::Moved
                } else {
                    KeyOutcome::Ignored
                }
            }
            "enter" => match self.browser.selected_row() {
                Some(row) => {
                    let _ = self.activate_row(row);
                    KeyOutcome::Activated
                }
                None => KeyOutcome::Ignored,
            },
            _ => KeyOutcome::Ignored,
        }
    }

    /// The selected tracks as text for the clipboard, one per line in table order:
    /// `Artist - Title (124 BPM, 8A)`, leaving out what the track has no value for. Empty when
    /// nothing is selected.
    pub fn selected_summary(&mut self) -> String {
        let mut rows = self.browser.selected_rows();
        rows.sort_unstable();
        rows.into_iter()
            .filter_map(|row| self.browser.model.row_at(row as isize).cloned())
            .map(|track| {
                let name = match (track.artist.is_empty(), track.title.is_empty()) {
                    (false, false) => format!("{} - {}", track.artist, track.title),
                    (true, false) => track.title.clone(),
                    (false, true) => track.artist.clone(),
                    (true, true) => track.path.clone(),
                };
                let mut facts = Vec::new();
                if let Some(bpm) = track.bpm.filter(|bpm| *bpm > 0.0) {
                    facts.push(format!("{bpm:.0} BPM"));
                }
                if !track.camelot.is_empty() {
                    facts.push(track.camelot.clone());
                }
                if facts.is_empty() {
                    name
                } else {
                    format!("{name} ({})", facts.join(", "))
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The loaded track's header text and the grid BPM it shows.
    pub fn track_info(&self, deck: usize) -> TrackInfo {
        self.hub.borrow().loader.track_info(deck)
    }

    /// The analysed waveform for `deck`, once the track's cache is known.
    pub fn waveform(&self, deck: usize) -> Option<Arc<WaveformData>> {
        self.hub.borrow().loader.waveform(deck).cloned()
    }

    /// Whether a track is loaded into `deck` (through the loader, which owns the record).
    pub fn has_track(&self, deck: usize) -> bool {
        self.hub.borrow().loader.loaded_track(deck).is_some()
    }

    /// The library id of the track loaded into `deck`, if any (the stem pads watch it for changes).
    pub fn loaded_track_id(&self, deck: usize) -> Option<i64> {
        self.hub.borrow().loader.loaded_track(deck).map(|t| t.id)
    }

    /// Cover ids changed by recent rescans, for the window's artwork cache.
    pub fn take_artwork_invalidations(&self) -> Vec<i64> {
        self.hub.borrow_mut().services.take_artwork_invalidations()
    }

    /// Hub for the window's own reads (the smoke check and tests).
    pub fn hub(&self) -> &SharedHub {
        &self.hub
    }
}

/// Clamps a requested history page offset to the last page that still has rows.
fn clamp_history_offset(offset: usize, total: usize, limit: usize) -> usize {
    if total == 0 || limit == 0 {
        return 0;
    }
    let last = ((total - 1) / limit) * limit;
    offset.min(last)
}

/// Increments a marker revision, wrapping safely.
fn bump(revision: &Cell<u64>) {
    revision.set(revision.get().wrapping_add(1));
}
