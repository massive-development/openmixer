//! Play history (migration 5): recorded plays, the bump on the track row, cascade delete, and an
//! upgrade of a schema-4 database copy that keeps its data.

use om_analysis::BeatGridModel;
use om_library::{
    core_migrations, current_schema_version, CueDao, CuePoint, Library, OpenMode, TrackRecord,
};

fn memory_library() -> Library {
    Library::open(":memory:", OpenMode::ReadWrite, core_migrations()).expect("open :memory:")
}

fn add_track(lib: &Library, path: &str) -> i64 {
    lib.tracks()
        .insert(&TrackRecord {
            path: path.into(),
            content_hash: format!("hash-{path}"),
            title: path.into(),
            play_count: 2,
            date_added_ms: 1000,
            ..Default::default()
        })
        .expect("insert track")
}

fn count(lib: &Library, sql: &str) -> i64 {
    lib.database()
        .connection()
        .query_row(sql, [], |row| row.get(0))
        .expect("count")
}

#[test]
fn record_play_inserts_history_and_bumps_track_columns() {
    let lib = memory_library();
    let id = add_track(&lib, "/m/a.wav");

    lib.tracks().record_play(id, Some(1), 5_000).expect("play");
    lib.tracks().record_play(id, None, 9_000).expect("play");

    let got = lib.tracks().find_by_id(id).unwrap().unwrap();
    assert_eq!(got.play_count, 4, "bumped from 2 by two plays");
    assert_eq!(got.last_played_ms, Some(9_000));

    let plays = lib.tracks().plays_for(id).expect("plays_for");
    assert_eq!(plays.len(), 2);
    assert_eq!(plays[0].played_ms, 9_000, "newest first");
    assert_eq!(plays[0].deck, None);
    assert_eq!(plays[1].played_ms, 5_000);
    assert_eq!(plays[1].deck, Some(1));
}

#[test]
fn recent_plays_are_newest_first_across_tracks_and_respect_limit() {
    let lib = memory_library();
    let a = add_track(&lib, "/m/a.wav");
    let b = add_track(&lib, "/m/b.wav");
    lib.tracks().record_play(a, Some(0), 100).unwrap();
    lib.tracks().record_play(b, Some(1), 300).unwrap();
    lib.tracks().record_play(a, Some(0), 200).unwrap();

    let recent = lib.tracks().recent_plays(2).expect("recent");
    let order: Vec<(i64, i64)> = recent.iter().map(|p| (p.track_id, p.played_ms)).collect();
    assert_eq!(order, vec![(b, 300), (a, 200)]);
    assert_eq!(lib.tracks().recent_plays(10).unwrap().len(), 3);
}

#[test]
fn recent_plays_with_tracks_joins_the_track_row() {
    let lib = memory_library();
    let a = add_track(&lib, "/m/a.wav");
    let b = add_track(&lib, "/m/b.wav");
    lib.tracks().record_play(a, Some(0), 100).unwrap();
    lib.tracks().record_play(b, Some(1), 300).unwrap();

    let rows = lib.tracks().recent_plays_with_tracks(10).expect("rows");
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].play.track_id, b);
    assert_eq!(rows[0].play.deck, Some(1));
    assert_eq!(rows[0].track.title, "/m/b.wav");
    assert_eq!(rows[1].track.id, a);
    assert_eq!(rows[1].play.played_ms, 100);

    let one = lib.tracks().recent_plays_with_tracks(1).unwrap();
    assert_eq!(one.len(), 1);
    assert_eq!(one[0].play.track_id, b);
    assert_eq!(lib.tracks().play_history_count().unwrap(), 2);

    let page = lib.tracks().recent_plays_with_tracks_page(1, 1).unwrap();
    assert_eq!(page.len(), 1);
    assert_eq!(page[0].play.track_id, a, "offset skips the newest play");
    assert!(lib
        .tracks()
        .recent_plays_with_tracks_page(10, 5)
        .unwrap()
        .is_empty());
}

#[test]
fn history_revision_is_lightweight_and_changes_on_plays_and_metadata_only() {
    let lib = memory_library();
    let id = add_track(&lib, "/m/a.wav");
    let before_reads = lib.tracks().history_revision().unwrap();
    // Reads do not change the revision.
    let _ = lib.tracks().recent_plays_with_tracks(10).unwrap();
    let _ = lib.tracks().play_history_count().unwrap();
    assert_eq!(lib.tracks().history_revision().unwrap(), before_reads);

    lib.tracks().record_play(id, Some(0), 100).unwrap();
    let after_play = lib.tracks().history_revision().unwrap();
    assert_ne!(after_play, before_reads);

    lib.tracks().set_rating(id, 5).unwrap();
    let after_rating = lib.tracks().history_revision().unwrap();
    assert_ne!(after_rating, after_play);

    lib.tracks().set_analysis(id, 128.0, "Am", "8A").unwrap();
    let after_analysis = lib.tracks().history_revision().unwrap();
    assert_ne!(after_analysis, after_rating);

    let mut track = lib.tracks().find_by_id(id).unwrap().unwrap();
    track.title = "Renamed".to_owned();
    lib.tracks().update(&track).unwrap();
    let after_title = lib.tracks().history_revision().unwrap();
    assert_ne!(after_title, after_analysis);

    // Unrelated library writes (playlists) do not invalidate the history cache.
    lib.playlists().create("Unrelated", None, false).unwrap();
    assert_eq!(lib.tracks().history_revision().unwrap(), after_title);
}

#[test]
fn history_revision_notices_another_connection_commit() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("shared.db");
    let path = path.to_str().expect("utf-8").to_owned();
    let first = Library::open(&path, OpenMode::ReadWrite, core_migrations()).unwrap();
    let before = first.tracks().history_revision().unwrap();
    let second = Library::open(&path, OpenMode::ReadWrite, core_migrations()).unwrap();
    add_track(&second, "/m/other.wav");
    let after = first.tracks().history_revision().unwrap();
    assert_ne!(after.revision, before.revision);
    assert_eq!(after.schema_version, before.schema_version);
}

#[test]
fn history_count_and_pages_ignore_orphan_play_rows() {
    let lib = memory_library();
    let id = add_track(&lib, "/m/a.wav");
    lib.tracks().record_play(id, Some(0), 1_000).unwrap();
    lib.database()
        .connection()
        .execute_batch(
            "PRAGMA foreign_keys = OFF;
             INSERT INTO play_history (track_id, played_ms, deck) VALUES (9999, 2_000, 0);
             PRAGMA foreign_keys = ON;",
        )
        .unwrap();
    assert_eq!(
        count(&lib, "SELECT COUNT(*) FROM play_history;"),
        2,
        "the orphan row is really in the table"
    );
    assert_eq!(lib.tracks().play_history_count().unwrap(), 1);
    let rows = lib.tracks().recent_plays_with_tracks_page(100, 0).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].track.id, id);
    assert!(lib
        .tracks()
        .recent_plays_with_tracks_page(100, 100)
        .unwrap()
        .is_empty());
}

#[test]
fn recent_play_history_has_an_index_for_the_history_order() {
    let lib = memory_library();
    let indexes: Vec<String> = lib
        .database()
        .connection()
        .prepare("SELECT name FROM pragma_index_list('play_history');")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(|name| name.unwrap())
        .collect();
    assert!(
        indexes.iter().any(|name| name == "idx_play_history_recent"),
        "{indexes:?}"
    );
}

#[test]
fn plays_for_only_returns_that_track() {
    let lib = memory_library();
    let a = add_track(&lib, "/m/a.wav");
    let b = add_track(&lib, "/m/b.wav");
    lib.tracks().record_play(a, None, 1).unwrap();
    assert!(lib.tracks().plays_for(b).unwrap().is_empty());
}

#[test]
fn history_rows_carry_colour_and_grid_after_upgrading_from_schema_nine() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("v9.db");
    let path = path.to_str().expect("utf-8");
    let grid = BeatGridModel::constant(126.0, 44_100.0, 0.0, 4);
    {
        // The schema already released: colour and grid columns, no history index or revision.
        let lib = Library::open(path, OpenMode::ReadWrite, &core_migrations()[..9]).expect("v9");
        let id = add_track(&lib, "/m/a.wav");
        lib.tracks()
            .set_colour_and_grid(id, 0xffff_0000, Some(&grid))
            .expect("colour and grid");
        lib.tracks().record_play(id, Some(0), 100).expect("play");
    }

    let lib = Library::open(path, OpenMode::ReadWrite, core_migrations()).expect("upgrade");
    let rows = lib.tracks().recent_plays_with_tracks(10).expect("rows");

    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].track.colour_argb, 0xffff_0000);
    assert_eq!(rows[0].track.beat_grid, Some(grid));
    // Schema 14 marked the row with a grid as imported, which the revision counts.
    assert_eq!(lib.tracks().history_revision().unwrap().revision, 1);
}

#[test]
fn unknown_track_records_nothing() {
    let lib = memory_library();
    assert!(lib.tracks().record_play(999, Some(0), 1).is_err());
    assert_eq!(count(&lib, "SELECT COUNT(*) FROM play_history;"), 0);
}

#[test]
fn deleting_a_track_removes_its_history() {
    let lib = memory_library();
    let id = add_track(&lib, "/m/a.wav");
    lib.tracks().record_play(id, Some(0), 1).unwrap();
    lib.tracks().remove(id).expect("remove");
    assert_eq!(count(&lib, "SELECT COUNT(*) FROM play_history;"), 0);
}

#[test]
fn schema_four_copy_upgrades_to_latest_and_keeps_its_data() {
    let dir = tempfile::tempdir().expect("tempdir");
    let v4 = dir.path().join("v4.db");
    let v4_path = v4.to_str().expect("utf-8").to_owned();
    {
        // A database as the previous build left it: migrations 1 to 4 only.
        let lib =
            Library::open(&v4_path, OpenMode::ReadWrite, &core_migrations()[..4]).expect("open v4");
        lib.database()
            .exec(
                "INSERT INTO tracks (path, content_hash, title, play_count, date_added_ms) \
                 VALUES ('/m/kept.wav', 'hash-/m/kept.wav', '/m/kept.wav', 2, 1000);",
            )
            .unwrap();
        let id = lib.database().last_insert_rowid();
        lib.tracks().set_rating(id, 5).unwrap();
        lib.cues()
            .set_cue(&CuePoint {
                track_id: id,
                slot: 2,
                position_frames: 44_100,
                colour_argb: 0,
                label: "drop".into(),
            })
            .unwrap();
        assert_eq!(current_schema_version(lib.database()).unwrap(), 4);
    }

    // The upgrade runs on a copy, as a user would keep the original file aside.
    let copy = dir.path().join("copy.db");
    std::fs::copy(&v4, &copy).expect("copy");
    let copy_path = copy.to_str().expect("utf-8").to_owned();
    let lib = Library::open(&copy_path, OpenMode::ReadWrite, core_migrations()).expect("upgrade");

    let latest = i64::from(core_migrations().last().unwrap().version);
    assert_eq!(current_schema_version(lib.database()).unwrap(), latest);
    let kept = lib.tracks().all().unwrap();
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].path, "/m/kept.wav");
    assert_eq!(kept[0].rating, 5);
    assert_eq!(kept[0].play_count, 2);
    assert_eq!(
        CueDao::new(lib.database()).cues(kept[0].id).unwrap().len(),
        1
    );
    assert_eq!(count(&lib, "SELECT COUNT(*) FROM play_history;"), 0);

    lib.tracks()
        .record_play(kept[0].id, Some(0), 42)
        .expect("new table is usable");
    assert_eq!(lib.tracks().recent_plays(5).unwrap().len(), 1);
}
