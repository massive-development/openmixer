//! Ingest tests, plus the watch folder DAO and migration v2 cases
//! (watch folders and the file-state cascade).

mod common;

use common::{stored, touch, write_flac, write_mp3, write_wav, Tags, TempDir};
use om_analysis::{hash_file_content, BeatGridModel};
use om_library::{
    core_migrations, current_schema_version, migrate, CuePoint, Database, IngestSummary, Ingestor,
    Library, MetadataReaderRegistry, OpenMode, ScanFailures, TrackRecord, WatchFolderDao,
    IMPORTED_BPM, IMPORTED_KEY,
};
use std::path::{Path, PathBuf};

fn memory_library() -> Library {
    Library::open(":memory:", OpenMode::ReadWrite, core_migrations()).expect("open :memory:")
}

struct Fixture {
    lib: Library,
    readers: MetadataReaderRegistry,
    tmp: TempDir,
}

impl Fixture {
    fn new() -> Self {
        Self {
            lib: memory_library(),
            readers: MetadataReaderRegistry::with_defaults(),
            tmp: TempDir::new().unwrap(),
        }
    }

    fn dir(&self) -> PathBuf {
        self.tmp.path().to_path_buf()
    }

    fn scan(&self, folder: &Path) -> IngestSummary {
        self.try_scan(folder).0
    }

    /// Summary plus whether the scan reported success.
    fn try_scan(&self, folder: &Path) -> (IngestSummary, bool) {
        let mut s = IngestSummary::default();
        let ok = Ingestor::new(&self.lib, &self.readers)
            .ingest_folder(folder, &mut s, &|| false)
            .is_ok();
        (s, ok)
    }

    fn id_of(&self, path: &Path) -> i64 {
        self.lib
            .tracks()
            .find_by_path(&stored(path))
            .unwrap()
            .expect("track exists")
            .id
    }
}

#[test]
fn adds_tracks_recursively_with_tags_and_hash() {
    let f = Fixture::new();
    let a = write_wav(&f.dir().join("a.wav"), 1.0, &Tags::night_drive(), 440.0);
    write_wav(
        &f.dir().join("sub/deeper/b.wav"),
        1.0,
        &Tags::default(),
        880.0,
    );
    std::fs::write(f.dir().join("readme.txt"), "ignore me").unwrap();

    let s = f.scan(&f.dir());
    assert_eq!(s.scanned, 2);
    assert_eq!(s.added, 2);
    assert_eq!(f.lib.tracks().count().unwrap(), 2);

    let t = f.lib.tracks().find_by_path(&stored(&a)).unwrap().unwrap();
    assert_eq!(t.title, "Night Drive");
    assert_eq!(t.artist, "The Artist");
    assert_eq!(t.content_hash, hash_file_content(&a).unwrap());
    assert!(t.date_added_ms > 0);

    let state = f.lib.track_files().find(t.id).unwrap().unwrap();
    assert_eq!(
        state.size_bytes,
        std::fs::metadata(&a).unwrap().len() as i64
    );
    assert!(!state.missing);
}

#[test]
fn rescan_skips_unchanged_files() {
    let f = Fixture::new();
    write_wav(&f.dir().join("a.wav"), 1.0, &Tags::default(), 440.0);
    f.scan(&f.dir());
    let s = f.scan(&f.dir());
    assert_eq!(s.unchanged, 1);
    assert_eq!(s.added + s.updated, 0);
}

#[test]
fn changed_file_is_re_read_and_keeps_user_data() {
    let f = Fixture::new();
    let file = write_wav(&f.dir().join("a.wav"), 1.0, &Tags::default(), 440.0);
    touch(&file, 1_600_000_000_000);
    f.scan(&f.dir());
    let id = f.id_of(&file);
    f.lib.tracks().set_rating(id, 5).unwrap();

    write_wav(&file, 2.0, &Tags::night_drive(), 440.0);
    touch(&file, 1_700_000_000_000);
    let s = f.scan(&f.dir());
    assert_eq!(s.updated, 1);

    let t = f.lib.tracks().find_by_id(id).unwrap().unwrap();
    assert_eq!(t.title, "Night Drive");
    assert!((t.duration_sec - 2.0).abs() < 0.01);
    assert_eq!(t.rating, 5);
    assert_eq!(f.lib.tracks().count().unwrap(), 1);
}

#[test]
fn same_size_different_mtime_is_re_read() {
    let f = Fixture::new();
    let file = write_wav(&f.dir().join("a.wav"), 1.0, &Tags::default(), 440.0);
    touch(&file, 1_600_000_000_000);
    f.scan(&f.dir());
    touch(&file, 1_600_000_005_000);
    assert_eq!(f.scan(&f.dir()).updated, 1);
}

#[test]
fn vanished_file_is_marked_missing_and_restored_when_it_returns() {
    let f = Fixture::new();
    let keep = write_wav(&f.dir().join("keep.wav"), 1.0, &Tags::default(), 440.0);
    let gone = write_wav(&f.dir().join("gone.wav"), 1.0, &Tags::default(), 300.0);
    f.scan(&f.dir());
    let id = f.id_of(&gone);
    f.lib.tracks().set_rating(id, 4).unwrap();

    // Outside the scanned folder.
    let backup = f.tmp.path().parent().unwrap().join(format!(
        "om_backup_{}.wav",
        f.tmp.path().file_name().unwrap().to_string_lossy()
    ));
    std::fs::rename(&gone, &backup).unwrap();
    let mut s = f.scan(&f.dir());
    assert_eq!(s.missing, 1);
    assert!(f.lib.track_files().find(id).unwrap().unwrap().missing);
    assert!(
        !f.lib
            .track_files()
            .find(f.id_of(&keep))
            .unwrap()
            .unwrap()
            .missing
    );
    assert_eq!(f.lib.tracks().count().unwrap(), 2); // row kept, not deleted

    s = f.scan(&f.dir());
    assert_eq!(s.missing, 0); // already flagged: not counted twice

    std::fs::rename(&backup, &gone).unwrap();
    s = f.scan(&f.dir());
    assert_eq!(s.restored, 1);
    assert!(!f.lib.track_files().find(id).unwrap().unwrap().missing);
    assert_eq!(f.lib.tracks().find_by_id(id).unwrap().unwrap().rating, 4);
    assert_eq!(f.lib.track_files().missing_count().unwrap(), 0);
}

#[test]
fn missing_folder_fails_and_flags_nothing() {
    let f = Fixture::new();
    write_wav(&f.dir().join("a.wav"), 1.0, &Tags::default(), 440.0);
    f.scan(&f.dir());

    let (_, ok) = f.try_scan(&f.dir().join("nope"));
    assert!(!ok);
    assert_eq!(f.lib.track_files().missing_count().unwrap(), 0);
}

#[test]
fn only_flags_tracks_under_the_scanned_folder() {
    let f = Fixture::new();
    let other = TempDir::new().unwrap();
    write_wav(&f.dir().join("a.wav"), 1.0, &Tags::default(), 440.0);
    let o = write_wav(&other.path().join("o.wav"), 1.0, &Tags::default(), 500.0);
    f.scan(&f.dir());
    f.scan(other.path());
    std::fs::remove_file(&o).unwrap();
    f.scan(&f.dir()); // the other folder's file is gone, but this scan does not cover it
    assert_eq!(f.lib.track_files().missing_count().unwrap(), 0);
}

#[test]
fn corrupt_file_counts_as_failed_and_does_not_flag_existing_row_missing() {
    let f = Fixture::new();
    let file = write_wav(&f.dir().join("a.wav"), 1.0, &Tags::default(), 440.0);
    touch(&file, 1_600_000_000_000);
    f.scan(&f.dir());

    std::fs::write(&file, "garbage").unwrap();
    touch(&file, 1_700_000_000_000);
    let s = f.scan(&f.dir());
    assert_eq!(s.failed, 1);
    assert_eq!(s.missing, 0);
    assert_eq!(f.lib.tracks().count().unwrap(), 1);
}

#[test]
fn stop_check_aborts_without_flagging_missing() {
    let f = Fixture::new();
    write_wav(&f.dir().join("a.wav"), 1.0, &Tags::default(), 440.0);
    f.scan(&f.dir());

    let mut s = IngestSummary::default();
    let r = Ingestor::new(&f.lib, &f.readers).ingest_folder(&f.dir(), &mut s, &|| true);
    assert!(r.is_err());
    assert_eq!(f.lib.track_files().missing_count().unwrap(), 0);
}

#[test]
fn failed_file_state_lookup_is_not_treated_as_new_file() {
    let f = Fixture::new();
    write_wav(&f.dir().join("a.wav"), 1.0, &Tags::default(), 440.0);
    f.scan(&f.dir()); // row exists, so the next scan reaches the track_files lookup
    f.lib.database().exec("DROP TABLE track_files;").unwrap();
    let s = f.scan(&f.dir());
    assert_eq!(s.failed, 1);
    assert_eq!(s.added + s.updated, 0);
    assert_eq!(f.lib.tracks().count().unwrap(), 1);
}

#[test]
fn failed_path_lookup_does_not_insert_duplicate() {
    let f = Fixture::new();
    write_wav(&f.dir().join("a.wav"), 1.0, &Tags::default(), 440.0);
    f.scan(&f.dir());
    f.lib
        .database()
        .exec("ALTER TABLE tracks RENAME TO tracks_hidden;")
        .unwrap(); // find_by_path now fails
    let s = f.scan(&f.dir());
    assert_eq!(s.failed, 1);
    assert_eq!(s.added + s.updated, 0);
    f.lib
        .database()
        .exec("ALTER TABLE tracks_hidden RENAME TO tracks;")
        .unwrap();
    assert_eq!(f.lib.tracks().count().unwrap(), 1);
}

#[test]
fn touched_but_identical_file_keeps_analysis() {
    let f = Fixture::new();
    let file = write_wav(&f.dir().join("a.wav"), 1.0, &Tags::default(), 440.0);
    touch(&file, 1_600_000_000_000);
    f.scan(&f.dir());
    let id = f.id_of(&file);
    f.lib.tracks().set_analysis(id, 128.0, "Am", "8A").unwrap();

    touch(&file, 1_700_000_000_000); // same bytes, new mtime
    assert_eq!(f.scan(&f.dir()).updated, 1);
    let t = f.lib.tracks().find_by_id(id).unwrap().unwrap();
    assert_eq!(t.bpm, Some(128.0));
    assert_eq!(t.key, "Am");
    assert_eq!(t.camelot, "8A");
}

#[test]
fn changed_content_drops_stale_analysis() {
    let f = Fixture::new();
    let file = write_wav(&f.dir().join("a.wav"), 1.0, &Tags::default(), 440.0);
    touch(&file, 1_600_000_000_000);
    f.scan(&f.dir());
    let id = f.id_of(&file);
    f.lib.tracks().set_analysis(id, 128.0, "Am", "8A").unwrap();

    write_wav(&file, 1.0, &Tags::default(), 990.0);
    touch(&file, 1_700_000_000_000);
    f.scan(&f.dir());
    assert!(f
        .lib
        .tracks()
        .find_by_id(id)
        .unwrap()
        .unwrap()
        .bpm
        .is_none());
}

#[test]
fn content_hash_is_stable_across_renames() {
    let f = Fixture::new();
    let a = write_wav(&f.dir().join("a.wav"), 1.0, &Tags::default(), 440.0);
    f.scan(&f.dir());
    let hash = f
        .lib
        .tracks()
        .find_by_path(&stored(&a))
        .unwrap()
        .unwrap()
        .content_hash;
    let b = f.dir().join("renamed.wav");
    std::fs::rename(&a, &b).unwrap();
    f.scan(&f.dir());
    assert_eq!(
        f.lib
            .tracks()
            .find_by_path(&stored(&b))
            .unwrap()
            .unwrap()
            .content_hash,
        hash
    );
    assert_eq!(f.lib.tracks().find_by_content_hash(&hash).unwrap().len(), 1); // the row followed
}

#[test]
fn changed_imported_tracks_keep_stored_grid_bpm_and_colour() {
    let f = Fixture::new();
    let grid = BeatGridModel::constant(120.0, 8000.0, 100.0, 4);
    let files = [
        write_wav(&f.dir().join("a.wav"), 1.0, &Tags::default(), 440.0),
        write_mp3(&f.dir().join("b.mp3"), 20, &Tags::default()),
        write_flac(&f.dir().join("c.flac"), 5, &Tags::default()),
    ];
    for file in &files {
        f.lib
            .tracks()
            .insert(&TrackRecord {
                path: stored(file),
                title: "Imported".into(),
                bpm: Some(120.0),
                colour_argb: 0xff11_2233,
                beat_grid: Some(grid.clone()),
                ..TrackRecord::default()
            })
            .unwrap();
    }
    assert_eq!(f.scan(&f.dir()).updated, 3);

    write_wav(&files[0], 2.0, &Tags::default(), 660.0);
    write_mp3(&files[1], 25, &Tags::default());
    write_flac(&files[2], 7, &Tags::default());
    for file in &files {
        touch(file, 1_700_000_000_000);
    }
    assert_eq!(f.scan(&f.dir()).updated, 3);
    for file in &files {
        let row = f
            .lib
            .tracks()
            .find_by_path(&stored(file))
            .unwrap()
            .expect("track exists");
        assert_eq!(row.bpm, Some(120.0), "{} lost its grid BPM", file.display());
        assert_eq!(row.colour_argb, 0xff11_2233, "{}", file.display());
        assert_eq!(row.beat_grid, Some(grid.clone()), "{}", file.display());
    }
}

#[test]
fn ingest_summary_adds_componentwise() {
    let mut total = IngestSummary::default();
    total += IngestSummary {
        scanned: 2,
        added: 1,
        failed: 1,
        ..IngestSummary::default()
    };
    total += IngestSummary {
        scanned: 3,
        missing: 2,
        ..IngestSummary::default()
    };
    assert_eq!(total.scanned, 5);
    assert_eq!(total.added, 1);
    assert_eq!(total.missing, 2);
    assert_eq!(total.failed, 1);
}

#[test]
fn migration_v2_upgrades_a_v1_database_without_touching_tracks() {
    let db = Database::open(":memory:", OpenMode::ReadWrite).unwrap();
    let v1_only = &core_migrations()[..1];
    migrate(&db, v1_only).unwrap();
    db.exec("INSERT INTO tracks (path) VALUES ('/x.wav');")
        .unwrap();

    let latest = core_migrations().last().unwrap().version;
    migrate(&db, core_migrations()).unwrap();
    assert_eq!(current_schema_version(&db).unwrap(), i64::from(latest));
    let count: i64 = db
        .connection()
        .query_row("SELECT COUNT(*) FROM tracks;", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 1);
    assert!(WatchFolderDao::new(&db).add("/music").is_ok());
}

#[test]
fn watch_folder_dao_add_is_idempotent_and_remove_works() {
    let lib = memory_library();
    let dao = lib.watch_folders();
    dao.add("/music").unwrap();
    dao.add("/music").unwrap();
    dao.add("/more").unwrap();
    assert_eq!(dao.list().unwrap().len(), 2);
    dao.remove("/music").unwrap();
    assert_eq!(dao.list().unwrap(), vec!["/more".to_string()]);
}

#[test]
fn deleting_a_track_cascades_its_file_state() {
    let lib = memory_library();
    let id = lib
        .tracks()
        .insert(&TrackRecord {
            path: "/x.wav".into(),
            ..TrackRecord::default()
        })
        .unwrap();
    lib.track_files().set(id, 1, 2).unwrap();
    lib.tracks().remove(id).unwrap();
    assert!(lib.track_files().find(id).unwrap().is_none());
}

fn give_cue_and_playlist(f: &Fixture, id: i64) -> i64 {
    f.lib
        .cues()
        .set_cue(&CuePoint {
            track_id: id,
            slot: 2,
            position_frames: 4_410,
            ..CuePoint::default()
        })
        .expect("cue");
    let playlist = f
        .lib
        .playlists()
        .create("set", None, false)
        .expect("playlist");
    f.lib.playlists().add_track(playlist, id, 0).expect("entry");
    playlist
}

#[test]
fn a_moved_file_keeps_its_row_cues_and_playlists() {
    let f = Fixture::new();
    let a = write_wav(&f.dir().join("a.wav"), 1.0, &Tags::default(), 440.0);
    f.scan(&f.dir());
    let id = f.id_of(&a);
    let playlist = give_cue_and_playlist(&f, id);
    let b = f.dir().join("sorted/b.wav");
    std::fs::create_dir(f.dir().join("sorted")).unwrap();
    std::fs::rename(&a, &b).unwrap();

    let s = f.scan(&f.dir());

    assert_eq!((s.moved, s.added, s.missing), (1, 0, 0));
    assert_eq!(f.id_of(&b), id);
    assert_eq!(f.lib.tracks().count().unwrap(), 1);
    assert_eq!(f.lib.cues().cues(id).unwrap()[0].position_frames, 4_410);
    assert_eq!(f.lib.playlists().entries(playlist).unwrap().len(), 1);
    let title = f.lib.tracks().find_by_id(id).unwrap().unwrap().title;
    assert_eq!(title, "b", "a title that was only the file name follows it");
}

#[test]
fn a_copy_is_a_track_of_its_own() {
    let f = Fixture::new();
    let a = write_wav(&f.dir().join("a.wav"), 1.0, &Tags::default(), 440.0);
    f.scan(&f.dir());
    let id = f.id_of(&a);
    std::fs::copy(&a, f.dir().join("b.wav")).unwrap();

    let s = f.scan(&f.dir());

    assert_eq!((s.moved, s.added), (0, 1));
    assert_eq!(f.id_of(&a), id);
    assert_eq!(f.lib.tracks().count().unwrap(), 2);
}

#[test]
fn tracks_of_an_unplugged_drive_are_not_taken_by_copies() {
    let f = Fixture::new();
    let drive = f.dir().join("drive");
    let music = f.dir().join("music");
    std::fs::create_dir_all(&drive).unwrap();
    std::fs::create_dir_all(&music).unwrap();
    f.lib.watch_folders().add(&stored(&drive)).unwrap();
    let a = write_wav(&drive.join("a.wav"), 1.0, &Tags::default(), 440.0);
    f.scan(&drive);
    let id = f.id_of(&a);
    std::fs::copy(&a, music.join("a.wav")).unwrap();
    std::fs::remove_dir_all(&drive).unwrap();

    let s = f.scan(&music);

    assert_eq!((s.moved, s.added), (0, 1));
    assert_eq!(f.id_of(&a), id);
}

#[test]
fn changed_content_keeps_what_another_program_said() {
    let f = Fixture::new();
    let a = write_wav(&f.dir().join("a.wav"), 1.0, &Tags::default(), 440.0);
    f.scan(&f.dir());
    let id = f.id_of(&a);
    f.lib.tracks().set_analysis(id, 126.0, "Am", "8A").unwrap();
    f.lib
        .tracks()
        .mark_imported(id, IMPORTED_BPM | IMPORTED_KEY)
        .unwrap();
    write_wav(&a, 2.0, &Tags::default(), 880.0);

    assert_eq!(f.scan(&f.dir()).updated, 1);

    let track = f.lib.tracks().find_by_id(id).unwrap().unwrap();
    assert_eq!(track.bpm, Some(126.0));
    assert_eq!((track.key.as_str(), track.camelot.as_str()), ("Am", "8A"));
    f.lib
        .tracks()
        .update_analysis(id, Some(99.0), None)
        .unwrap();
    let track = f.lib.tracks().find_by_id(id).unwrap().unwrap();
    assert_eq!(track.bpm, Some(126.0), "analysis never replaces it");
}

#[test]
fn a_wrong_extension_is_read_by_its_contents() {
    let f = Fixture::new();
    write_flac(&f.dir().join("really-flac.mp3"), 1, &Tags::default());

    let s = f.scan(&f.dir());

    assert_eq!((s.added, s.failed), (1, 0), "{:?}", s.problems);
}

#[test]
fn an_unreadable_file_is_named_until_it_changes() {
    let f = Fixture::new();
    let bad = f.dir().join("bad.wav");
    std::fs::write(&bad, b"not audio").unwrap();
    touch(&bad, 1_000_000);
    let failures = ScanFailures::default();
    let ingestor = Ingestor::new(&f.lib, &f.readers).remembering(&failures);
    let pass = || {
        let mut s = IngestSummary::default();
        ingestor.ingest_folder(&f.dir(), &mut s, &|| false).unwrap();
        s
    };
    for _ in 0..2 {
        let s = pass();
        assert_eq!(s.failed, 1);
        assert!(s.problems[0].contains("bad.wav"), "{:?}", s.problems);
    }
    write_wav(&bad, 1.0, &Tags::default(), 440.0);
    assert_eq!(pass().added, 1);
}

#[cfg(target_os = "linux")]
#[test]
fn a_file_name_that_is_not_utf8_is_refused_by_name() {
    use std::os::unix::ffi::OsStrExt;
    let f = Fixture::new();
    let good = write_wav(&f.dir().join("a.wav"), 1.0, &Tags::default(), 440.0);
    let bad = f.dir().join(std::ffi::OsStr::from_bytes(b"caf\xe9.wav"));
    std::fs::copy(&good, &bad).unwrap();

    let s = f.scan(&f.dir());

    assert_eq!((s.added, s.failed), (1, 1));
    assert!(s.problems[0].contains("UTF-8"), "{:?}", s.problems);
}

#[cfg(unix)]
#[test]
fn tracks_below_an_unreadable_folder_are_not_flagged_missing() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new();
    let closed = f.dir().join("closed");
    let a = write_wav(&closed.join("a.wav"), 1.0, &Tags::default(), 440.0);
    let b = write_wav(&f.dir().join("b.wav"), 1.0, &Tags::default(), 880.0);
    f.scan(&f.dir());
    let id = f.id_of(&a);
    std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o000)).unwrap();
    // Root reads it anyway, so there is nothing to test then.
    let blocked = std::fs::read_dir(&closed).is_err();
    std::fs::remove_file(&b).unwrap();

    let s = f.scan(&f.dir());
    std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o755)).unwrap();

    if blocked {
        assert_eq!((s.missing, s.failed), (1, 1), "{:?}", s.problems);
        let state = f.lib.track_files().find(id).unwrap().unwrap();
        assert!(!state.missing);
    }
}
