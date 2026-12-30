//! The library browser's window glue, driven without a window: rows and tint, the search keys,
//! the sidebar and sorting, the load buttons and the deck drop, all through [`LibraryPanel`] over an
//! in-memory library and real WAV files. Nothing here opens a device: the engine's audio side is
//! dropped, so the decks load and report, but never play.

use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use om_core::{ParamId, ParamTarget};
use om_engine::DjEngine;
use om_library::TrackRecord;
use om_testing::wav::write_pcm16_wav;
use om_ui::library::hub::{KeyOutcome, LibraryHub, LibraryPanel, SharedHub, HISTORY_PAGE_SIZE};
use om_ui::library::{describe_track_drag, LibraryRemote, LibraryServices, Options};
use om_ui::sidebar::SidebarKind;
use tempfile::TempDir;

/// A 16-bit mono WAV with a short tone, enough for the loader to decode.
fn write_wav(path: &Path) {
    const RATE: u32 = 8_000;
    let frames = (RATE / 4) as usize;
    let samples: Vec<i16> = (0..frames)
        .map(|n| ((n as f32 * 0.3).sin() * 4000.0) as i16)
        .collect();
    write_pcm16_wav(path, 1, RATE, &samples);
}

struct Fixture {
    dir: TempDir,
    hub: SharedHub,
}

fn memory_services() -> LibraryServices {
    LibraryServices::create(Options::for_path(":memory:")).expect("in-memory library opens")
}

fn fixture(name: &str) -> Fixture {
    let dir = tempfile::Builder::new()
        .prefix(&format!("om-library-panel-{name}-"))
        .tempdir()
        .unwrap();
    let services = memory_services();
    let hub = LibraryHub::shared(services, 2);
    Fixture { dir, hub }
}

/// Inserts a track whose file exists (a real WAV), or a missing one when `real` is false.
fn add(fx: &Fixture, title: &str, camelot: &str, real: bool) -> i64 {
    let path = fx.dir.path().join(format!("{title}.wav"));
    if real {
        write_wav(&path);
    }
    let track = TrackRecord {
        path: path.to_string_lossy().into_owned(),
        title: title.to_owned(),
        artist: "Tester".to_owned(),
        camelot: camelot.to_owned(),
        bpm: Some(124.0),
        duration_sec: 0.25,
        ..TrackRecord::default()
    };
    fx.hub
        .borrow()
        .services
        .library()
        .tracks()
        .insert(&track)
        .unwrap()
}

fn panel(fx: &Fixture) -> (LibraryPanel, Arc<DjEngine>) {
    let (engine, _audio) = DjEngine::new(2);
    let engine = Arc::new(engine);
    let panel = LibraryPanel::new(Rc::clone(&fx.hub), Arc::clone(&engine));
    (panel, engine)
}

#[test]
fn track_colour_reaches_the_row_view() {
    let fx = fixture("colour");
    let id = add(&fx, "Colour", "8A", false);
    fx.hub
        .borrow()
        .services
        .library()
        .tracks()
        .set_colour_and_grid(id, 0xffff_0000, None)
        .unwrap();
    let (mut panel, _engine) = panel(&fx);
    panel.tick();
    assert_eq!(panel.row(0).expect("row").colour_argb, 0xffff_0000);
}

#[test]
fn three_tracks_show_three_rows_and_the_first_loads_into_deck_a() {
    let fx = fixture("rows");
    add(&fx, "Alpha", "8A", true);
    add(&fx, "Bravo", "9A", true);
    add(&fx, "Charlie", "3B", true);
    let (mut panel, engine) = panel(&fx);
    panel.tick();
    assert_eq!(panel.row_count(), 3);
    let first = panel.row(0).expect("row 0");
    assert_eq!(first.cells.len(), om_ui::library::columns().len());
    assert!(first.drag.starts_with("openmixer.track:"));

    panel.select_row(0);
    panel.load_selected(0);
    assert!(panel.has_track(0));
    assert!(engine.deck(0).is_loaded());
    assert!(!panel.browser.status_is_error());
}

#[test]
fn double_click_and_enter_load_into_the_suggested_idle_deck() {
    let fx = fixture("activate");
    add(&fx, "Alpha", "8A", true);
    add(&fx, "Bravo", "9A", true);
    let (mut panel, _engine) = panel(&fx);
    panel.tick();

    // Deck A is empty, so it is the suggestion.
    assert!(panel.activate_row(1).expect("row exists").is_ok());
    assert!(panel.has_track(0));
    assert!(!panel.has_track(1));

    // Enter loads the selected row into the next idle deck (B, still empty).
    panel.select_row(0);
    assert_eq!(panel.handle_key("enter"), KeyOutcome::Activated);
    assert!(panel.has_track(1));
}

#[test]
fn dropping_a_library_row_on_a_deck_loads_that_deck_only() {
    let fx = fixture("drop");
    let id = add(&fx, "Alpha", "8A", true);
    let (mut panel, engine) = panel(&fx);
    panel.tick();
    let description = panel.row(0).unwrap().drag;
    assert_eq!(description, describe_track_drag(id));

    assert!(panel
        .drop_on_deck(1, &description)
        .expect("a library drag")
        .is_ok());
    assert!(panel.has_track(1));
    assert!(!panel.has_track(0));
    assert!(engine.deck(1).is_loaded());

    // Anything that is not a library track is not handled here.
    assert!(panel.drop_on_deck(0, "some other drag").is_none());
}

#[test]
fn a_missing_file_is_reported_in_the_status_and_the_deck_stays_empty() {
    let fx = fixture("missing");
    let id = add(&fx, "Ghost", "8A", false);
    let (mut panel, engine) = panel(&fx);
    panel.tick();
    let result = panel.load_track_id(0, id);
    assert!(result.is_err());
    assert!(panel.browser.status_is_error());
    assert!(panel.browser.status().contains("Ghost"));
    assert!(!panel.has_track(0));
    assert!(!engine.deck(0).is_loaded());
}

#[test]
fn the_search_query_runs_on_the_tick_and_is_applied_or_cleared_by_the_box() {
    let fx = fixture("search");
    add(&fx, "House Anthem", "8A", true);
    add(&fx, "Techno Pulse", "9A", true);
    add(&fx, "Deep House", "3B", true);
    let (mut panel, _engine) = panel(&fx);
    panel.tick();
    assert_eq!(panel.row_count(), 3);

    // `/` asks the window to put the keyboard in the search box; the box is an input of its own.
    assert_eq!(panel.handle_key("/"), KeyOutcome::Search);
    panel.set_query("house");
    panel.tick();
    assert_eq!(panel.row_count(), 2, "the query runs on the tick");

    panel.set_query("hous");
    assert_eq!(panel.browser.search_text(), "hous");
    panel.commit_query();
    assert_eq!(panel.browser.search_text(), "hous");

    // The wire front end debounces on its side and asks for the answer now.
    panel.set_query_now("techno");
    assert_eq!(panel.browser.search_text(), "techno");
    assert_eq!(
        panel.row_count(),
        1,
        "an immediate search runs without a tick"
    );

    // Escape clears the query.
    panel.clear_query();
    assert_eq!(panel.browser.search_text(), "");
    assert_eq!(panel.row_count(), 3);
}

#[test]
fn history_shows_recorded_plays_refreshes_and_loads_them() {
    let fx = fixture("history");
    let alpha = add(&fx, "Alpha", "8A", true);
    let bravo = add(&fx, "Bravo", "9A", true);
    let (mut panel, _engine) = panel(&fx);
    panel.tick();

    let history = panel
        .sidebar_lines()
        .into_iter()
        .find(|line| line.node.kind == SidebarKind::History)
        .expect("history is in the sidebar")
        .node;
    assert!(panel.select_sidebar(&history));
    assert!(panel.is_history());
    assert_eq!(panel.browser.status(), "Recent plays");
    let read = panel.history_read();
    assert!(read.error.is_none());
    assert!(read.rows.is_empty(), "empty history");
    assert_eq!(read.total, 0);
    assert_eq!(read.offset, 0);
    assert_eq!(read.limit, HISTORY_PAGE_SIZE);

    {
        let hub = panel.hub().borrow();
        hub.services
            .library()
            .tracks()
            .record_play(bravo, Some(1), 2_000)
            .unwrap();
        hub.services
            .library()
            .tracks()
            .record_play(alpha, Some(0), 3_000)
            .unwrap();
    }
    let read = panel.history_read();
    assert_eq!(read.rows.len(), 2);
    assert_eq!(read.total, 2);
    assert_eq!(read.rows[0].track.title, "Alpha", "newest first");
    assert_eq!(read.rows[0].deck, Some(0));
    assert_eq!(read.rows[1].track.title, "Bravo");
    assert_eq!(read.rows[0].on_deck, None);

    assert!(panel.activate_history_track(alpha).is_ok());
    let read = panel.history_read();
    let loaded = read
        .rows
        .iter()
        .find(|row| row.track.id == alpha)
        .expect("play still listed");
    assert_eq!(loaded.on_deck, Some(0), "the load marks the deck");

    // A play recorded while the view is open appears on the next read (the poll).
    {
        let hub = panel.hub().borrow();
        hub.services
            .library()
            .tracks()
            .record_play(bravo, Some(1), 4_000)
            .unwrap();
    }
    let read = panel.history_read();
    assert_eq!(read.rows.len(), 3);
    assert_eq!(read.total, 3);
    assert_eq!(read.rows[0].track.id, bravo);
    assert_eq!(read.rows[0].played_ms, 4_000);
}

#[test]
fn history_read_errors_surface_instead_of_an_empty_history() {
    let fx = fixture("history-error");
    add(&fx, "Alpha", "8A", true);
    let (mut panel, _engine) = panel(&fx);
    panel.tick();
    let history = panel
        .sidebar_lines()
        .into_iter()
        .find(|line| line.node.kind == SidebarKind::History)
        .expect("history node")
        .node;
    assert!(panel.select_sidebar(&history));
    panel
        .hub()
        .borrow()
        .services
        .library()
        .database()
        .connection()
        .execute_batch("ALTER TABLE play_history RENAME TO play_history_gone;")
        .unwrap();
    let read = panel.history_read();
    let error = read.error.clone().expect("read error is reported");
    assert!(!error.is_empty());
    assert!(read.rows.is_empty());
    assert_eq!(read.total, 0);
}

#[test]
fn history_pages_stay_bounded_and_navigate_newer_and_older() {
    let fx = fixture("history-pages");
    let id = add(&fx, "Loop", "8A", true);
    let (mut panel, _engine) = panel(&fx);
    panel.tick();
    let history = panel
        .sidebar_lines()
        .into_iter()
        .find(|line| line.node.kind == SidebarKind::History)
        .expect("history node")
        .node;
    assert!(panel.select_sidebar(&history));
    let total = HISTORY_PAGE_SIZE * 2 + 5;
    {
        let hub = panel.hub().borrow();
        for play in 0..total {
            hub.services
                .library()
                .tracks()
                .record_play(id, Some(0), (play + 1) as i64)
                .unwrap();
        }
    }
    let first = panel.history_read();
    assert_eq!(first.total, total);
    assert_eq!(first.offset, 0);
    assert_eq!(first.limit, HISTORY_PAGE_SIZE);
    assert_eq!(first.rows.len(), HISTORY_PAGE_SIZE);
    assert_eq!(first.rows[0].played_ms, total as i64);
    let first_stamp = first.stamp;
    let first_ptr = first.rows.as_ptr();

    // An unchanged poll keeps the same cached rows and stamp: no rebuild or COUNT.
    let cached = panel.history_read();
    assert_eq!(cached.stamp, first_stamp);
    assert_eq!(cached.rows.as_ptr(), first_ptr);
    assert_eq!(cached.total, total);

    assert!(panel.load_more_history());
    let second = panel.history_read();
    assert_eq!(second.offset, HISTORY_PAGE_SIZE);
    assert_eq!(second.rows.len(), HISTORY_PAGE_SIZE);
    assert_eq!(second.total, total);
    assert_eq!(second.rows[0].played_ms, 105);
    assert!(panel.load_more_history());
    let third = panel.history_read();
    assert_eq!(third.offset, HISTORY_PAGE_SIZE * 2);
    assert_eq!(third.rows.len(), 5);
    assert_eq!(third.rows[0].played_ms, 5);
    assert_eq!(third.rows.last().unwrap().played_ms, 1);
    assert!(!panel.load_more_history(), "no page older than the last");

    assert!(panel.newer_history());
    let back = panel.history_read();
    assert_eq!(back.offset, HISTORY_PAGE_SIZE);
    assert_eq!(back.rows[0].played_ms, 105);
    assert!(panel.newer_history());
    let newest = panel.history_read();
    assert_eq!(newest.offset, 0);
    assert_eq!(newest.rows[0].played_ms, total as i64);
    assert!(!panel.newer_history(), "nothing newer than the first page");

    // Leaving History and coming back reopens page 0 (newest plays).
    assert!(panel.load_more_history());
    assert_eq!(panel.history_read().offset, HISTORY_PAGE_SIZE);
    assert!(panel.select_sidebar_kind(SidebarKind::AllTracks, 0, ""));
    assert!(!panel.is_history());
    assert!(panel.select_sidebar_kind(SidebarKind::History, 0, ""));
    let reopened = panel.history_read();
    assert_eq!(reopened.offset, 0);
    assert_eq!(reopened.rows[0].played_ms, total as i64);
    assert!(!panel.newer_history());
}

#[test]
fn history_cache_invalidates_on_track_metadata_changes_and_reuses_unchanged_polls() {
    let fx = fixture("history-metadata");
    let id = add(&fx, "Alpha", "", false);
    let (mut panel, _engine) = panel(&fx);
    panel.tick();
    let history = panel
        .sidebar_lines()
        .into_iter()
        .find(|line| line.node.kind == SidebarKind::History)
        .expect("history node")
        .node;
    assert!(panel.select_sidebar(&history));
    {
        let hub = panel.hub().borrow();
        hub.services
            .library()
            .tracks()
            .record_play(id, Some(0), 1_000)
            .unwrap();
    }
    let first = panel.history_read();
    let first_stamp = first.stamp;
    let first_ptr = first.rows.as_ptr();
    assert_eq!(first.rows[0].track.title, "Alpha");
    assert_eq!(first.rows[0].track.bpm, Some(124.0));
    assert_eq!(first.rows[0].track.camelot, "");

    // A poll with no writes returns the same cached allocation and stamp.
    let unchanged = panel.history_read();
    assert_eq!(unchanged.stamp, first_stamp);
    assert_eq!(unchanged.rows.as_ptr(), first_ptr);

    // Analysis, rating and title edits all invalidate the cached history rows.
    {
        let hub = panel.hub().borrow();
        let tracks = hub.services.library().tracks();
        tracks.set_analysis(id, 128.0, "Am", "8A").unwrap();
        tracks.set_rating(id, 5).unwrap();
        let mut track = tracks.find_by_id(id).unwrap().unwrap();
        track.title = "Renamed".to_owned();
        tracks.update(&track).unwrap();
    }
    let changed = panel.history_read();
    assert_eq!(changed.rows[0].track.title, "Renamed");
    assert_eq!(changed.rows[0].track.bpm, Some(128.0));
    assert_eq!(changed.rows[0].track.camelot, "8A");
    assert_eq!(changed.rows[0].track.rating, 5);
    assert_ne!(changed.stamp, first_stamp);

    let changed_stamp = changed.stamp;
    let changed_ptr = changed.rows.as_ptr();
    let stable = panel.history_read();
    assert_eq!(stable.stamp, changed_stamp);
    assert_eq!(stable.rows.as_ptr(), changed_ptr);
}

#[test]
fn a_stale_history_track_leaves_an_error_status() {
    let fx = fixture("history-missing");
    let id = add(&fx, "Gone", "8A", false);
    let (mut panel, _engine) = panel(&fx);
    panel.tick();
    panel
        .hub()
        .borrow()
        .services
        .library()
        .tracks()
        .remove(id)
        .unwrap();
    assert!(panel.activate_history_track(id).is_err());
    assert!(panel.browser.status_is_error());
    assert!(
        panel.browser.status().contains("unknown track"),
        "{}",
        panel.browser.status()
    );
}

#[test]
fn arrow_keys_move_the_selection() {
    let fx = fixture("arrows");
    for title in ["A1", "A2", "A3", "A4"] {
        add(&fx, title, "", true);
    }
    let (mut panel, _engine) = panel(&fx);
    panel.tick();
    assert_eq!(panel.handle_key("down"), KeyOutcome::Moved);
    assert_eq!(panel.browser.selected_row(), Some(0));
    for _ in 0..5 {
        panel.handle_key("down");
    }
    assert_eq!(
        panel.browser.selected_row(),
        Some(3),
        "stops at the last row"
    );
    panel.handle_key("up");
    assert_eq!(panel.browser.selected_row(), Some(2));
}

#[test]
fn compatible_keys_are_tinted_against_the_loaded_reference() {
    let fx = fixture("tint");
    let reference = add(&fx, "Reference", "8A", true);
    add(&fx, "Adjacent", "9A", true);
    add(&fx, "Clash", "3B", true);
    add(&fx, "Unknown", "", true);
    let (mut panel, _engine) = panel(&fx);
    panel.tick();
    panel.load_track_id(0, reference).unwrap();
    panel.tick();

    let mut tints = Vec::new();
    let title_at = om_ui::library::columns()
        .iter()
        .position(|c| c.sort_field == Some("title"))
        .expect("title is a column");
    for row in 0..panel.row_count() {
        let view = panel.row(row).unwrap();
        tints.push((view.cells[title_at].clone(), view.compatible));
    }
    let tint_of = |title: &str| {
        tints
            .iter()
            .find(|(cell, _)| cell.contains(title))
            .map(|(_, c)| *c)
            .unwrap_or(false)
    };
    assert!(tint_of("Adjacent"), "9A is one step from 8A on the wheel");
    assert!(!tint_of("Clash"), "3B clashes with 8A");
    assert!(!tint_of("Unknown"), "no key, no tint");
}

#[test]
fn sidebar_starts_on_all_tracks_and_sorting_flips_on_a_second_click() {
    let fx = fixture("sort");
    add(&fx, "Zulu", "", true);
    add(&fx, "Alpha", "", true);
    let (mut panel, _engine) = panel(&fx);
    panel.tick();

    let lines = panel.sidebar_lines();
    assert_eq!(lines[0].node.kind, SidebarKind::AllTracks);
    assert!(lines[0].selected);
    assert!(panel.select_sidebar(&lines[0].node));

    let title_column = om_ui::library::columns()
        .iter()
        .find(|c| c.sort_field == Some("title"))
        .expect("title is sortable")
        .id;
    assert!(panel.sort_by_column(title_column));
    assert_eq!(panel.sort_indicator(), Some((title_column, true)));
    assert!(panel.sort_by_column(title_column));
    assert_eq!(panel.sort_indicator(), Some((title_column, false)));
}

#[test]
fn a_playlist_is_named_with_the_keys_filled_by_a_drop_and_emptied_with_remove() {
    let fx = fixture("playlist");
    add(&fx, "Alpha", "8A", false);
    add(&fx, "Bravo", "9A", false);
    let (mut panel, _engine) = panel(&fx);
    panel.tick();

    panel.begin_new_playlist();
    assert!(panel.is_typing());
    panel.set_name_text("Warm up");
    assert_eq!(panel.name_entry.as_ref().unwrap().prompt(), "New playlist");
    assert_eq!(panel.submit_name(), KeyOutcome::Edited);
    assert!(!panel.is_typing());
    let playlist = panel
        .browser
        .selected_playlist()
        .expect("the new playlist is shown");

    // A refused (blank) name keeps the box open, Escape closes it.
    panel.begin_new_playlist();
    panel.submit_name();
    assert!(panel.is_typing() && panel.browser.status_is_error());
    panel.cancel_name();
    assert!(!panel.is_typing());

    // Back on all tracks, drag Bravo onto the playlist.
    let all = panel.sidebar_lines()[0].node.clone();
    panel.select_sidebar(&all);
    panel.tick();
    let bravo = (0..panel.row_count())
        .filter_map(|row| panel.row(row))
        .find(|r| r.cells.iter().any(|c| c == "Bravo"))
        .expect("Bravo is listed");
    assert_eq!(panel.drop_on_playlist(playlist, &bravo.drag), Some(1));
    assert_eq!(
        panel.drop_on_playlist(playlist, &bravo.drag),
        Some(0),
        "the same track dropped twice joins once"
    );
    assert_eq!(panel.browser.status(), "Already in the playlist");
    assert_eq!(panel.drop_on_playlist(playlist, "some other drag"), None);

    let line = panel
        .sidebar_lines()
        .into_iter()
        .find(|l| l.node.playlist_id == playlist && l.node.label == "Warm up")
        .expect("the playlist is in the sidebar");
    panel.select_sidebar(&line.node);
    panel.tick();
    assert_eq!(panel.row_count(), 1);
    panel.select_row(0);
    assert_eq!(panel.remove_selected_from_playlist(), 1);
    assert_eq!(panel.row_count(), 0);
}

#[test]
fn a_controller_browses_the_table_and_loads_the_selected_track() {
    let fx = fixture("remote");
    for title in ["Alpha", "Bravo", "Charlie"] {
        add(&fx, title, "8A", true);
    }
    let (mut panel, engine) = panel(&fx);
    panel.tick();
    let remote = LibraryRemote::default();
    let send = |id: &str, value: f64| {
        assert!(remote.set_param(&id.parse::<ParamId>().unwrap(), value));
    };

    // The first move takes the first row; later ones add up and stop at the ends.
    send("library.browse", 1.0);
    remote.apply(&mut panel);
    assert_eq!(panel.browser.selected_row(), Some(0));
    assert_eq!(panel.browsed, 1, "the window is told to scroll");
    send("library.browse.down", 1.0);
    send("library.browse.down", 0.0);
    send("library.browse", 40.0);
    remote.apply(&mut panel);
    assert_eq!(panel.browser.selected_row(), Some(2));
    send("library.browse.up", 1.0);
    send("library.load.1", 0.0);
    remote.apply(&mut panel);
    assert_eq!(panel.browser.selected_row(), Some(1));
    assert!(!engine.deck(1).is_loaded(), "a release does not load");

    send("library.load.1", 1.0);
    remote.apply(&mut panel);
    assert!(engine.deck(1).is_loaded());
    assert!(!engine.deck(0).is_loaded());
}
