//! Importing another program's library beside the owner thread: the merge has the library's write
//! lock for a while, and nothing the DJ does meanwhile may wait for it or be lost.

mod library_common;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use library_common::*;
use om_analysis::hash_file_content;
use om_core::jobs::JobHandle;
use om_engine::DjEngine;
use om_library::{core_migrations, Library, LibraryError, OpenMode, PrepStatus, TrackRecord};
use om_ui::library::hub::{HubStems, LibraryHub};
use om_ui::library::{
    ImportStatus, LibraryEvent, LibraryServices, LoadError, Options, TrackLoader,
};
use om_ui::preferences::Preferences;
use om_ui::settings::{LibrarySettingsPage, SettingsError, SettingsResult};
use om_ui::stems::{ModelState, StemHost, StemJob};

/// Well under the 5 s a write waits by default, well over what a slow machine needs to be refused.
const AT_ONCE: Duration = Duration::from_secs(2);

/// A library file, two decks and a Rekordbox collection that names one track.
struct Rig {
    dir: tempfile::TempDir,
    services: LibraryServices,
    engine: DjEngine,
    _audio: om_engine::DjEngineAudio,
    loader: TrackLoader,
}

impl Rig {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut options = Options::for_path(db_path(dir.path()).to_string_lossy());
        options.analyzers = Some(fake_analyzers());
        options.watch_events = false;
        options.scan_on_start = false;
        options.on_error = Some(Box::new(|m| panic!("unexpected library error: {m}")));
        let mut services = make_services(options);
        let (engine, audio) = DjEngine::new(2);
        let loader = TrackLoader::new(&mut services, 2);
        Self {
            dir,
            services,
            engine,
            _audio: audio,
            loader,
        }
    }

    /// A WAV of the DJ's own, already in the library.
    fn add_track(&self, name: &str, freq: f32) -> i64 {
        let file = write_wav(&self.dir.path().join(name), 2.0, freq);
        let track = TrackRecord {
            path: file.to_string_lossy().into_owned(),
            content_hash: hash_file_content(&file).unwrap(),
            title: name.to_owned(),
            ..TrackRecord::default()
        };
        self.services.library().tracks().insert(&track).unwrap()
    }

    fn collection(&self) -> PathBuf {
        let wav = write_wav(&self.dir.path().join("imported.wav"), 2.0, 330.0);
        let xml = self.dir.path().join("collection.xml");
        let text = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<DJ_PLAYLISTS Version="1.0.0">
  <PRODUCT Name="test" Version="0" Company="none"/>
  <COLLECTION Entries="1">
    <TRACK TrackID="1" Name="Imported" TotalTime="2" Location="file://localhost{}"/>
  </COLLECTION>
  <PLAYLISTS/>
</DJ_PLAYLISTS>"#,
            wav.display()
        );
        std::fs::write(&xml, text).unwrap();
        xml
    }

    /// Starts the import and stops where it may write but cannot: another connection has the lock.
    fn import_stuck_in_its_merge(&mut self) -> WriteLock {
        // Let the initial track's analysis settle first. The prep queue writes its own status, so
        // holding the test lock while it is pending makes the owner pump wait on that lock.
        assert!(self
            .services
            .prep_queue_mut()
            .pump_until_idle(Duration::from_secs(5)));
        self.services.pump();
        let xml = self.collection();
        self.services.start_import(xml).expect("import starts");
        assert_eq!(*self.services.import_status(), ImportStatus::Reading);
        let lock = WriteLock::take(&db_path(self.dir.path()));
        assert!(pump_until(&mut self.services, LibraryServices::writes_held));
        assert_eq!(*self.services.import_status(), ImportStatus::Writing);
        lock
    }

    /// Frees the lock and pumps until the import is over.
    fn finish(&mut self, lock: WriteLock) {
        drop(lock);
        assert!(pump_until(&mut self.services, |s| !s.writes_held()));
        let status = self.services.import_status();
        assert!(
            matches!(status, ImportStatus::Done(r) if r.tracks_added == 1),
            "{status:?}"
        );
    }

    fn load(&mut self, deck: usize, id: i64) -> Result<(), LoadError> {
        self.loader
            .load(&self.engine, &mut self.services, deck, id, false)
    }

    fn cues(&self, id: i64) -> Vec<(i32, i64)> {
        let cues = self.services.library().cues().cues(id).unwrap();
        cues.iter().map(|c| (c.slot, c.position_frames)).collect()
    }
}

fn db_path(dir: &Path) -> PathBuf {
    dir.join("db/library.db")
}

/// The owner's connection busy timeout in milliseconds. The import sets it to zero only once it
/// may write, so a waiting import must leave it at the normal wait.
fn busy_timeout_ms(services: &LibraryServices) -> i64 {
    services
        .library()
        .database()
        .query_optional("PRAGMA busy_timeout;", [], |row| row.get(0))
        .expect("busy_timeout pragma")
        .expect("busy_timeout row")
}

/// The library's write lock, held by a connection of its own until dropped.
struct WriteLock(Library);

impl WriteLock {
    fn take(db: &Path) -> Self {
        let library = Library::open(
            &db.to_string_lossy(),
            OpenMode::ReadWrite,
            core_migrations(),
        )
        .unwrap();
        library.database().exec("BEGIN IMMEDIATE;").unwrap();
        Self(library)
    }
}

impl Drop for WriteLock {
    fn drop(&mut self) {
        self.0.database().exec("ROLLBACK;").unwrap();
    }
}

#[test]
fn an_import_runs_beside_the_owner_and_tells_subscribers_once() {
    let mut rig = Rig::new();
    let events = rig.services.subscribe();
    let xml = rig.collection();
    rig.services.start_import(xml.clone()).unwrap();
    let again = rig.services.start_import(xml);
    assert!(matches!(again, Err(LibraryError::Rejected(_))), "{again:?}");

    assert!(pump_until(&mut rig.services, |s| matches!(
        s.import_status(),
        ImportStatus::Done(_)
    )));
    rig.services.pump();
    let changes = events
        .try_iter()
        .filter(|e| *e == LibraryEvent::LibraryChanged)
        .count();
    assert_eq!(changes, 1);
    assert_eq!(rig.services.library().tracks().count().unwrap(), 1);
}

#[test]
fn imported_grid_track_is_auto_queued_and_keeps_its_bpm() {
    let dir = tempfile::tempdir().unwrap();
    let wav = write_wav(&dir.path().join("imported.wav"), 2.0, 330.0);
    let xml = dir.path().join("grid.xml");
    let text = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<DJ_PLAYLISTS Version="1.0.0">
  <COLLECTION Entries="1">
    <TRACK TrackID="1" Name="Grid Import" AverageBpm="120" SampleRate="44100"
           Location="file://localhost{}">
      <TEMPO Inizio="0.5" Bpm="126.00" Metro="4/4" Battito="1"/>
    </TRACK>
  </COLLECTION>
</DJ_PLAYLISTS>"#,
        wav.display()
    );
    std::fs::write(&xml, text).unwrap();
    let mut options = Options::for_path(db_path(dir.path()).to_string_lossy().into_owned());
    options.analyzers = Some(fake_analyzers());
    options.watch_folders = false;
    options.scan_on_start = false;
    let mut services = make_services(options);
    services.start_import(xml).unwrap();
    assert!(pump_until(&mut services, |s| matches!(
        s.import_status(),
        ImportStatus::Done(report) if report.tracks_added == 1
    )));
    let path = wav.to_string_lossy().into_owned();
    let row = services
        .library()
        .tracks()
        .find_by_path(&path)
        .unwrap()
        .unwrap();
    let id = row.id;
    assert_eq!(row.bpm, Some(126.0));
    assert_eq!(row.beat_grid.as_ref().expect("grid").bpm(), 126.0);

    assert!(
        pump_until(&mut services, |s| matches!(
            s.library().prep_queue().find(id).unwrap().map(|e| e.status),
            Some(PrepStatus::Done)
        )),
        "the imported grid track was queued for waveform analysis"
    );
    let row = services.library().tracks().find_by_id(id).unwrap().unwrap();
    assert_eq!(row.bpm, Some(126.0), "analysis did not overwrite grid BPM");
    assert_eq!(row.beat_grid.as_ref().expect("grid kept").bpm(), 126.0);
    let analysis = services.analysis_for(&row);
    assert!(analysis.analysed);
    assert!(analysis.waveform.is_some());
    assert_eq!(analysis.grid.expect("grid").bpm(), 126.0);
}

#[test]
fn a_library_that_cannot_be_read_says_why_and_the_next_import_runs() {
    let mut rig = Rig::new();
    let missing = rig.dir.path().join("missing.xml");
    rig.services.start_import(missing).unwrap();
    assert!(pump_until(&mut rig.services, |s| matches!(
        s.import_status(),
        ImportStatus::Failed(why) if !why.is_empty()
    )));
    assert!(!rig.services.writes_held());

    let lock = rig.import_stuck_in_its_merge();
    rig.finish(lock);
}

#[test]
fn a_cue_set_during_the_merge_is_saved_after_it() {
    let mut rig = Rig::new();
    let id = rig.add_track("own.wav", 220.0);
    rig.load(0, id).unwrap();
    let lock = rig.import_stuck_in_its_merge();

    rig.engine.deck(0).set_hotcue(2, 4_410);
    let start = Instant::now();
    rig.loader.pump(&rig.engine, &rig.services);
    assert!(start.elapsed() < AT_ONCE);
    assert!(rig.cues(id).is_empty());

    rig.finish(lock);
    rig.loader.pump(&rig.engine, &rig.services);
    assert_eq!(rig.cues(id), [(2, 4_410)]);
}

/// Playing time that crosses the 30 s play threshold while an import holds the writes is not
/// lost: no play is recorded during the merge, and the crossing is written once it is over.
#[test]
fn a_play_crossed_during_the_merge_is_recorded_after_it() {
    let mut rig = Rig::new();
    let id = rig.add_track("own.wav", 220.0);
    rig.load(0, id).unwrap();
    rig.engine.deck(0).set_playing(true);
    // 29.9 s of playing, just short of the threshold (each observation credits at most 1 s).
    for _ in 0..29 {
        rig.loader
            .observe_playback(&rig.engine, rig.services.library(), Duration::from_secs(1));
    }
    rig.loader.observe_playback(
        &rig.engine,
        rig.services.library(),
        Duration::from_millis(900),
    );
    rig.loader.pump(&rig.engine, &rig.services);

    let lock = rig.import_stuck_in_its_merge();
    // Wall time passes while the merge is writing; pump credits it in slices under the cap.
    for _ in 0..4 {
        std::thread::sleep(Duration::from_millis(100));
        rig.loader.pump(&rig.engine, &rig.services);
    }
    assert!(
        rig.services
            .library()
            .tracks()
            .plays_for(id)
            .unwrap()
            .is_empty(),
        "nothing is written during the merge"
    );

    rig.finish(lock);
    rig.loader.pump(&rig.engine, &rig.services);
    let plays = rig.services.library().tracks().plays_for(id).unwrap();
    assert_eq!(
        plays.len(),
        1,
        "the crossed play was written after the merge"
    );
    let track = rig
        .services
        .library()
        .tracks()
        .find_by_id(id)
        .unwrap()
        .unwrap();
    assert_eq!(track.play_count, 1);
}

#[test]
fn a_cue_of_a_track_that_left_its_deck_during_the_merge_is_saved_after_it() {
    let mut rig = Rig::new();
    let first = rig.add_track("first.wav", 220.0);
    let second = rig.add_track("second.wav", 260.0);
    rig.load(0, first).unwrap();
    let lock = rig.import_stuck_in_its_merge();

    rig.engine.deck(0).set_hotcue(1, 8_820);
    let start = Instant::now();
    rig.load(0, second).expect("a known track loads");
    assert!(start.elapsed() < AT_ONCE);
    assert_eq!(rig.engine.deck(0).hotcue(1), None, "the new track's bank");

    rig.finish(lock);
    rig.loader.pump(&rig.engine, &rig.services);
    assert_eq!(rig.cues(first), [(1, 8_820)]);
    assert!(rig.cues(second).is_empty());
}

#[test]
fn a_track_loaded_during_the_merge_is_analysed_after_it() {
    let mut rig = Rig::new();
    let id = rig.add_track("own.wav", 220.0);
    let lock = rig.import_stuck_in_its_merge();
    rig.load(0, id).unwrap();
    rig.services.pump();
    assert!(rig.services.prep_queue().list().unwrap().is_empty());

    rig.finish(lock);
    assert!(pump_until(&mut rig.services, |s| {
        let entries = s.prep_queue().list().unwrap();
        entries.iter().any(|e| e.track_id == id)
    }));
}

#[test]
fn what_cannot_wait_for_the_merge_is_refused_at_once() {
    let mut rig = Rig::new();
    let music = rig.dir.path().join("music");
    std::fs::create_dir_all(&music).unwrap();
    let new_file = write_wav(&rig.dir.path().join("new.wav"), 1.0, 440.0);
    let mut prefs = Preferences::default();
    LibrarySettingsPage::new(&mut prefs, &mut rig.services)
        .add_watch_folder(music.clone())
        .expect("the folder is added before the import");
    let folders_before = LibrarySettingsPage::new(&mut prefs, &mut rig.services)
        .folders()
        .expect("the folder list reads");
    assert_eq!(folders_before.len(), 1);
    let lock = rig.import_stuck_in_its_merge();

    let start = Instant::now();
    let named = rig
        .services
        .library()
        .playlists()
        .create("Late", None, false);
    assert!(matches!(named, Err(LibraryError::Busy)), "{named:?}");
    let added = rig
        .loader
        .load_file(&rig.engine, &mut rig.services, 0, &new_file, false);
    assert!(
        matches!(added, Err(LoadError::Library(LibraryError::Busy))),
        "{added:?}"
    );
    // Playing it without adding it writes nothing, so that still works.
    rig.loader
        .load_path(&rig.engine, &mut rig.services, 0, &new_file, false)
        .expect("a plain load");
    let mut page = LibrarySettingsPage::new(&mut prefs, &mut rig.services);
    let watched = page.add_watch_folder(music.clone());
    assert!(watched.unwrap_err().to_string().contains("busy"));
    let removed = page.remove_watch_folder(music.clone());
    assert!(removed.unwrap_err().to_string().contains("busy"));
    assert_eq!(
        page.folders().expect("the folder list reads"),
        folders_before,
        "the refused removal changed nothing"
    );
    assert!(start.elapsed() < AT_ONCE);

    rig.finish(lock);
    let mut page = LibrarySettingsPage::new(&mut prefs, &mut rig.services);
    page.remove_watch_folder(music.clone()).expect("free again");
    assert!(page.folders().expect("the folder list reads").is_empty());
}

/// A stem host whose clear removes its cache file, so a test can see that nothing was removed.
struct CacheHost {
    file: PathBuf,
    cleared: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl StemHost for CacheHost {
    fn model_state(&self) -> ModelState {
        ModelState::LicenceNotAccepted
    }
    fn licence(&self) -> Option<(String, String)> {
        None
    }
    fn accept_and_download(&mut self) -> SettingsResult<()> {
        Ok(())
    }
    fn cancel_download(&mut self) {}
    fn separator(&self) -> (String, i32) {
        ("htdemucs".into(), 1)
    }
    fn cache_bytes(&self) -> u64 {
        0
    }
    fn clear_cache(&mut self) -> SettingsResult<usize> {
        self.cleared
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        std::fs::remove_file(&self.file).expect("cache file removed");
        Ok(1)
    }
    fn set_max_cache_bytes(&mut self, _bytes: u64) {}
    fn auto_prepare(&self) -> bool {
        false
    }
    fn set_auto_prepare(&mut self, _on: bool) {}
    fn submit(&mut self, _job: StemJob) -> SettingsResult<JobHandle> {
        unreachable!("the test never submits")
    }
}

/// While an import writes, clearing the stem cache is refused at once and removes nothing;
/// once the import is over it clears as before.
#[test]
fn clear_cache_is_refused_at_once_while_an_import_writes() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let dir = tempfile::tempdir().unwrap();
    let mut options = Options::for_path(db_path(dir.path()).to_string_lossy());
    options.analyzers = Some(fake_analyzers());
    options.watch_events = false;
    options.scan_on_start = false;
    options.on_error = Some(Box::new(|m| panic!("unexpected library error: {m}")));
    let hub = LibraryHub::shared(make_services(options), 2);

    // The import collection, as in Rig::collection.
    let wav = write_wav(&dir.path().join("imported.wav"), 2.0, 330.0);
    let xml = dir.path().join("collection.xml");
    std::fs::write(
        &xml,
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<DJ_PLAYLISTS Version="1.0.0">
  <PRODUCT Name="test" Version="0" Company="none"/>
  <COLLECTION Entries="1">
    <TRACK TrackID="1" Name="Imported" TotalTime="2" Location="file://localhost{}"/>
  </COLLECTION>
  <PLAYLISTS/>
</DJ_PLAYLISTS>"#,
            wav.display()
        ),
    )
    .unwrap();

    let cache_file = dir.path().join("stem-cache/set.wav");
    std::fs::create_dir_all(cache_file.parent().unwrap()).unwrap();
    std::fs::write(&cache_file, b"stems").unwrap();
    let cleared = std::sync::Arc::new(AtomicUsize::new(0));
    hub.borrow_mut().stem_host = Some(Box::new(CacheHost {
        file: cache_file.clone(),
        cleared: std::sync::Arc::clone(&cleared),
    }));

    let lock = WriteLock::take(&db_path(dir.path()));
    hub.borrow_mut()
        .services
        .start_import(xml)
        .expect("import starts");
    assert!(pump_until(
        &mut hub.borrow_mut().services,
        LibraryServices::writes_held
    ));
    assert!(hub.borrow().services.writes_held());

    let start = Instant::now();
    let refused = HubStems(std::rc::Rc::clone(&hub)).clear_cache();
    assert!(start.elapsed() < AT_ONCE, "refused without waiting");
    assert!(
        matches!(refused, Err(SettingsError::Library(LibraryError::Busy))),
        "{refused:?}"
    );
    assert!(cache_file.exists(), "nothing removed while held");
    assert_eq!(cleared.load(Ordering::SeqCst), 0);

    drop(lock);
    assert!(pump_until(&mut hub.borrow_mut().services, |s| !s.writes_held()));
    assert_eq!(
        HubStems(std::rc::Rc::clone(&hub))
            .clear_cache()
            .expect("free again"),
        1
    );
    assert!(!cache_file.exists(), "cleared once free");
    assert_eq!(cleared.load(Ordering::SeqCst), 1);
}

/// Outside an import the owner waits for a scan's short write, as before.
#[test]
fn after_the_import_writes_wait_for_the_lock_again() {
    let mut rig = Rig::new();
    let lock = rig.import_stuck_in_its_merge();
    rig.finish(lock);

    let db = db_path(rig.dir.path());
    let (taken, is_taken) = std::sync::mpsc::channel();
    let holder = std::thread::spawn(move || {
        let lock = WriteLock::take(&db);
        taken.send(()).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        drop(lock);
    });
    is_taken.recv().unwrap();
    let created = rig
        .services
        .library()
        .playlists()
        .create("Later", None, false);
    assert!(created.is_ok(), "{created:?}");
    holder.join().unwrap();
}

/// A scan queued behind an import neither runs during the merge nor is lost: the import itself
/// pauses the watcher while it writes, and resuming it afterwards lets the queued scan run.
#[test]
fn a_scan_queued_during_an_import_runs_after_it() {
    let mut rig = Rig::new();
    let music = rig.dir.path().join("music");
    write_wav(&music.join("new.wav"), 1.0, 440.0);
    let watch = rig
        .services
        .watch_folders()
        .expect("a file library watches folders");
    watch.add(&music).expect("the folder is added");
    // Drain the pass the add triggered, so the scan queued below is the import's doing alone.
    assert!(watch.wait_for_scans(1, Duration::from_secs(8)));
    assert_eq!(rig.services.library().tracks().count().unwrap(), 1);

    write_wav(&music.join("another.wav"), 1.0, 330.0);
    let lock = rig.import_stuck_in_its_merge();
    rig.services.watch_folders().unwrap().trigger_scan();
    rig.services.pump();
    assert_eq!(*rig.services.import_status(), ImportStatus::Writing);
    assert!(!rig.services.watch_folders().unwrap().is_scan_running());
    assert_eq!(rig.services.watch_folders().unwrap().scan_count(), 1);

    rig.finish(lock);
    assert!(rig
        .services
        .watch_folders()
        .unwrap()
        .wait_for_scans(2, Duration::from_secs(8)));
    assert_eq!(
        rig.services.last_scan().expect("the queued scan ran").added,
        1
    );
    // The first scan's track, the imported track, and the queued scan's new file.
    assert_eq!(rig.services.library().tracks().count().unwrap(), 3);
}

/// An import that becomes ready while a scan pass is already running waits for that pass: it
/// does not take the write lock, and the owner's writes keep their normal wait until the scan
/// has finished. A lock of our own parks the pass in its first write transaction, so the
/// running state is held deterministically, well inside the scan's 5 s busy wait.
#[test]
fn an_import_waits_for_a_scan_that_is_already_running() {
    let mut rig = Rig::new();
    let music = rig.dir.path().join("music");
    write_wav(&music.join("new.wav"), 1.0, 440.0);
    rig.services
        .watch_folders()
        .expect("a file library watches folders")
        .pause();
    rig.services
        .watch_folders()
        .unwrap()
        .add(&music)
        .expect("the folder is added while paused");
    assert_eq!(rig.services.watch_folders().unwrap().scan_count(), 0);

    let lock = WriteLock::take(&db_path(rig.dir.path()));
    rig.services.watch_folders().unwrap().resume();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !rig.services.watch_folders().unwrap().is_scan_running() {
        assert!(Instant::now() < deadline, "the scan never started");
        std::thread::sleep(Duration::from_millis(1));
    }

    rig.services.start_import(rig.collection()).unwrap();
    assert!(
        pump_until(&mut rig.services, |s| matches!(
            s.import_status(),
            ImportStatus::WaitingForScan
        )),
        "the import waits for the running scan"
    );
    assert!(!rig.services.writes_held(), "nothing is held while waiting");
    assert_eq!(
        busy_timeout_ms(&rig.services),
        5_000,
        "owner writes still wait normally"
    );
    assert!(
        rig.services.watch_folders().unwrap().is_scan_running(),
        "the pause did not stop the running pass"
    );
    assert_eq!(rig.services.watch_folders().unwrap().scan_count(), 0);

    drop(lock);
    assert!(pump_until(&mut rig.services, |s| matches!(
        s.import_status(),
        ImportStatus::Done(r) if r.tracks_added == 1
    )));
    assert!(rig
        .services
        .watch_folders()
        .unwrap()
        .wait_for_scans(1, Duration::from_secs(8)));
    assert_eq!(rig.services.last_scan().expect("the scan ran").added, 1);
    assert_eq!(rig.services.library().tracks().count().unwrap(), 2);
    assert_eq!(
        busy_timeout_ms(&rig.services),
        5_000,
        "the normal wait is restored"
    );
}

/// The settings path refuses an import into an in-memory library at once instead of running
/// the whole merge synchronously on the control thread.
#[test]
fn an_in_memory_library_refuses_an_import_from_the_settings_path() {
    use om_ui::settings::LibraryControl;

    let mut services = make_services(memory_options());
    let refused = <LibraryServices as LibraryControl>::start_import(
        &mut services,
        PathBuf::from("collection.xml"),
    );
    let why = refused.unwrap_err().to_string();
    assert!(why.contains("in memory"), "{why}");
    assert_eq!(*services.import_status(), ImportStatus::Idle);
    assert_eq!(services.library().tracks().count().unwrap(), 0);
}

/// A file-backed library whose watch setup is absent is not an in-memory library: the
/// settings path must not refuse its import (the background merge runs on its own thread).
#[test]
fn a_file_library_without_watchers_still_imports_from_the_settings_path() {
    use om_ui::settings::LibraryControl;

    let dir = tempfile::tempdir().unwrap();
    let mut options = Options::for_path(db_path(dir.path()).to_string_lossy());
    options.analyzers = Some(fake_analyzers());
    options.watch_folders = false;
    options.scan_on_start = false;
    let mut services = make_services(options);
    assert!(!services.is_in_memory());
    assert!(services.watch_folders().is_none());

    <LibraryServices as LibraryControl>::start_import(
        &mut services,
        dir.path().join("missing.xml"),
    )
    .expect("a persistent library imports in the background");
    assert_eq!(*services.import_status(), ImportStatus::Reading);
}

#[test]
fn closing_the_library_lets_a_running_merge_finish() {
    let mut rig = Rig::new();
    let xml = rig.collection();
    rig.services.start_import(xml).unwrap();
    assert!(pump_until(&mut rig.services, LibraryServices::writes_held));
    let Rig { dir, services, .. } = rig;
    drop(services);
    let db = db_path(dir.path());
    let library =
        Library::open(&db.to_string_lossy(), OpenMode::ReadOnly, core_migrations()).unwrap();
    assert_eq!(library.tracks().count().unwrap(), 1);
}
