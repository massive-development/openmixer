//! The library browser as the front end reads it. The hub (services, loader, browser) lives on the
//! control thread and is not `Send`, so a command hands the control thread a closure over the
//! [`LibraryPanel`] and waits for its answer: the closure runs within one control tick (30 Hz), so
//! a call takes up to about 33 ms. Nothing here touches the audio thread.
//!
//! [`LibraryView`] is everything the browser draws in one answer: the sidebar, the toolbar's state,
//! the status line, the analysis display and the rows that are on screen. The behaviour (search,
//! sort, selection, playlists, loads) is the panel's own; this file only names it for the wire.

use crate::lock;
use om_library::{PrepEntry, PrepStatus, TrackRecord};
use om_ui::library::hub::{HistoryRow, LibraryPanel, RowView};
use om_ui::library::{columns, Column, MixLevel, SEARCH_PLACEHOLDER, STEMS_COLUMN};
use om_ui::sidebar::SidebarKind;
use serde::{Serialize, Serializer};
use std::collections::HashMap;
use std::ops::Deref;
use std::path::Path;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How long a command waits for the control thread before it reports the library as busy.
const CALL_TIMEOUT: Duration = Duration::from_secs(5);
/// The most rows one view carries; a screenful with its overscan is far below this.
pub const MAX_VIEW_ROWS: usize = 200;

type Job = Box<dyn FnOnce(&mut LibraryPanel) + Send>;

/// Work for the control thread's panel, queued by the commands.
#[derive(Default)]
pub(crate) struct LibraryQueue {
    jobs: Mutex<Vec<Job>>,
    /// Reuses the history DTO while its cached panel view is unchanged.
    view_cache: Arc<Mutex<ViewCache>>,
}

impl LibraryQueue {
    /// The cache shared by the commands' view builders.
    pub(crate) fn view_cache(&self) -> Arc<Mutex<ViewCache>> {
        Arc::clone(&self.view_cache)
    }

    /// Runs `work` on the control thread and returns its answer. `Err` says why there is none: no
    /// library is open, or the control thread did not get to it in time.
    pub(crate) fn call<T: Send + 'static>(
        &self,
        work: impl FnOnce(&mut LibraryPanel) -> T + Send + 'static,
    ) -> Result<T, String> {
        let (reply, answer) = mpsc::channel();
        lock(&self.jobs).push(Box::new(move |panel| {
            // The caller may have given up; nothing else wants the answer.
            let _ = reply.send(work(panel));
        }));
        answer
            .recv_timeout(CALL_TIMEOUT)
            .map_err(|error| match error {
                RecvTimeoutError::Timeout => "the library is busy".to_owned(),
                RecvTimeoutError::Disconnected => "no library is open".to_owned(),
            })
    }

    /// Runs what the commands queued (the control thread, before its tick).
    pub(crate) fn run(&self, panel: &mut LibraryPanel) {
        let jobs = std::mem::take(&mut *lock(&self.jobs));
        for job in jobs {
            job(panel);
        }
    }

    /// Drops what is queued, so each waiting command fails at once (no library, or shutting down).
    pub(crate) fn discard(&self) {
        lock(&self.jobs).clear();
    }
}

/// One sidebar line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SidebarDto {
    /// Position in the flattened tree; the list key, not used to target selection.
    pub index: usize,
    pub depth: usize,
    /// `all`, `history`, `playlists`, `folder`, `playlist`, `watches`, `watch` or `prep`.
    pub kind: &'static str,
    pub label: String,
    pub playlist_id: i64,
    /// Watch-folder path; empty for other kinds.
    pub path: String,
    pub selected: bool,
    pub selectable: bool,
}

/// One table column.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ColumnDto {
    pub id: i32,
    pub title: &'static str,
    pub sortable: bool,
    /// Width in px; 0 shares what the fixed columns leave.
    pub width: i32,
    pub numeric: bool,
    /// Hidden in windows narrower than this; 0 always shows.
    pub min_window_w: i32,
}

/// One visible row.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RowDto {
    pub row: usize,
    pub track_id: i64,
    /// One string per column of the view, in order.
    pub cells: Vec<String>,
    /// Key fits the reference deck (the tint).
    pub compatible: bool,
    /// `strong` (key and tempo fit), `key` or `none`.
    pub mix: &'static str,
    pub selected: bool,
    /// The deck the track is loaded on.
    pub on_deck: Option<usize>,
    /// Why the track would not load, in words.
    pub error: Option<&'static str>,
    /// Opaque track colour from the source library (0xFFRRGGBB); absent when the track has none.
    pub colour_argb: Option<u32>,
    /// Analysis progress `0..=1` while the track is queued or running; absent otherwise.
    pub preparing: Option<f32>,
    /// The track's file is gone: Locate and Remove are offered for it.
    pub missing: bool,
}

/// A playlist name being typed in the search box's place.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NamingDto {
    pub prompt: &'static str,
    pub text: String,
}

/// The analysis display: the prep queue's state and what is known of the first selected track.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AnalysisDto {
    pub queued: usize,
    pub running: usize,
    pub failed: usize,
    /// Mean progress of the running tracks, `0..=1`.
    pub progress: f32,
    pub track: Option<TrackAnalysisDto>,
}

/// What the library knows of one track's analysis.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackAnalysisDto {
    pub title: String,
    pub artist: String,
    pub bpm: Option<f64>,
    pub key: String,
    pub camelot: String,
    pub duration_sec: f64,
    /// Tempo and key are both known.
    pub analysed: bool,
    /// `queued`, `running`, `failed`, or absent.
    pub prep: Option<&'static str>,
}

/// One recent play in the history view.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryEntryDto {
    pub play_id: i64,
    pub track_id: i64,
    /// Unix milliseconds when the play was recorded.
    pub played_ms: i64,
    /// The deck the play was recorded on, when known.
    pub deck: Option<u8>,
    pub title: String,
    pub artist: String,
    pub bpm: Option<f64>,
    pub key: String,
    pub camelot: String,
    pub duration_sec: f64,
    /// The deck the track is loaded on now, if any.
    pub on_deck: Option<usize>,
    /// Why the track would not load, in words.
    pub error: Option<&'static str>,
}

/// The history view: one page of the newest plays, its offset, out of `total`, or the read error.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryDto {
    pub limit: usize,
    /// Index of the first entry in this page within the whole history.
    pub offset: usize,
    pub total: usize,
    pub entries: Vec<HistoryEntryDto>,
    /// Why the history could not be read; absent when it could.
    pub error: Option<String>,
}

/// A history DTO shared between the wire cache and the view, so an unchanged poll only clones an
/// `Arc` instead of the entries and their strings.
#[derive(Debug, Clone, PartialEq)]
pub struct SharedHistory(pub Arc<HistoryDto>);

impl SharedHistory {
    fn new(dto: HistoryDto) -> Self {
        Self(Arc::new(dto))
    }
}

impl Deref for SharedHistory {
    type Target = HistoryDto;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Serialize for SharedHistory {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        self.0.as_ref().serialize(serializer)
    }
}

/// Reuses the history wire DTO while the panel's cached history view has the same stamp. The
/// panel instance id keeps a new library's panel from reusing a stale cached DTO.
#[derive(Default)]
pub(crate) struct ViewCache {
    history: Option<((u64, u64), SharedHistory)>,
}

impl ViewCache {
    fn history(
        &mut self,
        instance: u64,
        stamp: u64,
        build: impl FnOnce() -> HistoryDto,
    ) -> SharedHistory {
        let key = (instance, stamp);
        if let Some((cached_key, dto)) = &self.history {
            if *cached_key == key {
                return dto.clone();
            }
        }
        let dto = SharedHistory::new(build());
        self.history = Some((key, dto.clone()));
        dto
    }
}

/// The selected track's full metadata, for the detail pane.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackDetailDto {
    pub track_id: i64,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub genre: String,
    pub year: i32,
    pub duration_sec: f64,
    pub bpm: Option<f64>,
    pub key: String,
    pub camelot: String,
    pub rating: i32,
    pub play_count: i32,
    /// Unix milliseconds added to the library.
    pub date_added_ms: i64,
    /// Unix milliseconds last played, when known.
    pub last_played_ms: Option<i64>,
    pub comment: String,
    pub path: String,
    /// The track's file is gone.
    pub missing: bool,
}

/// Everything the browser shows, in one answer.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryView {
    pub sidebar: Vec<SidebarDto>,
    pub columns: Vec<ColumnDto>,
    pub search: String,
    pub placeholder: &'static str,
    pub naming: Option<NamingDto>,
    pub status: String,
    pub status_is_error: bool,
    pub row_count: usize,
    pub selected: Vec<usize>,
    /// Counts controller moves of the selection; the table scrolls to it when this changes.
    pub browsed: u64,
    /// Column id and direction (`true` ascending) of the last header click.
    pub sort: Option<(i32, bool)>,
    /// Stems are available (a host is attached): the table shows its column and the toolbar its buttons.
    pub stems_available: bool,
    pub stems_in_flight: usize,
    /// The first of `rows`.
    pub first: usize,
    pub rows: Vec<RowDto>,
    pub analysis: AnalysisDto,
    /// Present only while the History node is selected.
    pub history: Option<SharedHistory>,
    /// The selected track's metadata, when one is selected in the table.
    pub detail: Option<TrackDetailDto>,
    /// Set when the library runs in memory because its file could not be opened or written.
    pub notice: Option<String>,
}

/// Reads the panel: `count` rows from `first` (at most [`MAX_VIEW_ROWS`]), reusing the history DTO
/// from `cache` while the panel's cached view is unchanged.
pub(crate) fn view_cached(
    panel: &mut LibraryPanel,
    cache: &Arc<Mutex<ViewCache>>,
    first: usize,
    count: usize,
) -> LibraryView {
    view_inner(panel, first, count, Some(cache))
}

fn view_inner(
    panel: &mut LibraryPanel,
    first: usize,
    count: usize,
    cache: Option<&Arc<Mutex<ViewCache>>>,
) -> LibraryView {
    let stems_available = panel.hub().borrow().stem_host.is_some();
    let shown = shown_columns(stems_available);
    let row_count = panel.row_count();
    let first = first.min(row_count);
    let last = first
        .saturating_add(count.min(MAX_VIEW_ROWS))
        .min(row_count);
    let prep = prep_entries(panel);
    let rows = (first..last)
        .filter_map(|row| panel.row(row))
        .map(|row| row_dto(row, &shown, &prep))
        .collect();
    let (history, history_failed) = history(panel, cache);
    let status = if history_failed {
        "Couldn't read play history".to_owned()
    } else {
        om_ui::labels::library_status(panel.browser.status(), row_count)
    };
    let status_is_error = history_failed || panel.browser.status_is_error();
    let detail = panel.selected_track().map(|track| {
        let missing = panel
            .hub()
            .borrow()
            .services
            .library()
            .track_files()
            .is_missing(track.id)
            .unwrap_or(false);
        track_detail(&track, missing)
    });
    let notice = panel.hub().borrow().services.notice().map(str::to_owned);
    LibraryView {
        sidebar: sidebar(panel),
        columns: shown.iter().map(|c| column_dto(c)).collect(),
        search: panel.browser.search_text().to_owned(),
        placeholder: SEARCH_PLACEHOLDER,
        naming: panel.name_entry.as_ref().map(|n| NamingDto {
            prompt: n.prompt(),
            text: n.text.clone(),
        }),
        status,
        status_is_error,
        row_count,
        selected: panel.browser.selected_rows(),
        browsed: panel.browsed,
        sort: panel.sort_indicator(),
        stems_available,
        stems_in_flight: panel.stems_in_flight(),
        first,
        rows,
        analysis: analysis(panel, &prep),
        history,
        detail,
        notice,
    }
}

fn history(
    panel: &mut LibraryPanel,
    cache: Option<&Arc<Mutex<ViewCache>>>,
) -> (Option<SharedHistory>, bool) {
    if !panel.is_history() {
        // Leaving History clears its page/cache even when no other poll calls history_read().
        panel.reset_history_view();
        return (None, false);
    }
    let instance = panel.instance_id();
    let read = panel.history_read();
    let failed = read.error.is_some();
    let dto = match cache {
        Some(cache) => {
            let mut cache = lock(cache);
            cache.history(instance, read.stamp, || build_history(read))
        }
        None => SharedHistory::new(build_history(read)),
    };
    (Some(dto), failed)
}

fn build_history(read: &om_ui::library::hub::HistoryRead) -> HistoryDto {
    let entries = read.rows.iter().map(history_entry).collect();
    HistoryDto {
        limit: read.limit,
        offset: read.offset,
        total: read.total,
        entries,
        error: read.error.clone(),
    }
}

fn history_entry(row: &HistoryRow) -> HistoryEntryDto {
    HistoryEntryDto {
        play_id: row.play_id,
        track_id: row.track.id,
        played_ms: row.played_ms,
        deck: row.deck,
        title: title_of(&row.track),
        artist: row.track.artist.clone(),
        bpm: row.track.bpm.filter(|bpm| *bpm > 0.0),
        key: row.track.key.clone(),
        camelot: row.track.camelot.clone(),
        duration_sec: row.track.duration_sec,
        on_deck: row.on_deck,
        error: row.error,
    }
}

fn track_detail(track: &TrackRecord, missing: bool) -> TrackDetailDto {
    TrackDetailDto {
        track_id: track.id,
        title: title_of(track),
        artist: track.artist.clone(),
        album: track.album.clone(),
        genre: track.genre.clone(),
        year: track.year,
        duration_sec: track.duration_sec,
        bpm: track.bpm.filter(|bpm| *bpm > 0.0),
        key: track.key.clone(),
        camelot: track.camelot.clone(),
        rating: track.rating,
        play_count: track.play_count,
        date_added_ms: track.date_added_ms,
        last_played_ms: track.last_played_ms,
        comment: track.comment.clone(),
        path: track.path.clone(),
        missing,
    }
}

/// The track's title, or its file name when the title tag is blank.
fn title_of(track: &TrackRecord) -> String {
    let title = track.title.trim();
    if !title.is_empty() {
        return track.title.clone();
    }
    Path::new(&track.path)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// The table's columns; the stems column only when there are stems to show.
fn shown_columns(stems_available: bool) -> Vec<&'static Column> {
    columns()
        .iter()
        .filter(|c| c.id != STEMS_COLUMN || stems_available)
        .collect()
}

fn column_dto(column: &Column) -> ColumnDto {
    ColumnDto {
        id: column.id,
        title: column.title,
        sortable: column.sort_field.is_some(),
        width: column.width,
        numeric: column.numeric,
        min_window_w: column.min_window_w,
    }
}

fn sidebar(panel: &LibraryPanel) -> Vec<SidebarDto> {
    panel
        .sidebar_lines()
        .into_iter()
        .enumerate()
        .map(|(index, line)| SidebarDto {
            index,
            depth: line.depth,
            kind: kind_name(line.node.kind),
            selectable: line.node.is_selectable(),
            label: line.node.label,
            playlist_id: line.node.playlist_id,
            path: line.node.path,
            selected: line.selected,
        })
        .collect()
}

fn kind_name(kind: SidebarKind) -> &'static str {
    match kind {
        SidebarKind::AllTracks => "all",
        SidebarKind::History => "history",
        SidebarKind::PlaylistGroup => "playlists",
        SidebarKind::Folder => "folder",
        SidebarKind::Playlist => "playlist",
        SidebarKind::WatchGroup => "watches",
        SidebarKind::WatchFolder => "watch",
        SidebarKind::PrepQueue => "prep",
        SidebarKind::Missing => "missing",
    }
}

/// The sidebar kind a wire name names; `None` for anything else.
pub(crate) fn sidebar_kind(name: &str) -> Option<SidebarKind> {
    match name {
        "all" => Some(SidebarKind::AllTracks),
        "history" => Some(SidebarKind::History),
        "playlists" => Some(SidebarKind::PlaylistGroup),
        "folder" => Some(SidebarKind::Folder),
        "playlist" => Some(SidebarKind::Playlist),
        "watches" => Some(SidebarKind::WatchGroup),
        "watch" => Some(SidebarKind::WatchFolder),
        "prep" => Some(SidebarKind::PrepQueue),
        "missing" => Some(SidebarKind::Missing),
        _ => None,
    }
}

fn row_dto(row: RowView, shown: &[&Column], prep: &HashMap<i64, PrepEntry>) -> RowDto {
    let cells = columns()
        .iter()
        .zip(row.cells)
        .filter(|(column, _)| shown.iter().any(|s| s.id == column.id))
        .map(|(_, cell)| cell)
        .collect();
    RowDto {
        row: row.row,
        track_id: row.track_id,
        cells,
        compatible: row.compatible,
        mix: mix_name(row.mix),
        selected: row.selected,
        on_deck: row.on_deck,
        error: row.error,
        colour_argb: (row.colour_argb != 0).then_some(row.colour_argb),
        preparing: prep.get(&row.track_id).and_then(preparing),
        missing: row.missing,
    }
}

fn mix_name(mix: MixLevel) -> &'static str {
    match mix {
        MixLevel::Strong => "strong",
        MixLevel::Key => "key",
        MixLevel::None => "none",
    }
}

/// Progress of an entry that is still being worked on.
fn preparing(entry: &PrepEntry) -> Option<f32> {
    match entry.status {
        PrepStatus::Queued => Some(0.0),
        PrepStatus::Running => Some(entry.progress.clamp(0.0, 1.0)),
        PrepStatus::Done | PrepStatus::Failed | PrepStatus::Cancelled => None,
    }
}

/// The prep queue by track; empty when it cannot be read (the status line reports library errors).
fn prep_entries(panel: &LibraryPanel) -> HashMap<i64, PrepEntry> {
    let hub = panel.hub().borrow();
    let entries = hub.services.prep_queue().list().unwrap_or_default();
    entries.into_iter().map(|e| (e.track_id, e)).collect()
}

fn analysis(panel: &mut LibraryPanel, prep: &HashMap<i64, PrepEntry>) -> AnalysisDto {
    let count = |status: PrepStatus| prep.values().filter(|e| e.status == status).count();
    let running: Vec<f32> = prep
        .values()
        .filter(|e| e.status == PrepStatus::Running)
        .map(|e| e.progress)
        .collect();
    let progress = if running.is_empty() {
        0.0
    } else {
        running.iter().sum::<f32>() / running.len() as f32
    };
    let track = panel
        .selected_track()
        .filter(|_| !panel.is_history())
        .map(|track| track_analysis(&track, prep));
    AnalysisDto {
        queued: count(PrepStatus::Queued),
        running: running.len(),
        failed: count(PrepStatus::Failed),
        progress,
        track,
    }
}

fn track_analysis(track: &TrackRecord, prep: &HashMap<i64, PrepEntry>) -> TrackAnalysisDto {
    let state = prep.get(&track.id).map(|e| e.status);
    TrackAnalysisDto {
        title: track.title.clone(),
        artist: track.artist.clone(),
        bpm: track.bpm.filter(|bpm| *bpm > 0.0),
        key: track.key.clone(),
        camelot: track.camelot.clone(),
        duration_sec: track.duration_sec,
        analysed: track.bpm.is_some_and(|bpm| bpm > 0.0) && !track.camelot.is_empty(),
        prep: match state {
            Some(PrepStatus::Queued) => Some("queued"),
            Some(PrepStatus::Running) => Some("running"),
            Some(PrepStatus::Failed) => Some("failed"),
            _ => None,
        },
    }
}

/// A header, a name box or a toolbar button's action on the panel, as the front end names it.
pub(crate) fn name_action(panel: &mut LibraryPanel, action: &str, text: Option<&str>) -> bool {
    match action {
        "new-playlist" => panel.begin_new_playlist(),
        "new-folder" => panel.begin_new_folder(),
        "rename" => panel.begin_rename_playlist(),
        "text" => panel.set_name_text(text.unwrap_or_default()),
        "submit" => {
            panel.submit_name();
        }
        "cancel" => panel.cancel_name(),
        _ => return false,
    }
    true
}

/// A key the browser uses, by name; the answer is what it did (`search`, `moved`, `activated`,
/// `edited` or `ignored`) so the front end can focus the search box or scroll to the selection.
pub(crate) fn key(panel: &mut LibraryPanel, key: &str) -> &'static str {
    use om_ui::library::hub::KeyOutcome;
    match panel.handle_key(key) {
        KeyOutcome::Ignored => "ignored",
        KeyOutcome::Search => "search",
        KeyOutcome::Moved => "moved",
        KeyOutcome::Activated => "activated",
        KeyOutcome::Edited => "edited",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_without_a_control_thread_times_out_and_a_discarded_one_fails_at_once() {
        let queue = std::sync::Arc::new(LibraryQueue::default());
        let waiting = std::sync::Arc::clone(&queue);
        let call = std::thread::spawn(move || waiting.call(|_| 1));
        while lock(&queue.jobs).is_empty() {
            std::thread::yield_now();
        }
        queue.discard();
        assert_eq!(call.join().unwrap(), Err("no library is open".to_owned()));
    }

    #[test]
    fn the_stems_column_shows_only_with_stems() {
        assert!(shown_columns(true).iter().any(|c| c.id == STEMS_COLUMN));
        assert!(!shown_columns(false).iter().any(|c| c.id == STEMS_COLUMN));
    }

    #[test]
    fn a_row_carries_its_track_colour_or_absent_when_none() {
        let row = |colour_argb| RowView {
            row: 0,
            track_id: 1,
            cells: Vec::new(),
            compatible: false,
            mix: MixLevel::None,
            selected: false,
            on_deck: None,
            error: None,
            colour_argb,
            drag: String::new(),
            missing: false,
        };
        let prep = HashMap::new();
        assert_eq!(
            row_dto(row(0xffff_0000), &[], &prep).colour_argb,
            Some(0xffff_0000)
        );
        assert_eq!(row_dto(row(0), &[], &prep).colour_argb, None);
    }

    #[test]
    fn a_queued_or_running_entry_is_preparing_and_a_finished_one_is_not() {
        let entry = |status, progress| PrepEntry {
            track_id: 1,
            position: 0,
            priority: 0,
            status,
            progress,
            error: String::new(),
        };
        assert_eq!(preparing(&entry(PrepStatus::Queued, 0.0)), Some(0.0));
        assert_eq!(preparing(&entry(PrepStatus::Running, 1.5)), Some(1.0));
        assert_eq!(preparing(&entry(PrepStatus::Done, 1.0)), None);
        assert_eq!(preparing(&entry(PrepStatus::Failed, 0.2)), None);
    }

    #[test]
    fn sidebar_kinds_round_trip_wire_names() {
        for kind in [
            SidebarKind::AllTracks,
            SidebarKind::History,
            SidebarKind::PlaylistGroup,
            SidebarKind::Folder,
            SidebarKind::Playlist,
            SidebarKind::WatchGroup,
            SidebarKind::WatchFolder,
            SidebarKind::PrepQueue,
            SidebarKind::Missing,
        ] {
            assert_eq!(sidebar_kind(kind_name(kind)), Some(kind));
        }
        assert_eq!(sidebar_kind("unknown"), None);
    }

    #[test]
    fn history_wire_cache_reuses_the_dto_until_its_stamp_or_panel_changes() {
        let dto = |title: &str| HistoryDto {
            limit: 100,
            offset: 0,
            total: 1,
            entries: vec![HistoryEntryDto {
                play_id: 1,
                track_id: 1,
                played_ms: 1,
                deck: None,
                title: title.to_owned(),
                artist: String::new(),
                bpm: None,
                key: String::new(),
                camelot: String::new(),
                duration_sec: 0.0,
                on_deck: None,
                error: None,
            }],
            error: None,
        };
        let mut cache = ViewCache::default();
        let first = cache.history(1, 7, || dto("first"));
        let second = cache.history(1, 7, || panic!("unchanged view must reuse the DTO"));
        assert!(Arc::ptr_eq(&first.0, &second.0));
        let moved = cache.history(1, 8, || dto("moved"));
        assert!(!Arc::ptr_eq(&first.0, &moved.0));
        assert_eq!(moved.entries[0].title, "moved");
        let other_panel = cache.history(2, 8, || dto("other panel"));
        assert!(!Arc::ptr_eq(&moved.0, &other_panel.0));
        assert_eq!(other_panel.entries[0].title, "other panel");
    }
}
