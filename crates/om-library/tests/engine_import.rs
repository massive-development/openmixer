//! Engine DJ importer end to end: the databases are generated here from the public descriptions
//! named in docs/features/engine-import.md. No data from a real library.

use om_library::{
    core_migrations, import_library_file, EngineImporter, ImportReport, ImportSource,
    ImportedLibrary, ImportedPlaylist, Library, LibraryImporter, LibraryImporterRegistry, OpenMode,
    TrackRecord,
};
use proptest::prelude::*;
use rusqlite::Connection;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

const OWN: &str = "11111111-own";
const DESKTOP: &str = "22222222-desktop";

const TRACK_COLUMNS: &str = "id INTEGER PRIMARY KEY, path TEXT, title TEXT, artist TEXT, \
    album TEXT, genre TEXT, comment TEXT, year INTEGER, length INTEGER, bpm INTEGER, \
    bpmAnalyzed REAL, rating INTEGER, streamingSource TEXT, originDatabaseUuid TEXT, \
    originTrackId INTEGER";
const PLAYLIST_TABLES: &str = "
    CREATE TABLE Playlist (id INTEGER PRIMARY KEY, title TEXT, parentListId INTEGER,
        nextListId INTEGER);
    CREATE TABLE PlaylistEntity (id INTEGER PRIMARY KEY, listId INTEGER, trackId INTEGER,
        databaseUuid TEXT, nextEntityId INTEGER);";
const PERFORMANCE_COLUMNS: &str = "beatData BLOB, quickCues BLOB, loops BLOB";

/// A drive (the temporary folder) with `Engine Library` and `Music`.
struct Drive {
    dir: TempDir,
}

impl Drive {
    fn empty() -> Self {
        let dir = TempDir::new().unwrap();
        fs::create_dir_all(dir.path().join("Engine Library/Database2")).unwrap();
        fs::create_dir_all(dir.path().join("Music")).unwrap();
        Self { dir }
    }

    /// Schema 3: performance data has its own table.
    fn new() -> Self {
        Self::version(3, 0, 1)
    }

    fn version(major: i64, minor: i64, patch: i64) -> Self {
        let drive = Self::empty();
        let performance = if major < 3 {
            format!("CREATE TABLE Track ({TRACK_COLUMNS}, {PERFORMANCE_COLUMNS});")
        } else {
            format!(
                "CREATE TABLE Track ({TRACK_COLUMNS});
                 CREATE TABLE PerformanceData (trackId INTEGER PRIMARY KEY, {PERFORMANCE_COLUMNS});"
            )
        };
        drive.sql(&performance);
        drive.sql(PLAYLIST_TABLES);
        drive.sql(&format!(
            "CREATE TABLE Smartlist (listUuid TEXT);
             CREATE TABLE Information (id INTEGER PRIMARY KEY, uuid TEXT,
                schemaVersionMajor INTEGER, schemaVersionMinor INTEGER, schemaVersionPatch INTEGER);
             INSERT INTO Information VALUES (1, '{OWN}', {major}, {minor}, {patch});"
        ));
        drive
    }

    fn folder(&self) -> PathBuf {
        self.dir.path().join("Engine Library")
    }

    fn database(&self) -> PathBuf {
        self.folder().join("Database2/m.db")
    }

    fn connection(&self) -> Connection {
        Connection::open(self.database()).unwrap()
    }

    fn sql(&self, sql: &str) {
        self.connection().execute_batch(sql).unwrap();
    }

    /// Track `id` is the existing file `Music/<name>`, titled `name`.
    fn add_track(&self, id: i64, name: &str) {
        fs::write(self.music(name), "").unwrap();
        self.add_path(id, &format!("../Music/{name}"), name);
    }

    fn add_path(&self, id: i64, path: &str, title: &str) {
        let sql = "INSERT INTO Track (id, path, title) VALUES (?1, ?2, ?3)";
        self.connection().execute(sql, (id, path, title)).unwrap();
    }

    fn add_tracks(&self, names: &[&str]) {
        for (id, name) in (1..).zip(names) {
            self.add_track(id, name);
        }
    }

    fn music(&self, name: &str) -> PathBuf {
        self.dir.path().join("Music").join(name)
    }

    fn try_parse(&self) -> Result<(ImportedLibrary, ImportReport), String> {
        let (mut data, mut report) = Default::default();
        let source = ImportSource::new(self.folder());
        match EngineImporter.parse(&source, &mut data, &mut report) {
            Ok(()) => Ok((data, report)),
            Err(e) => Err(e.to_string()),
        }
    }

    fn parse(&self) -> (ImportedLibrary, ImportReport) {
        self.try_parse().unwrap()
    }

    /// Every file below the drive with its contents.
    fn files(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        let entries = walkdir::WalkDir::new(self.dir.path()).into_iter();
        entries
            .map(|e| e.unwrap().into_path())
            .filter(|p| p.is_file())
            .map(|p| (p.clone(), fs::read(p).unwrap()))
            .collect()
    }
}

fn memory_library() -> Library {
    Library::open(":memory:", OpenMode::ReadWrite, core_migrations()).unwrap()
}

fn import(lib: &Library, path: &Path) -> Result<ImportReport, String> {
    let mut report = ImportReport::default();
    let registry = LibraryImporterRegistry::with_defaults();
    match import_library_file(lib, &registry, path, &mut report) {
        Ok(()) => Ok(report),
        Err(e) => Err(e.to_string()),
    }
}

fn stored(lib: &Library, path: &Path) -> TrackRecord {
    let found = lib.tracks().find_by_path(&path.to_string_lossy()).unwrap();
    found.expect("track imported")
}

fn noted(report: &ImportReport, text: &str) -> bool {
    report.messages.iter().any(|m| m.contains(text))
}

/// `Name[child child]` for folders, `Name(key key)` for playlists.
fn outline(playlists: &[ImportedPlaylist]) -> String {
    let one = |p: &ImportedPlaylist| match p.is_folder {
        true => format!("{}[{}]", p.name, outline(&p.children)),
        false => format!("{}({})", p.name, p.track_keys.join(" ")),
    };
    playlists.iter().map(one).collect::<Vec<_>>().join(" ")
}

// ---- Tracks ----

#[test]
fn track_fields_come_from_the_database() {
    let drive = Drive::new();
    let name = "N\u{e4}cht \u{1f3b5}.mp3";
    drive.add_track(7, name);
    drive.sql(
        "UPDATE Track SET title = 'Night', artist = 'Artist', album = 'Album', genre = 'House',
         comment = 'Peak', year = 2019, length = 225, bpm = 64, bpmAnalyzed = 127.98, rating = 80",
    );
    let lib = memory_library();
    let report = import(&lib, &drive.folder()).unwrap();
    assert_eq!((report.tracks_added, report.errors), (1, 0), "{report:?}");
    let r = stored(&lib, &drive.music(name));
    assert_eq!((r.title.as_str(), r.artist.as_str()), ("Night", "Artist"));
    assert_eq!((r.album.as_str(), r.genre.as_str()), ("Album", "House"));
    assert_eq!((r.comment.as_str(), r.year), ("Peak", 2019));
    assert_eq!((r.duration_sec, r.bpm, r.rating), (225.0, Some(127.98), 4));
}

#[test]
fn ratings_are_twenty_points_a_star() {
    let drive = Drive::new();
    for (id, rating) in (1..).zip([-20, 0, 19, 20, 59, 100, 5000]) {
        drive.add_track(id, &format!("{id}.mp3"));
        drive.sql(&format!(
            "UPDATE Track SET rating = {rating} WHERE id = {id}"
        ));
    }
    let (data, _) = drive.parse();
    let stars: Vec<i32> = data.tracks.iter().map(|t| t.record.rating).collect();
    assert_eq!(stars, [0, 0, 0, 1, 2, 5, 5]);
}

#[test]
fn the_rounded_bpm_fills_in_for_a_missing_one() {
    let drive = Drive::new();
    drive.add_tracks(&["a.mp3", "b.mp3"]);
    drive.sql("UPDATE Track SET bpm = 128, bpmAnalyzed = 0 WHERE id = 1");
    let (data, _) = drive.parse();
    assert_eq!(data.tracks[0].record.bpm, Some(128.0));
    assert_eq!(data.tracks[1].record.bpm, None);
}

#[test]
fn junk_values_are_absent() {
    let drive = Drive::new();
    drive.add_tracks(&["a.mp3", "b.mp3"]);
    drive.sql(
        "UPDATE Track SET title = x'ff', artist = CAST(x'ff' AS TEXT), album = 'ok',
            comment = printf('%.*c', 100000, 'x'), year = 99999, length = -5,
            bpmAnalyzed = 9e999, bpm = 'fast', rating = 'high' WHERE id = 1",
    );
    let (data, report) = drive.parse();
    let r = &data.tracks[0].record;
    assert_eq!(
        (r.title.as_str(), r.artist.as_str(), r.comment.as_str()),
        ("", "", "")
    );
    assert_eq!((r.album.as_str(), r.year, r.duration_sec), ("ok", 0, 0.0));
    assert_eq!((r.bpm, r.rating), (None, 0));
    assert_eq!((data.tracks.len(), report.errors), (2, 3), "{report:?}");
}

#[test]
fn unusable_tracks_are_counted_and_the_rest_imported() {
    let drive = Drive::new();
    drive.add_track(1, "a.mp3");
    let climbing = format!("{}etc/passwd", "../".repeat(60));
    let back_climbing = format!("{}b", "..\\".repeat(60));
    for (id, path) in (2..).zip(["", "/etc/passwd", "C:/a.mp3", &climbing, &back_climbing]) {
        drive.add_path(id, path, "bad");
    }
    drive.sql(
        "INSERT INTO Track (id, path) VALUES (20, NULL), (21, x'41');
         INSERT INTO Track (id, path, streamingSource) VALUES (22, '../Music/s', 'Service')",
    );
    let (data, report) = drive.parse();
    assert_eq!(
        (data.tracks.len(), report.tracks_skipped),
        (1, 8),
        "{report:?}"
    );
    assert_eq!(data.tracks[0].record.title, "a.mp3");
}

#[test]
fn malformed_streaming_flags_are_not_imported_as_local() {
    let drive = Drive::new();
    drive.add_tracks(&["a.mp3", "b.mp3", "c.mp3", "d.mp3", "e.mp3"]);
    drive.sql(
        "UPDATE Track SET streamingSource = 'Service' WHERE id = 1;
         UPDATE Track SET streamingSource = x'00' WHERE id = 2;
         UPDATE Track SET streamingSource = CAST(x'ff' AS TEXT) WHERE id = 3;
         UPDATE Track SET streamingSource = printf('%.*c', 70000, 'x') WHERE id = 4;",
    );
    let (data, report) = drive.parse();
    assert_eq!(
        (data.tracks.len(), report.tracks_skipped, report.errors),
        (1, 4, 3),
        "{report:?}"
    );
    assert_eq!(data.tracks[0].record.title, "e.mp3");
    assert!(noted(&report, "unusable streamingSource of track 2"));
}

#[test]
fn existing_files_show_where_paths_start() {
    let drive = Drive::new();
    drive.add_path(1, "../../Music/a.mp3", "a");
    drive.add_path(2, "../../Music/gone.mp3", "gone");
    fs::write(drive.music("a.mp3"), "").unwrap();
    let (data, report) = drive.parse();
    let expected = drive.music("a.mp3");
    assert_eq!(data.tracks[0].record.path, expected.to_string_lossy());
    assert_eq!(report.errors, 0);
}

#[test]
fn a_library_without_its_files_is_imported_with_a_warning() {
    let drive = Drive::new();
    drive.add_path(1, "../Music/gone.mp3", "gone");
    let (data, report) = drive.parse();
    let expected = drive.music("gone.mp3");
    assert_eq!(data.tracks[0].record.path, expected.to_string_lossy());
    assert!(report.errors == 1 && noted(&report, "none of the checked files"));
}

// ---- Playlists ----

#[test]
fn playlists_keep_their_nesting_and_order() {
    let drive = Drive::new();
    drive.add_tracks(&["a.mp3", "b.mp3", "c.mp3"]);
    // Warm-up, Sets (own track, Late, Early); the ids run against the order.
    drive.sql(&format!(
        "INSERT INTO Playlist VALUES (1, 'Sets', 0, 0), (2, 'Warm-up', 0, 1),
            (3, 'Early', 1, 0), (4, 'Late', 1, 3);
         INSERT INTO PlaylistEntity VALUES (1, 2, 1, '{OWN}', 0), (2, 2, 3, '{OWN}', 1),
            (3, 2, 2, '{OWN}', 2), (4, 1, 1, '{OWN}', 0), (5, 4, 2, '{OWN}', 0);"
    ));
    let lib = memory_library();
    let report = import(&lib, &drive.folder()).unwrap();
    assert_eq!((report.errors, report.entries_added), (0, 5), "{report:?}");
    let (data, _) = drive.parse();
    assert_eq!(
        outline(&data.playlists),
        "Warm-up(2 3 1) Sets[Sets(1) Late(2) Early()]"
    );
    let top = lib.playlists().children(None).unwrap();
    let names: Vec<_> = top.iter().map(|p| (p.name.as_str(), p.is_folder)).collect();
    assert_eq!(names, [("Warm-up", false), ("Sets", true)]);
    let again = import(&lib, &drive.folder()).unwrap();
    assert_eq!((again.playlists_created, again.entries_added), (0, 0));
}

#[test]
fn entries_on_a_copied_library_use_the_original_ids() {
    let drive = Drive::new();
    drive.add_tracks(&["a.mp3", "b.mp3"]);
    // Track 2 came from this database as track 1; an entry naming this database and track 1
    // means track 2.
    drive.sql(&format!(
        "UPDATE Track SET originDatabaseUuid = '{OWN}', originTrackId = 1 WHERE id = 2;
         INSERT INTO Playlist VALUES (1, 'P', 0, 0);
         INSERT INTO PlaylistEntity VALUES (1, 1, 1, '{DESKTOP}', 2), (2, 1, 1, '{OWN}', 3),
            (3, 1, 1, '0', 4), (4, 1, 1, '', 5), (5, 1, 1, 'elsewhere', 6),
            (6, 1, 9, '{OWN}', 0);"
    ));
    let (data, report) = drive.parse();
    // "0" (left by the update from version 1) and empty name this database too.
    assert_eq!(outline(&data.playlists), "P(2 1 1)");
    assert_eq!((report.entries_skipped, report.errors), (3, 0));
}

#[test]
fn damaged_playlist_trees_end_and_are_counted() {
    let drive = Drive::new();
    drive.add_tracks(&["a.mp3", "b.mp3"]);
    // Two lists that are each other's parent, one without a parent, one without a name, and
    // entries in a loop and in no list.
    drive.sql(&format!(
        "INSERT INTO Playlist VALUES (1, 'Good', 0, 0), (2, 'X', 3, 0), (3, 'Y', 2, 0),
            (4, 'Orphan', 99, 0), (5, ' ', 0, 0);
         INSERT INTO PlaylistEntity VALUES (1, 1, 1, '{OWN}', 2), (2, 1, 2, '{OWN}', 1),
            (3, 77, 1, '{OWN}', 0);"
    ));
    let (data, report) = drive.parse();
    assert_eq!(outline(&data.playlists), "Good(1 2)");
    assert_eq!(
        (report.errors, report.entries_skipped),
        (5, 1),
        "{report:?}"
    );
    assert!(noted(&report, "the order of Good is damaged"));
    assert!(noted(&report, "3 playlists have no usable parent"));
}

#[test]
fn a_loop_reachable_from_the_start_is_a_damaged_order() {
    let drive = Drive::new();
    drive.add_tracks(&["a.mp3", "b.mp3", "c.mp3"]);
    drive.sql(&format!(
        "INSERT INTO Playlist VALUES (1, 'P', 0, 0);
         INSERT INTO PlaylistEntity VALUES (1, 1, 1, '{OWN}', 2), (2, 1, 2, '{OWN}', 3),
            (3, 1, 3, '{OWN}', 2);"
    ));
    let (data, report) = drive.parse();
    assert_eq!(outline(&data.playlists), "P(1 2 3)");
    assert_eq!(report.errors, 1, "{report:?}");
    assert!(noted(&report, "the order of P is damaged"));
}

#[test]
fn very_deep_playlists_are_cut_off() {
    let drive = Drive::new();
    let rows = (1..=5000).map(|i| format!("({i}, 'L{i}', {}, 0)", i - 1));
    let rows = rows.collect::<Vec<_>>().join(",");
    drive.sql(&format!("INSERT INTO Playlist VALUES {rows}"));
    let (data, report) = drive.parse();
    assert_eq!((data.playlists.len(), report.errors), (1, 5000 - 32));
    assert!(noted(&report, "nested deeper than 32 levels"));
    assert!(!noted(&report, "no usable parent"), "{report:?}");
}

// ---- Play history ----

/// `hm.db` with its own copy of each played track, spelled as the descriptions spell it.
const HISTORY_TABLES: &str = "
    CREATE TABLE Track (id INTEGER PRIMARY KEY, title TEXT, originDatabaseUuid TEXT,
        originTrackId INTEGER);
    CREATE TABLE Historylist (id INTEGER PRIMARY KEY, startTime INTEGER);
    CREATE TABLE HistorylistEntity (id INTEGER PRIMARY KEY, listId INTEGER, trackId INTEGER,
        startTime INTEGER);";

impl Drive {
    fn history(&self, sql: &str) {
        let path = self.folder().join("Database2/hm.db");
        let connection = Connection::open(path).unwrap();
        connection.execute_batch(sql).unwrap();
    }

    /// Tracks `a` and `b`, copied here from the desktop library where they were 11 and 12.
    fn played() -> Self {
        let drive = Self::new();
        drive.add_tracks(&["a.mp3", "b.mp3"]);
        drive.sql(&format!(
            "UPDATE Track SET originDatabaseUuid = '{DESKTOP}', originTrackId = id + 10"
        ));
        drive.history(HISTORY_TABLES);
        drive
    }
}

fn plays(data: &ImportedLibrary) -> Vec<(i32, Option<i64>)> {
    let records = data.tracks.iter().map(|t| &t.record);
    records.map(|r| (r.play_count, r.last_played_ms)).collect()
}

#[test]
fn history_entries_become_play_counts_and_last_played() {
    let drive = Drive::played();
    // History ids are its own; only the origin links them.
    drive.history(&format!(
        "INSERT INTO Track VALUES (1, 'b', '{DESKTOP}', 12), (2, 'a', '{DESKTOP}', 11),
             (3, 'gone', '{DESKTOP}', 99), (4, 'junk', '0', 1), (5, 'own', '{OWN}', 1);
         INSERT INTO HistorylistEntity VALUES (1, 1, 2, 1700000000), (2, 1, 2, 1600000000),
             (3, 2, 1, 0), (4, 2, 3, 1700000000), (5, 2, 4, 1700000000), (6, 2, 9, 1),
             (7, 3, 5, 'soon');"
    ));
    let (data, report) = drive.parse();
    // `a`: two plays and one by its own id; `b`: one play on an unset clock.
    assert_eq!(
        plays(&data),
        [(3, Some(1_700_000_000_000)), (1, None)],
        "{report:?}"
    );
    assert!(noted(&report, "3 plays are of tracks"), "{report:?}");
    assert_eq!(report.errors, 0);
}

#[test]
fn imported_plays_reach_the_library_and_nothing_is_written() {
    let drive = Drive::played();
    drive.history(&format!(
        "INSERT INTO Track VALUES (1, 'a', '{DESKTOP}', 11);
         INSERT INTO HistorylistEntity VALUES (1, 1, 1, 1700000000);"
    ));
    let before = drive.files();
    let lib = memory_library();
    import(&lib, &drive.folder()).unwrap();
    let r = stored(&lib, &drive.music("a.mp3"));
    assert_eq!(
        (r.play_count, r.last_played_ms),
        (1, Some(1_700_000_000_000))
    );
    assert_eq!(drive.files(), before);
}

#[test]
fn history_sessions_become_playlists_once() {
    let drive = Drive::played();
    drive.history(&format!(
        "INSERT INTO Track VALUES (1, 'a', '{DESKTOP}', 11), (2, 'b', '{DESKTOP}', 12);
         INSERT INTO Historylist VALUES (1, 1700000000), (2, 0);
         INSERT INTO HistorylistEntity VALUES (1, 1, 1, 1700000200), (2, 1, 2, 1700000100),
             (3, 1, 1, 1700000300), (4, 2, 1, 0), (5, 3, 9, 1700000000);"
    ));
    let (data, _) = drive.parse();
    let folder = &data.playlists[0];
    assert_eq!(folder.name, "Engine DJ history");
    let sessions: Vec<(&str, &[String])> = folder
        .children
        .iter()
        .map(|p| (p.name.as_str(), p.track_keys.as_slice()))
        .collect();
    // In time order; a session of unknown tracks only is not made.
    let key = |id: &str| id.to_owned();
    assert_eq!(
        sessions,
        [
            (
                "2023-11-14 22:13:20 UTC",
                &[key("2"), key("1"), key("1")][..]
            ),
            ("Session 2", &[key("1")][..]),
        ]
    );
    let lib = memory_library();
    let first = import(&lib, &drive.folder()).unwrap();
    assert_eq!((first.playlists_created, first.entries_added), (3, 3));
    let again = import(&lib, &drive.folder()).unwrap();
    assert_eq!((again.playlists_created, again.entries_added), (0, 0));
}

#[test]
fn a_known_path_is_merged_and_keeps_its_own_values() {
    let drive = Drive::played();
    drive.history(&format!(
        "INSERT INTO Track VALUES (1, 'a', '{DESKTOP}', 11);
         INSERT INTO HistorylistEntity VALUES (1, 1, 1, 1700000000);"
    ));
    let lib = memory_library();
    let path = drive.music("a.mp3");
    let mine = TrackRecord {
        path: path.to_string_lossy().into_owned(),
        title: "Mine".to_owned(),
        play_count: 7,
        ..TrackRecord::default()
    };
    lib.tracks().insert(&mine).unwrap();
    for expected in [(1, 1), (0, 2)] {
        let report = import(&lib, &drive.folder()).unwrap();
        assert_eq!((report.tracks_added, report.tracks_merged), expected);
    }
    let r = stored(&lib, &path);
    assert_eq!((r.title.as_str(), r.play_count), ("Mine", 7));
    assert_eq!(r.last_played_ms, Some(1_700_000_000_000));
}

#[test]
fn an_unreadable_history_is_reported_and_the_tracks_still_import() {
    for sql in [
        "DROP TABLE Track; CREATE TABLE Track (id INTEGER PRIMARY KEY)",
        "DROP TABLE HistorylistEntity",
    ] {
        let drive = Drive::played();
        drive.history(sql);
        let (data, report) = drive.parse();
        assert_eq!(plays(&data), [(0, None), (0, None)]);
        assert_eq!(report.errors, 1, "{report:?}");
        assert!(noted(&report, "play history was not read"), "{report:?}");
    }
    let drive = Drive::played();
    fs::write(drive.folder().join("Database2/hm.db"), "not a database").unwrap();
    let (data, report) = drive.parse();
    assert_eq!((data.tracks.len(), report.errors), (2, 1), "{report:?}");
}

// ---- What is left out ----

#[test]
fn unread_parts_are_reported_not_guessed() {
    let drive = Drive::new();
    drive.add_tracks(&["a.mp3", "b.mp3", "c.mp3"]);
    drive.sql(
        "INSERT INTO PerformanceData VALUES (1, x'00', x'00ffffffff', NULL), (2, x'00', x'', NULL),
            (3, NULL, NULL, zeroblob(100000));
         INSERT INTO Smartlist VALUES ('x');",
    );
    let (data, report) = drive.parse();
    assert!(data.tracks.iter().all(|t| t.cues.is_empty()));
    assert!(noted(&report, "cues and loops of 2 tracks"), "{report:?}");
    assert!(noted(&report, "1 smart playlists"));
}

// ---- Versions and layouts ----

#[test]
fn the_described_and_older_versions_are_read() {
    for (major, minor, patch) in [(3, 0, 1), (3, 0, 2), (3, 9, 0), (2, 0, 0)] {
        let drive = Drive::version(major, minor, patch);
        drive.add_tracks(&["a.mp3"]);
        let quick_cues = match major {
            2 => "UPDATE Track SET quickCues = x'01'",
            _ => "INSERT INTO PerformanceData (trackId, quickCues) VALUES (1, x'01')",
        };
        drive.sql(quick_cues);
        let (data, report) = drive.parse();
        assert_eq!(
            (data.tracks.len(), report.errors),
            (1, 0),
            "{major}.{minor}"
        );
        assert!(
            noted(&report, "cues and loops of 1 tracks"),
            "{major}.{minor}"
        );
    }
}

#[test]
fn unknown_versions_are_refused() {
    for (value, message) in [
        ("4", "4.0"),
        ("1", "1.0"),
        ("0", "0.0"),
        ("NULL", "no version"),
        ("'x'", "no version"),
    ] {
        let drive = Drive::new();
        drive.sql(&format!(
            "UPDATE Information SET schemaVersionMajor = {value}"
        ));
        let error = drive.try_parse().unwrap_err();
        assert!(
            error.contains("Unsupported") && error.contains(message),
            "{error}"
        );
    }
    let drive = Drive::new();
    drive.sql("DELETE FROM Information");
    assert!(drive.try_parse().unwrap_err().contains("no version"));
}

#[test]
fn missing_tables_and_columns_are_named() {
    for (change, missing) in [
        ("DROP TABLE Information", "Information.id"),
        ("DROP TABLE Track", "Track.id"),
        ("ALTER TABLE Track DROP COLUMN path", "Track.path"),
        ("DROP TABLE Playlist", "Playlist.id"),
        (
            "ALTER TABLE Playlist DROP COLUMN nextListId",
            "Playlist.nextListId",
        ),
        ("DROP TABLE PlaylistEntity", "PlaylistEntity.id"),
        (
            "ALTER TABLE PlaylistEntity DROP COLUMN trackId",
            "PlaylistEntity.trackId",
        ),
    ] {
        let drive = Drive::new();
        drive.sql(change);
        let lib = memory_library();
        let error = import(&lib, &drive.folder()).unwrap_err();
        assert!(
            error.contains("Unsupported") && error.contains(missing),
            "{error}"
        );
    }
}

#[test]
fn missing_optional_columns_are_empty() {
    let drive = Drive::new();
    drive.add_tracks(&["a.mp3"]);
    for column in [
        "genre",
        "rating",
        "streamingSource",
        "originTrackId",
        "bpmAnalyzed",
    ] {
        drive.sql(&format!("ALTER TABLE Track DROP COLUMN {column}"));
    }
    drive.sql("DROP TABLE Smartlist; DROP TABLE PerformanceData;");
    let (data, report) = drive.parse();
    assert_eq!(
        (data.tracks[0].record.title.as_str(), report.errors),
        ("a.mp3", 0)
    );
}

/// The body of a view or computed column would run inside the import.
#[test]
fn views_and_computed_columns_are_not_read() {
    let endless =
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n) SELECT i AS id, \
                   'x' AS path FROM n";
    let drive = Drive::new();
    drive.sql(&format!("DROP TABLE Track; CREATE VIEW Track AS {endless}"));
    assert!(drive.try_parse().unwrap_err().contains("Track.id"));
    let drive = Drive::new();
    drive.sql(
        "DROP TABLE Track;
         CREATE TABLE Track (id INTEGER PRIMARY KEY, path TEXT AS (hex(zeroblob(9000000))));
         INSERT INTO Track (id) VALUES (1);",
    );
    assert!(drive.try_parse().unwrap_err().contains("Track.path"));
}

// ---- Choosing the library ----

#[test]
fn the_folder_the_database_folder_or_the_file_can_be_chosen() {
    let drive = Drive::new();
    drive.add_tracks(&["a.mp3"]);
    fs::create_dir_all(drive.dir.path().join("sub")).unwrap();
    let base = drive.dir.path();
    for chosen in [
        base.join("Engine Library"),
        base.join("Engine Library/Database2"),
        base.join("Engine Library/Database2/m.db"),
        base.join("sub/../Engine Library"),
        base.join("Engine Library/Database2/.."),
    ] {
        let lib = memory_library();
        let report = import(&lib, &chosen).unwrap();
        assert_eq!(report.tracks_added, 1, "{}", chosen.display());
        stored(&lib, &drive.music("a.mp3"));
    }
}

#[test]
fn a_folder_without_a_database_changes_nothing() {
    let drive = Drive::empty();
    let lib = memory_library();
    assert!(import(&lib, &drive.folder()).unwrap_err().contains("m.db"));
    let other = import(&lib, drive.dir.path()).unwrap_err();
    assert!(other.contains("Unrecognised"), "{other}");
    fs::write(drive.dir.path().join("m.db"), "").unwrap();
    let other = import(&lib, &drive.dir.path().join("m.db")).unwrap_err();
    assert!(other.contains("Unrecognised"), "{other}");
    assert_eq!(lib.tracks().count().unwrap(), 0);
    assert_eq!(drive.files().len(), 1, "nothing was created");
}

#[test]
fn a_version_1_library_gets_its_own_error() {
    let drive = Drive::empty();
    let old = drive.folder().join("m.db");
    fs::write(&old, "").unwrap();
    for chosen in [drive.folder(), old] {
        let error = import(&memory_library(), &chosen).unwrap_err();
        assert!(error.contains("Engine Prime 1"), "{error}");
    }
}

// ---- Safe reading ----

#[test]
fn an_import_leaves_the_folder_as_it_was() {
    let drive = Drive::new();
    drive.add_tracks(&["a.mp3"]);
    let before = drive.files();
    drive.parse();
    assert_eq!(drive.files(), before);
}

/// Engine DJ is running: its last changes are only in the log.
#[test]
fn changes_still_in_the_log_are_read_and_nothing_is_written() {
    let drive = Drive::new();
    let engine = drive.connection();
    let wal = "PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0;";
    engine.execute_batch(wal).unwrap();
    drive_insert(&engine);
    let before = drive.files();
    assert_eq!(before.len(), 3, "database, -wal and -shm");
    let (data, report) = drive.parse();
    assert_eq!((data.tracks.len(), report.errors), (1, 1), "{report:?}");
    assert_eq!(drive.files(), before);
}

/// Engine DJ or the computer crashed: a log without its index, which SQLite would recover.
#[test]
fn a_log_left_by_a_crash_is_recovered_in_the_copy_only() {
    let live = Drive::new();
    let engine = live.connection();
    let wal = "PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0;";
    engine.execute_batch(wal).unwrap();
    drive_insert(&engine);
    let crashed = Drive::empty();
    for name in ["m.db", "m.db-wal"] {
        let folder = "Engine Library/Database2";
        let from = live.dir.path().join(folder).join(name);
        fs::copy(from, crashed.dir.path().join(folder).join(name)).unwrap();
    }
    let before = crashed.files();
    assert_eq!(crashed.parse().0.tracks.len(), 1);
    assert_eq!(crashed.files(), before);
}

fn drive_insert(engine: &Connection) {
    let sql = "INSERT INTO Track (id, path) VALUES (1, '../Music/a.mp3')";
    engine.execute(sql, []).unwrap();
}

#[test]
fn a_file_that_is_no_database_is_an_error() {
    for contents in [&b"not a database, only some text"[..], b""] {
        let drive = Drive::empty();
        fs::write(drive.database(), contents).unwrap();
        let lib = memory_library();
        assert!(import(&lib, &drive.folder()).is_err());
        assert_eq!(drive.files().len(), 1);
    }
}

#[test]
fn a_damaged_table_keeps_the_rows_before_the_damage() {
    let drive = Drive::new();
    let rows = (1..=2000).map(|i| format!("({i}, '../Music/{i}.mp3', 'title {i}')"));
    let rows = rows.collect::<Vec<_>>().join(",");
    drive.sql(&format!(
        "INSERT INTO Track (id, path, title) VALUES {rows}"
    ));
    let mut bytes = fs::read(drive.database()).unwrap();
    // One page in the middle of the rows, which fill most of the file.
    let page = bytes.len() / 4096 / 2 * 4096;
    bytes[page..page + 4096].fill(0xff);
    fs::write(drive.database(), bytes).unwrap();
    let (data, report) = drive.parse();
    assert!(
        (1..2000).contains(&data.tracks.len()),
        "{}",
        data.tracks.len()
    );
    assert!(noted(&report, "Track is damaged"), "{report:?}");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// Damaged files may fail or lose rows, but never panic or hang.
    #[test]
    fn damaged_databases_never_panic(changes in prop::collection::vec((any::<prop::sample::Index>(), any::<u8>()), 1..40)) {
        let drive = Drive::new();
        drive.add_tracks(&["a.mp3"]);
        drive.sql("INSERT INTO Playlist VALUES (1, 'P', 0, 0);
                   INSERT INTO PlaylistEntity VALUES (1, 1, 1, '0', 0);");
        let mut bytes = fs::read(drive.database()).unwrap();
        for (at, value) in changes {
            let at = at.index(bytes.len());
            bytes[at] = value;
        }
        fs::write(drive.database(), bytes).unwrap();
        let _ = drive.try_parse();
    }
}
