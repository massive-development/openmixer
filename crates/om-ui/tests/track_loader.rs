//! Load-to-deck, metadata, cached or queued analysis. The
//! header labels are checked through the loader's track info, which the deck
//! widget reads.

mod library_common;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use library_common::*;
use om_analysis::{
    hash_file_content, AnalysisContext, Analyzer, AudioClip, PartialWaveform, WaveformData,
    WaveformLevel, WaveformPoint, PARTIAL_WAVEFORM_VERSION,
};
use om_core::param_id::DeckParam;
use om_engine::DjEngine;
use om_library::{PrepStatus, TrackRecord};
use om_testing::wait::{wait_until, DEFAULT_POLL};
use om_ui::library::{ImportStatus, LibraryServices, LoadError, TrackLoader, WaveformState};
use om_ui::widgets::deck_header::{format_key, KeyNotation};

/// A waveform analyser that publishes a first prefix, waits for the test to release it, then
/// returns the full payload. Its own state is shared so the test can watch both transitions.
struct PacedWaveform {
    started: Arc<AtomicBool>,
    release: Arc<AtomicBool>,
}

impl PacedWaveform {
    fn new() -> (Arc<Self>, Arc<AtomicBool>, Arc<AtomicBool>) {
        let started = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        (
            Arc::new(Self {
                started: Arc::clone(&started),
                release: Arc::clone(&release),
            }),
            started,
            release,
        )
    }
}

fn waveform_payload(points: usize) -> WaveformData {
    WaveformData::new(
        8000.0,
        64 * 64,
        WaveformLevel {
            samples_per_point: 64,
            points: vec![
                WaveformPoint {
                    min: -0.5,
                    max: 0.5,
                    loudness: 0.4,
                    low: 0.5,
                    mid: 0.2,
                    high: 0.1,
                };
                points
            ],
        },
    )
}

impl Analyzer for PacedWaveform {
    fn id(&self) -> &str {
        "waveform"
    }

    fn version(&self) -> i32 {
        1
    }

    fn analyze(&self, _clip: &AudioClip, context: &dyn AnalysisContext) -> Option<String> {
        context.publish_waveform(PartialWaveform {
            version: PARTIAL_WAVEFORM_VERSION,
            attempt: 0,
            revision: 1,
            progress: 0.5,
            data: Arc::new(waveform_payload(16)),
        });
        context.publish_waveform(PartialWaveform {
            version: PARTIAL_WAVEFORM_VERSION,
            attempt: 0,
            revision: 1,
            progress: 0.5,
            data: Arc::new(waveform_payload(32)),
        });
        self.started.store(true, Ordering::SeqCst);
        while !self.release.load(Ordering::SeqCst) && !context.is_cancelled() {
            std::thread::sleep(Duration::from_millis(1));
        }
        if context.is_cancelled() {
            return None;
        }
        Some(waveform_payload(64).to_json())
    }
}

#[derive(Clone, Copy)]
enum RetryMode {
    Fail,
    Cancel,
}

/// Fails or waits for cancellation on its first attempt, then succeeds on retry with a full
/// format-3 waveform.
struct RetryWaveform {
    mode: RetryMode,
    attempts: AtomicUsize,
    started: AtomicBool,
}

impl RetryWaveform {
    fn new(mode: RetryMode) -> Arc<Self> {
        Arc::new(Self {
            mode,
            attempts: AtomicUsize::new(0),
            started: AtomicBool::new(false),
        })
    }
}

impl Analyzer for RetryWaveform {
    fn id(&self) -> &str {
        "waveform"
    }

    fn version(&self) -> i32 {
        3
    }

    fn analyze(&self, _clip: &AudioClip, context: &dyn AnalysisContext) -> Option<String> {
        let attempt = self.attempts.fetch_add(1, Ordering::SeqCst);
        if attempt == 0 {
            match self.mode {
                RetryMode::Fail => return None,
                RetryMode::Cancel => {
                    self.started.store(true, Ordering::SeqCst);
                    while !context.is_cancelled() {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    return None;
                }
            }
        }
        Some(waveform_payload(64).to_json())
    }
}

#[derive(Default)]
struct MidWaveform {
    started: AtomicBool,
    release: AtomicBool,
}

impl Analyzer for MidWaveform {
    fn id(&self) -> &str {
        "waveform"
    }

    fn version(&self) -> i32 {
        3
    }

    fn analyze(&self, _clip: &AudioClip, context: &dyn AnalysisContext) -> Option<String> {
        self.started.store(true, Ordering::SeqCst);
        let mut revision = 0u64;
        while !self.release.load(Ordering::SeqCst) && !context.is_cancelled() {
            if context.wants_waveform() {
                revision += 1;
                context.publish_waveform(PartialWaveform {
                    version: PARTIAL_WAVEFORM_VERSION,
                    attempt: 0,
                    revision,
                    progress: (revision as f32 / 100.0).min(1.0),
                    data: Arc::new(waveform_payload(16)),
                });
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        if context.is_cancelled() {
            return None;
        }
        Some(waveform_payload(64).to_json())
    }
}

struct LoaderRig {
    dir: tempfile::TempDir,
    services: LibraryServices,
    engine: DjEngine,
    // Keeps the audio side alive so the engine's decks stay connected.
    _audio: om_engine::DjEngineAudio,
    loader: TrackLoader,
    counter: u32,
}

impl LoaderRig {
    fn new() -> Self {
        Self::with_options(memory_options())
    }

    fn with_options(options: om_ui::library::Options) -> Self {
        let mut services = make_services(options);
        let (engine, audio) = DjEngine::new(2);
        let loader = TrackLoader::new(&mut services, 2);
        Self {
            dir: tempfile::tempdir().unwrap(),
            services,
            engine,
            _audio: audio,
            loader,
            counter: 0,
        }
    }

    /// A real WAV in the temp dir, registered with the content hash the analysis cache uses.
    fn add_file(&mut self, name: &str, camelot: &str, exists: bool) -> i64 {
        let file = self.dir.path().join(name);
        if exists {
            self.counter += 1;
            write_wav(&file, 2.0, 220.0 + self.counter as f32 * 40.0);
        }
        let track = TrackRecord {
            path: file.to_string_lossy().into_owned(),
            content_hash: if exists {
                hash_file_content(&file).unwrap_or_default()
            } else {
                String::new()
            },
            title: name.to_owned(),
            artist: "Artist".to_owned(),
            camelot: camelot.to_owned(),
            key: "Am".to_owned(),
            ..TrackRecord::default()
        };
        self.services.library().tracks().insert(&track).unwrap()
    }

    /// A normal load: refused while the deck is playing.
    fn load(&mut self, deck: usize, track_id: i64) -> Result<(), LoadError> {
        self.loader
            .load(&self.engine, &mut self.services, deck, track_id, false)
    }

    /// Pumps the services and the loader until the deck has a waveform, or the timeout passes.
    fn wait_for_waveform(&mut self, deck: usize) -> bool {
        wait_until(Duration::from_secs(8), DEFAULT_POLL, || {
            self.services.pump();
            self.loader.pump(&self.engine, &self.services);
            self.loader.waveform(deck).is_some()
        })
    }

    fn loader_hash(&self, track_id: i64) -> String {
        let track = self.services.library().tracks().find_by_id(track_id);
        track.unwrap().unwrap().content_hash
    }

    fn prep_entries(&self) -> Vec<om_library::PrepEntry> {
        self.services.prep_queue().list().unwrap()
    }
}

#[test]
fn loads_the_file_into_the_deck_and_shows_metadata() {
    let mut rig = LoaderRig::new();
    let id = rig.add_file("one.wav", "8A", true);
    assert!(rig.load(0, id).is_ok());
    assert!(rig.engine.deck(0).is_loaded());
    assert!(!rig.engine.deck(1).is_loaded());

    let info = rig.loader.track_info(0);
    assert_eq!(info.title, "one.wav");
    assert_eq!(info.artist, "Artist");
    assert!(format_key(&info, KeyNotation::Camelot) == "8A");
    assert_eq!(rig.loader.loaded_track(0).map(|t| t.id), Some(id));
    assert!(rig.loader.loaded_track(1).is_none());
}

#[test]
fn an_unanalysed_track_is_queued_with_priority_and_filled_in_when_done() {
    let mut rig = LoaderRig::new();
    let first = rig.add_file("a.wav", "8A", true);
    let second = rig.add_file("b.wav", "8A", true);
    rig.services.prep_queue_mut().enqueue(first, false).unwrap(); // a normal item already waiting
    assert!(rig.load(0, second).is_ok());
    let entries = rig.prep_entries();
    assert!(entries.len() >= 2);
    assert!(rig.loader.waveform(0).is_none(), "not there yet");

    assert!(rig.wait_for_waveform(0));
    let grid = rig.engine.deck_control(0).grid().expect("grid applied");
    assert!((grid.bpm() - 128.0).abs() < 1e-6);
    assert_eq!(
        rig.loader.loaded_track(0).and_then(|t| t.bpm),
        Some(128.0),
        "written back"
    );
}

#[test]
fn an_already_analysed_track_loads_immediately_without_queueing() {
    let mut rig = LoaderRig::new();
    let id = rig.add_file("cached.wav", "8A", true);
    assert!(rig.load(0, id).is_ok());
    assert!(rig.wait_for_waveform(0));
    assert!(pump_until(&mut rig.services, |s| {
        s.prep_queue()
            .list()
            .map(|l| l.first().is_some_and(|e| e.status == PrepStatus::Done))
            .unwrap_or(false)
    }));

    // Same track on the other deck: results come from the cache.
    assert!(rig.load(1, id).is_ok());
    assert!(rig.loader.waveform(1).is_some());
    assert!(rig.engine.deck_control(1).grid().is_some());
    assert_eq!(
        rig.prep_entries()[0].status,
        PrepStatus::Done,
        "not re-queued"
    );
}

#[test]
fn loading_another_track_clears_the_old_waveform_and_grid() {
    let mut rig = LoaderRig::new();
    let a = rig.add_file("x.wav", "8A", true);
    assert!(rig.load(0, a).is_ok());
    assert!(rig.wait_for_waveform(0));
    rig.services.prep_queue_mut().cancel_all();
    let b = rig.add_file("y.wav", "8A", true);
    rig.services.prep_queue_mut().cancel_all();

    // y is not analysed: its load must not show x's data.
    assert!(rig.load(0, b).is_ok());
    assert!(rig.loader.waveform(0).is_none());
    assert!(rig.engine.deck_control(0).grid().is_none());
    assert!(rig.wait_for_waveform(0), "and then it does arrive");
}

#[test]
fn missing_files_and_bad_decks_fail_without_touching_the_deck() {
    let mut rig = LoaderRig::new();
    let missing = rig.add_file("gone.wav", "8A", false);
    let error = rig.load(0, missing).expect_err("missing file fails");
    assert!(error.to_string().contains("missing"), "{error}");
    assert!(!rig.engine.deck(0).is_loaded());

    let ok = rig.add_file("ok.wav", "8A", true);
    assert!(rig.load(5, ok).is_err(), "no such deck");
    assert!(rig.load(0, 99_999).is_err(), "unknown track id");
    assert!(rig.prep_entries().is_empty());
}

#[test]
fn suggested_deck_prefers_an_empty_idle_deck() {
    let mut rig = LoaderRig::new();
    assert_eq!(rig.loader.suggested_deck(&rig.engine), 0);
    let p = rig.add_file("p.wav", "8A", true);
    assert!(rig.load(0, p).is_ok());
    assert_eq!(rig.loader.suggested_deck(&rig.engine), 1);
    let q = rig.add_file("q.wav", "9A", true);
    assert!(rig.load(1, q).is_ok());
    assert_eq!(
        rig.loader.suggested_deck(&rig.engine),
        0,
        "both loaded and idle: the first"
    );
    rig.engine.deck(0).set_playing(true);
    assert_eq!(rig.loader.suggested_deck(&rig.engine), 1);
}

#[test]
fn reference_key_follows_the_playing_deck() {
    let mut rig = LoaderRig::new();
    assert_eq!(rig.loader.reference_camelot(&rig.engine), "");
    let p = rig.add_file("p.wav", "8A", true);
    assert!(rig.load(0, p).is_ok());
    let q = rig.add_file("q.wav", "9A", true);
    assert!(rig.load(1, q).is_ok());
    assert_eq!(
        rig.loader.reference_camelot(&rig.engine),
        "8A",
        "nothing playing: first loaded"
    );
    rig.engine.deck(1).set_playing(true);
    assert_eq!(rig.loader.reference_camelot(&rig.engine), "9A");
}

#[test]
fn a_playing_deck_refuses_a_load_unless_forced() {
    let mut rig = LoaderRig::new();
    let first = rig.add_file("first.wav", "8A", true);
    let second = rig.add_file("second.wav", "9A", true);
    rig.load(0, first).expect("first loads");
    rig.engine.deck(0).play();
    assert!(rig.engine.deck(0).is_playing());

    let refused = rig.load(0, second).expect_err("a playing deck refuses");
    assert_eq!(refused.to_string(), "deck is playing");
    assert!(rig.engine.deck(0).is_playing(), "the deck keeps playing");
    assert_eq!(rig.loader.loaded_track(0).map(|t| t.id), Some(first));

    rig.loader
        .load(&rig.engine, &mut rig.services, 0, second, true)
        .expect("an explicit force loads it");
    assert_eq!(rig.loader.loaded_track(0).map(|t| t.id), Some(second));
}

#[test]
fn a_failed_load_leaves_the_loaded_track_and_its_grid_alone() {
    let mut rig = LoaderRig::new();
    let keep = rig.add_file("keep.wav", "8A", true);
    rig.load(0, keep).expect("loads");
    assert!(rig.wait_for_waveform(0));
    let before = rig.engine.deck_control(0).grid().expect("analysed grid");

    let junk = rig.add_file("junk.wav", "8A", true);
    std::fs::write(rig.dir.path().join("junk.wav"), b"not audio").unwrap();
    assert!(rig.load(0, junk).is_err());

    let after = rig.engine.deck_control(0).grid().expect("grid restored");
    assert!((after.bpm() - before.bpm()).abs() < 1e-9);
    assert_eq!(rig.loader.loaded_track(0).map(|t| t.id), Some(keep));
}

fn saved_cues(rig: &LoaderRig, track_id: i64) -> Vec<(i32, i64)> {
    rig.services
        .library()
        .cues()
        .cues(track_id)
        .expect("cues")
        .into_iter()
        .map(|c| (c.slot, c.position_frames))
        .collect()
}

#[test]
fn a_hotcue_set_on_the_deck_is_saved_and_a_clear_deletes_it() {
    let mut rig = LoaderRig::new();
    let id = rig.add_file("cue.wav", "8A", true);
    assert!(rig.load(0, id).is_ok());

    rig.engine.deck(0).set_hotcue(3, 44_100);
    rig.loader.pump(&rig.engine, &rig.services);
    assert_eq!(saved_cues(&rig, id), vec![(3, 44_100)]);

    rig.engine.deck(0).clear_hotcue(3);
    rig.loader.pump(&rig.engine, &rig.services);
    assert!(saved_cues(&rig, id).is_empty());
}

#[test]
fn a_main_cue_is_saved_restored_and_cleared() {
    let mut rig = LoaderRig::new();
    let id = rig.add_file("main.wav", "8A", true);
    assert!(rig.load(0, id).is_ok());
    assert_eq!(rig.engine.deck(0).main_cue(), None);

    rig.engine.deck(0).set_main_cue(44_100);
    rig.loader.pump(&rig.engine, &rig.services);
    assert_eq!(
        saved_cues(&rig, id),
        vec![(om_library::MAIN_CUE_SLOT, 44_100)]
    );

    assert!(rig.load(0, id).is_ok());
    assert_eq!(rig.engine.deck(0).main_cue(), Some(44_100));
    rig.loader.pump(&rig.engine, &rig.services);
    assert_eq!(saved_cues(&rig, id).len(), 1, "restored, not rewritten");

    rig.engine.deck(0).clear_main_cue();
    rig.loader.pump(&rig.engine, &rig.services);
    assert!(saved_cues(&rig, id).is_empty(), "clear deletes the row");
}

#[test]
fn saved_cues_are_applied_on_load_and_the_outgoing_track_keeps_its_edits() {
    let mut rig = LoaderRig::new();
    let a = rig.add_file("a.wav", "8A", true);
    let b = rig.add_file("b.wav", "8A", true);
    rig.services
        .library()
        .cues()
        .set_cue(&om_library::CuePoint {
            track_id: b,
            slot: 5,
            position_frames: 9_000,
            ..Default::default()
        })
        .unwrap();

    assert!(rig.load(0, a).is_ok());
    assert_eq!(rig.engine.deck(0).hotcue(5), None, "a has no cue 5");
    rig.engine.deck(0).set_hotcue(1, 500);
    // Loading b before any pump: a's edit is written first, then b's cues go in.
    assert!(rig.load(0, b).is_ok());
    assert_eq!(rig.engine.deck(0).hotcue(5), Some(9_000));
    assert_eq!(
        rig.engine.deck(0).hotcue(1),
        None,
        "the bank was cleared by the load"
    );
    assert_eq!(saved_cues(&rig, a), vec![(1, 500)]);

    // And a's cue comes back when a is loaded again.
    assert!(rig.load(0, a).is_ok());
    assert_eq!(rig.engine.deck(0).hotcue(1), Some(500));
    rig.loader.pump(&rig.engine, &rig.services);
    assert_eq!(
        saved_cues(&rig, a),
        vec![(1, 500)],
        "restored, not rewritten"
    );
    assert_eq!(saved_cues(&rig, b), vec![(5, 9_000)], "b untouched");
}

#[test]
fn a_loaded_track_is_played_once_after_thirty_seconds_of_playing() {
    let mut rig = LoaderRig::new();
    let id = rig.add_file("played.wav", "8A", true);
    assert!(rig.load(0, id).is_ok());
    rig.engine.deck(0).set_playing(true);

    for _ in 0..29 {
        rig.loader
            .observe_playback(&rig.engine, rig.services.library(), Duration::from_secs(1));
    }
    assert!(rig
        .services
        .library()
        .tracks()
        .plays_for(id)
        .unwrap()
        .is_empty());

    rig.loader
        .observe_playback(&rig.engine, rig.services.library(), Duration::from_secs(1));
    rig.loader
        .observe_playback(&rig.engine, rig.services.library(), Duration::from_secs(5));
    let plays = rig.services.library().tracks().plays_for(id).unwrap();
    assert_eq!(plays.len(), 1, "one play per load");
    assert_eq!(plays[0].deck, Some(0));
    let track = rig
        .services
        .library()
        .tracks()
        .find_by_id(id)
        .unwrap()
        .unwrap();
    assert_eq!(track.play_count, 1);
    assert!(track.last_played_ms.is_some());
}

#[test]
fn paused_decks_record_no_play() {
    let mut rig = LoaderRig::new();
    let id = rig.add_file("paused.wav", "8A", true);
    assert!(rig.load(1, id).is_ok());
    for _ in 0..60 {
        rig.loader
            .observe_playback(&rig.engine, rig.services.library(), Duration::from_secs(1));
    }
    assert!(rig
        .services
        .library()
        .tracks()
        .plays_for(id)
        .unwrap()
        .is_empty());
}

#[test]
fn rekordbox_imported_hotcues_appear_on_load() {
    let mut rig = LoaderRig::new();
    let wav = rig.dir.path().join("imported.wav");
    write_wav(&wav, 2.0, 220.0);
    let xml = rig.dir.path().join("collection.xml");
    let collection = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<DJ_PLAYLISTS Version="1.0.0">
  <PRODUCT Name="test" Version="0" Company="none"/>
  <COLLECTION Entries="1">
    <TRACK TrackID="1" Name="Imported" Artist="Artist" TotalTime="2" SampleRate="44100"
           Location="file://localhost{}">
      <POSITION_MARK Name="Intro" Type="0" Start="1.000" Num="0"/>
      <POSITION_MARK Name="Drop" Type="0" Start="1.500" Num="3"/>
    </TRACK>
  </COLLECTION>
  <PLAYLISTS/>
</DJ_PLAYLISTS>"#,
        wav.display()
    );
    std::fs::write(&xml, collection).unwrap();
    rig.services.start_import(xml).expect("import starts");
    assert!(matches!(
        rig.services.import_status(),
        ImportStatus::Done(_)
    ));
    let id = rig
        .services
        .library()
        .tracks()
        .find_by_path(&wav.to_string_lossy())
        .unwrap()
        .expect("imported row")
        .id;

    assert!(rig.load(0, id).is_ok());
    assert_eq!(
        rig.engine.deck(0).hotcue(0),
        Some(44_100),
        "1.0 s at 44.1 kHz"
    );
    assert_eq!(
        rig.engine.deck(0).hotcue(3),
        Some(66_150),
        "1.5 s at 44.1 kHz"
    );
    assert_eq!(rig.engine.deck(0).hotcue(1), None);
}

#[test]
fn a_library_file_loaded_by_path_loads_as_its_track() {
    let mut rig = LoaderRig::new();
    let id = rig.add_file("known.wav", "8A", true);
    let path = rig.dir.path().join("known.wav");
    rig.loader
        .load_path(&rig.engine, &mut rig.services, 0, &path, false)
        .expect("a library file loads by path");
    assert!(rig.engine.deck(0).is_loaded());
    assert_eq!(rig.loader.loaded_track(0).map(|t| t.id), Some(id));
    assert_eq!(rig.loader.track_info(0).artist, "Artist");
}

#[test]
fn a_file_outside_the_library_plays_without_metadata_and_clears_the_old_track() {
    let mut rig = LoaderRig::new();
    let first = rig.add_file("first.wav", "8A", true);
    rig.load(0, first).expect("loads");
    assert!(rig.loader.loaded_track(0).is_some());

    let loose = rig.dir.path().join("loose.wav");
    write_wav(&loose, 1.0, 330.0);
    rig.loader
        .load_path(&rig.engine, &mut rig.services, 0, &loose, false)
        .expect("a loose file loads");
    assert!(rig.engine.deck(0).is_loaded());
    assert!(rig.loader.loaded_track(0).is_none(), "no library metadata");
    assert!(rig.loader.waveform(0).is_none());
    assert!(rig.engine.deck_control(0).grid().is_none());
}

#[test]
fn load_by_path_refuses_a_playing_deck_unless_forced() {
    let mut rig = LoaderRig::new();
    let first = rig.add_file("first.wav", "8A", true);
    rig.load(0, first).expect("loads");
    rig.engine.deck(0).play();

    let loose = rig.dir.path().join("loose.wav");
    write_wav(&loose, 1.0, 330.0);
    let refused = rig
        .loader
        .load_path(&rig.engine, &mut rig.services, 0, &loose, false)
        .expect_err("a playing deck refuses");
    assert_eq!(refused.to_string(), "deck is playing");
    assert!(rig.engine.deck(0).is_playing());
    assert_eq!(rig.loader.loaded_track(0).map(|t| t.id), Some(first));

    rig.loader
        .load_path(&rig.engine, &mut rig.services, 0, &loose, true)
        .expect("a forced load by path goes through");
    assert!(rig.loader.loaded_track(0).is_none());
}

#[test]
fn a_new_file_loaded_as_a_file_joins_the_library_and_gets_a_waveform() {
    let mut rig = LoaderRig::new();
    let loose = rig.dir.path().join("dropped.wav");
    write_wav(&loose, 1.0, 330.0);
    rig.loader
        .load_file(&rig.engine, &mut rig.services, 0, &loose, false)
        .expect("a new file loads");
    assert!(rig.engine.deck(0).is_loaded());
    let track = rig
        .loader
        .loaded_track(0)
        .expect("the file is a library track now");
    let stored = rig
        .services
        .library()
        .tracks()
        .find_by_path(&track.path)
        .unwrap();
    assert_eq!(stored.map(|t| t.id), Some(track.id));
    assert!(rig.wait_for_waveform(0), "the new track is analysed");
}

#[test]
fn a_known_file_loaded_as_a_file_keeps_its_track() {
    let mut rig = LoaderRig::new();
    let id = rig.add_file("known.wav", "8A", true);
    let path = rig.dir.path().join("known.wav");
    rig.loader
        .load_file(&rig.engine, &mut rig.services, 0, &path, false)
        .expect("loads");
    assert_eq!(rig.loader.loaded_track(0).map(|t| t.id), Some(id));
}

#[test]
fn load_file_refuses_a_playing_deck_and_files_it_cannot_read() {
    let mut rig = LoaderRig::new();
    let first = rig.add_file("first.wav", "8A", true);
    rig.load(0, first).expect("loads");
    rig.engine.deck(0).play();
    let loose = rig.dir.path().join("loose.wav");
    write_wav(&loose, 1.0, 330.0);
    let err = rig
        .loader
        .load_file(&rig.engine, &mut rig.services, 0, &loose, false)
        .expect_err("a playing deck refuses");
    assert_eq!(err.to_string(), "deck is playing");

    let text = rig.dir.path().join("notes.txt");
    std::fs::write(&text, "not audio").unwrap();
    let err = rig
        .loader
        .load_file(&rig.engine, &mut rig.services, 1, &text, false)
        .expect_err("not audio");
    assert!(
        err.to_string().contains("not a supported audio file"),
        "{err}"
    );
    assert!(!rig.engine.deck(1).is_loaded());
}

#[test]
fn load_by_path_reports_missing_files_and_bad_decks() {
    let mut rig = LoaderRig::new();
    let missing = rig.dir.path().join("nope.wav");
    let err = rig
        .loader
        .load_path(&rig.engine, &mut rig.services, 0, &missing, false)
        .expect_err("missing file");
    assert_eq!(err.to_string(), "file is missing");

    let loose = rig.dir.path().join("loose.wav");
    write_wav(&loose, 1.0, 330.0);
    let err = rig
        .loader
        .load_path(&rig.engine, &mut rig.services, 9, &loose, false)
        .expect_err("no such deck");
    assert_eq!(err.to_string(), "no such deck");
    assert!(!rig.engine.deck(0).is_loaded());
}

/// The cache directory name of `track_id`'s file as it is now.
fn entry_name(rig: &LoaderRig, track_id: i64) -> String {
    let tracks = rig.services.library().tracks();
    let hash = tracks.find_by_id(track_id).unwrap().unwrap().content_hash;
    format!("{hash}-htdemucs-v1")
}

/// A complete four-stem set for `track_id` in the rig's cache, registered as the track's row.
/// `corrupt` writes a garbage `vocals.wav` instead of a stereo file.
fn cache_stems(rig: &LoaderRig, track_id: i64, corrupt: bool) -> std::path::PathBuf {
    let dir_name = entry_name(rig, track_id);
    let dir = rig.dir.path().join("stems").join(&dir_name);
    std::fs::create_dir_all(&dir).unwrap();
    for (i, name) in ["drums", "bass", "vocals", "other"].iter().enumerate() {
        let file = dir.join(format!("{name}.wav"));
        if corrupt && *name == "vocals" {
            std::fs::write(&file, b"not a wav").unwrap();
        } else {
            stereo_stem(&file, 110.0 * (i + 1) as f64);
        }
    }
    rig.services
        .library()
        .track_stems()
        .set(&om_library::TrackStemsRecord {
            track_id,
            sep_id: "htdemucs".into(),
            version: 1,
            dir: dir_name,
            bytes: 0,
            created_ms: 0,
        })
        .unwrap();
    rig.dir.path().join("stems")
}

/// A stereo file the length of `write_wav`'s two-second clip, so the stems match the main file.
fn stereo_stem(path: &std::path::Path, freq: f64) {
    let frames = 2 * 44_100;
    let mono = om_testing::signals::sine_amp(freq, 0.25, 44_100.0, frames);
    let samples: Vec<i16> = mono
        .iter()
        .flat_map(|s| {
            let v = (s * 32767.0) as i16;
            [v, v]
        })
        .collect();
    om_testing::wav::write_pcm16_wav(path, 2, 44_100, &samples);
}

#[test]
fn stems_made_from_an_earlier_version_of_the_file_do_not_count() {
    let mut rig = LoaderRig::new();
    let id = rig.add_file("a.wav", "8A", true);
    let root = cache_stems(&rig, id, false);
    rig.loader.configure_stems(source(root), true, None);
    let library = rig.services.library();
    assert!(rig.loader.cached_stems(library, id).is_some());
    let tracks = library.tracks();
    let mut track = tracks.find_by_id(id).unwrap().unwrap();
    track.content_hash = "cd".repeat(32);
    tracks.update(&track).unwrap();
    assert!(rig.loader.cached_stems(library, id).is_none());
}

fn source(root: std::path::PathBuf) -> Option<om_ui::library::StemSource> {
    Some(om_ui::library::StemSource {
        root,
        sep_id: "htdemucs".into(),
        version: 1,
    })
}

#[test]
fn cached_stems_load_with_the_track_when_auto_load_is_on() {
    let mut rig = LoaderRig::new();
    let track = rig.add_file("song.wav", "8A", true);
    let root = cache_stems(&rig, track, false);
    rig.loader.configure_stems(source(root), true, None);
    rig.load(0, track).expect("loads");
    assert!(rig.engine.deck(0).has_stems());
    assert_eq!(rig.loader.stem_note(0), None);
}

#[test]
fn auto_load_off_leaves_the_track_plain_even_with_a_cache() {
    let mut rig = LoaderRig::new();
    let track = rig.add_file("song.wav", "8A", true);
    let root = cache_stems(&rig, track, false);
    rig.loader.configure_stems(source(root), false, None);
    rig.load(0, track).expect("loads");
    assert!(!rig.engine.deck(0).has_stems());
}

#[test]
fn toggle_stems_loads_and_clears_while_stopped_and_refuses_while_playing() {
    let mut rig = LoaderRig::new();
    let track = rig.add_file("song.wav", "8A", true);
    let root = cache_stems(&rig, track, false);
    rig.loader.configure_stems(source(root), false, None);
    rig.load(0, track).expect("loads");

    let on = rig
        .loader
        .toggle_stems(&rig.engine, &rig.services, 0)
        .expect("stopped deck loads stems");
    assert!(on && rig.engine.deck(0).has_stems());

    rig.engine.deck(0).play();
    let refused = rig
        .loader
        .toggle_stems(&rig.engine, &rig.services, 0)
        .expect_err("a playing deck does not switch mode");
    assert_eq!(refused.to_string(), "stop the deck to switch stems");
    assert!(rig.engine.deck(0).has_stems(), "the mode is unchanged");

    rig.engine.deck(0).pause();
    assert!(!rig
        .loader
        .toggle_stems(&rig.engine, &rig.services, 0)
        .unwrap());
    assert!(!rig.engine.deck(0).has_stems());
}

#[test]
fn a_track_without_a_cached_set_has_no_stems_to_toggle() {
    let mut rig = LoaderRig::new();
    let track = rig.add_file("song.wav", "8A", true);
    rig.loader
        .configure_stems(source(rig.dir.path().join("stems")), true, None);
    rig.load(0, track).expect("loads");
    let err = rig
        .loader
        .toggle_stems(&rig.engine, &rig.services, 0)
        .expect_err("no cache row");
    assert_eq!(err.to_string(), "no stems \u{2014} Prepare stems");
    assert!(!rig.engine.deck(0).has_stems());
}

#[test]
fn a_cache_row_whose_files_are_gone_loads_plain_without_a_note() {
    let mut rig = LoaderRig::new();
    let track = rig.add_file("song.wav", "8A", true);
    let root = cache_stems(&rig, track, false);
    std::fs::remove_dir_all(root.join(entry_name(&rig, track))).unwrap();
    rig.loader.configure_stems(source(root), true, None);
    rig.load(0, track).expect("the track still loads");
    assert!(!rig.engine.deck(0).has_stems());
    assert_eq!(
        rig.loader.stem_note(0),
        None,
        "missing files are not an error"
    );
}

#[test]
fn a_corrupt_stem_file_leaves_the_deck_plain_with_a_status_note() {
    let mut rig = LoaderRig::new();
    let track = rig.add_file("song.wav", "8A", true);
    let root = cache_stems(&rig, track, true);
    rig.loader.configure_stems(source(root), true, None);
    rig.load(0, track).expect("the track loads");
    assert!(!rig.engine.deck(0).has_stems());
    assert!(rig.engine.deck(0).is_loaded());
    assert!(rig.loader.stem_note(0).is_some_and(
        |note| note.starts_with("stems failed:") && note.ends_with("playing the plain track")
    ));
}

#[test]
fn starting_cached_stems_marks_the_entry_as_recently_used() {
    let mut rig = LoaderRig::new();
    let track = rig.add_file("song.wav", "8A", true);
    let root = cache_stems(&rig, track, false);
    let entry = root.join(entry_name(&rig, track));
    let meta = entry.join("meta.json");
    std::fs::write(&meta, "{}").unwrap();
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(7200);
    std::fs::File::options()
        .write(true)
        .open(&meta)
        .unwrap()
        .set_modified(old)
        .unwrap();
    rig.loader.configure_stems(source(root), true, None);
    rig.load(0, track).expect("loads");
    assert!(rig.engine.deck(0).has_stems());
    let mtime = std::fs::metadata(&meta).unwrap().modified().unwrap();
    let age = std::time::SystemTime::now().duration_since(mtime).unwrap();
    assert!(age < std::time::Duration::from_secs(600), "age {age:?}");
}

fn has_spectrum(rig: &LoaderRig, deck: usize) -> Option<bool> {
    rig.loader.waveform(deck).map(|w| w.has_spectrum())
}

#[test]
fn a_format_one_waveform_shows_a_silhouette_and_rebuilds_with_the_spectrum() {
    let cache_dir = tempfile::tempdir().unwrap();
    let cache_path = cache_dir.path().join("analysis.db");
    let mut options = memory_options();
    options.cache_path = cache_path.to_string_lossy().into_owned();
    options.analyzers = Some(registry_with(Some(std::sync::Arc::new(
        om_analysis::WaveformAnalyzer::default(),
    ))));
    let mut rig = LoaderRig::with_options(options);
    let id = rig.add_file("old.wav", "8A", true);
    let hash = rig.loader_hash(id);

    // The cache holds what the first release wrote: format 1, analyser version 1.
    let v1 = legacy_waveform_json();
    let cache = om_analysis::SqliteResultCache::open(&cache_path.to_string_lossy()).unwrap();
    assert!(om_analysis::ResultCache::store(
        &cache, &hash, "waveform", 1, &v1
    ));
    let bpm = om_analysis::BpmResult {
        bpm: 120.0,
        confidence: 1.0,
        grid: om_analysis::BeatGridModel::constant(120.0, 8000.0, 0.0, 4),
    };
    assert!(om_analysis::ResultCache::store(
        &cache,
        &hash,
        "bpm",
        1,
        &bpm.to_json()
    ));

    assert!(rig.load(0, id).is_ok(), "the track loads at once");
    assert_eq!(
        has_spectrum(&rig, 0),
        Some(false),
        "neutral silhouette while it rebuilds"
    );
    assert!(
        wait_until(Duration::from_secs(8), DEFAULT_POLL, || {
            rig.services.pump();
            rig.loader.pump(&rig.engine, &rig.services);
            has_spectrum(&rig, 0) == Some(true)
        }),
        "the rebuilt waveform replaces it"
    );
}

/// What the structure analyser's first version cached.
const VERSION_ONE_STRUCTURE: &str = r#"{"version":1,"onsets":[],"energyHop":0.5,"energy":[],
    "sections":[{"start":0,"end":1,"energy":0.3,"label":"intro"},
                {"start":1,"end":2,"energy":0.9,"label":"main"}],"mixIn":1,"mixOut":2}"#;

#[test]
fn a_version_one_structure_serves_until_loading_the_track_renews_it() {
    let cache_dir = tempfile::tempdir().unwrap();
    let cache_path = cache_dir.path().join("analysis.db");
    let mut options = memory_options();
    options.cache_path = cache_path.to_string_lossy().into_owned();
    options.analyzers = Some(std::sync::Arc::new(om_analysis::AnalyzerRegistry::builtin()));
    let mut rig = LoaderRig::with_options(options);
    let id = rig.add_file("old.wav", "8A", true);
    let hash = rig.loader_hash(id);
    let track = rig.services.library().tracks().find_by_id(id);
    let track = track.unwrap().unwrap();
    assert!(!rig.services.structure_outdated(&track), "nothing cached");

    // Everything but the structure is current, so only the old structure asks for a new analysis.
    rig.services.prep_queue_mut().enqueue(id, true).unwrap();
    assert!(wait_until(Duration::from_secs(20), DEFAULT_POLL, || {
        !rig.services.pump()
    }));
    assert!(!rig.services.structure_outdated(&track), "just analysed");
    let cache = om_analysis::SqliteResultCache::open(&cache_path.to_string_lossy()).unwrap();
    assert!(om_analysis::ResultCache::store(
        &cache,
        &hash,
        "structure",
        om_analysis::LEGACY_STRUCTURE_VERSION,
        VERSION_ONE_STRUCTURE
    ));

    assert!(rig.services.structure_outdated(&track));
    let old = rig.services.structure_for(&track).expect("still readable");
    assert_eq!(old.sections.len(), 2);
    assert_eq!((old.mix_in_seconds, old.mix_out_seconds), (1.0, 2.0));

    assert!(rig.load(0, id).is_ok());
    assert!(
        wait_until(Duration::from_secs(20), DEFAULT_POLL, || {
            rig.services.pump();
            rig.services.cached_analysis(&track, "structure").is_some()
        }),
        "loading the track analyses it again"
    );
    assert!(!rig.services.structure_outdated(&track));
    let fresh = rig.services.structure_for(&track).expect("new structure");
    assert_ne!(fresh, old);
    rig.loader.pump(&rig.engine, &rig.services);
    let shown = rig
        .loader
        .structure(0)
        .expect("the deck's cached structure");
    assert_eq!(shown.sections.len(), fresh.sections.len());
}

/// A rig whose structure analyser (at `version`) finds phrases from bar `first_bar`.
fn phrased_options(version: i32, first_bar: u32) -> om_ui::library::Options {
    let mut options = memory_options();
    options.analyzers = Some(registry_with(Some(std::sync::Arc::new(FixedAnalyzer {
        id: "structure".to_owned(),
        version,
        payload: phrased_structure_json(first_bar),
    }))));
    options
}

fn phrase_of(rig: &LoaderRig, deck: usize) -> Option<(f64, u32)> {
    let phrase = rig.engine.sync().phrase(deck);
    phrase.map(|p| (p.first_beat, p.beats))
}

#[test]
fn the_deck_gets_the_phrases_with_the_grid_and_loses_them_with_the_track() {
    let mut rig = LoaderRig::with_options(phrased_options(1, 2));
    let id = rig.add_file("a.wav", "8A", true);
    rig.load(0, id).expect("loads");
    assert_eq!(phrase_of(&rig, 0), None, "not analysed yet");
    assert!(rig.wait_for_waveform(0));
    assert_eq!(
        phrase_of(&rig, 0),
        Some((8.0, 32)),
        "when the analysis ends"
    );
    rig.load(1, id).expect("loads");
    assert_eq!(
        phrase_of(&rig, 1),
        Some((8.0, 32)),
        "at once from the cache"
    );

    let junk = rig.add_file("junk.wav", "8A", true);
    std::fs::write(rig.dir.path().join("junk.wav"), b"not audio").unwrap();
    assert!(rig.load(1, junk).is_err());
    assert_eq!(
        phrase_of(&rig, 1),
        Some((8.0, 32)),
        "back with the old grid"
    );

    let other = rig.add_file("b.wav", "8A", true);
    rig.load(1, other).expect("loads");
    assert_eq!(phrase_of(&rig, 1), None, "never the old track's phrases");
}

#[test]
fn a_renewed_structure_changes_the_phrase_and_leaves_the_grid() {
    let cache_dir = tempfile::tempdir().unwrap();
    let cache_path = cache_dir.path().join("analysis.db");
    let cache_path = cache_path.to_string_lossy();
    let mut options = phrased_options(om_analysis::LEGACY_STRUCTURE_VERSION + 1, 3);
    options.cache_path = cache_path.clone().into_owned();
    let mut rig = LoaderRig::with_options(options);
    let id = rig.add_file("old.wav", "8A", true);
    let hash = rig.loader_hash(id);
    let cache = om_analysis::SqliteResultCache::open(&cache_path).unwrap();
    for (analyser, payload) in [
        ("bpm", bpm_json(128.0)),
        ("waveform", waveform_json()),
        ("structure", phrased_structure_json(1)),
    ] {
        assert!(om_analysis::ResultCache::store(
            &cache, &hash, analyser, 1, &payload
        ));
    }

    rig.load(0, id).expect("loads");
    assert_eq!(phrase_of(&rig, 0), Some((4.0, 32)), "the old one serves");
    let grid = rig.engine.deck_control(0).grid().expect("grid");
    assert!(
        wait_until(Duration::from_secs(8), DEFAULT_POLL, || {
            rig.services.pump();
            rig.loader.pump(&rig.engine, &rig.services);
            phrase_of(&rig, 0) == Some((12.0, 32))
        }),
        "the renewed one replaces it"
    );
    let after = rig.engine.deck_control(0).grid().expect("grid");
    assert!(
        std::sync::Arc::ptr_eq(&grid, &after),
        "a grid set again makes a playing deck choose its tempo multiple anew"
    );
}

/// Live stems the loader sees: a state the test sets, and every register and unregister.
struct FakeLive {
    state: std::sync::Mutex<om_ui::stems::LiveStemsState>,
    registered: std::sync::Mutex<Vec<(u64, std::path::PathBuf)>>,
    unregistered: std::sync::Mutex<Vec<u64>>,
}

impl FakeLive {
    fn new(state: om_ui::stems::LiveStemsState) -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self {
            state: std::sync::Mutex::new(state),
            registered: std::sync::Mutex::new(Vec::new()),
            unregistered: std::sync::Mutex::new(Vec::new()),
        })
    }

    fn set(&self, state: om_ui::stems::LiveStemsState) {
        *self.state.lock().unwrap() = state;
    }

    fn registered(&self) -> Vec<u64> {
        self.registered
            .lock()
            .unwrap()
            .iter()
            .map(|r| r.0)
            .collect()
    }

    fn unregistered(&self) -> Vec<u64> {
        self.unregistered.lock().unwrap().clone()
    }
}

fn ready() -> om_ui::stems::LiveStemsState {
    om_ui::stems::LiveStemsState::Ready(om_ui::stems::LiveStemsReady {
        tier: "full".into(),
        device: "cpu".into(),
        t_ms: 40.0,
        expected_gap_ms: 290.0,
        asleep: false,
        notes: Vec::new(),
    })
}

impl om_ui::stems::LiveStemProvider for FakeLive {
    fn state(&self) -> om_ui::stems::LiveStemsState {
        self.state.lock().unwrap().clone()
    }

    fn register(&self, track: &std::path::Path) -> Result<om_ui::stems::LiveRegistration, String> {
        let state = self.state();
        if !state.is_ready() {
            return Err(state.line());
        }
        use om_engine::deck::{SegmentGrid, StemWake, StemWindow};
        let grid = SegmentGrid::new(8_192, 6_144, 44_100, 44_100).map_err(|e| e.to_string())?;
        let window = StemWindow::new(grid, 2, std::sync::Arc::new(StemWake::new()))
            .map_err(|e| e.to_string())?;
        let mut registered = self.registered.lock().unwrap();
        let id = registered.len() as u64 + 1;
        registered.push((id, track.to_owned()));
        Ok(om_ui::stems::LiveRegistration {
            id,
            window: std::sync::Arc::new(window),
        })
    }

    fn unregister(&self, id: u64) {
        self.unregistered.lock().unwrap().push(id);
    }

    fn is_live(&self, id: u64) -> bool {
        self.state().is_ready() && !self.unregistered().contains(&id)
    }
}

#[test]
fn a_deck_whose_live_stems_stop_goes_back_to_the_plain_track() {
    use om_ui::stems::{LiveStemsState, LiveUnavailable};
    let mut rig = LoaderRig::new();
    let first = rig.add_file("a.wav", "8A", true);
    let live = FakeLive::new(ready());
    with_live(&mut rig, &live);
    rig.load(0, first).expect("loads");
    let deck = rig.engine.deck(0);
    assert!(deck.has_stems());
    let control = deck.stem_control();
    control.set_muted(2, true);
    deck.play();

    live.set(LiveStemsState::Unavailable(LiveUnavailable::Failed(
        "the model broke".into(),
    )));
    rig.loader.pump(&rig.engine, &rig.services);

    let deck = rig.engine.deck(0);
    assert!(!deck.has_stems(), "the pads go back to disabled");
    assert_eq!(deck.live_stems().state, om_core::LiveStemState::Off);
    assert!(deck.is_playing(), "playback is not interrupted");
    assert_eq!(rig.loader.live_id(0), None);
    assert_eq!(live.unregistered(), [1]);
    let note = rig.loader.stem_note(0).expect("says why");
    assert!(note.contains("the model broke"), "{note}");

    // Switched off says so too, and a later load starts clean.
    live.set(ready());
    rig.engine.deck(0).pause();
    rig.load(0, first).expect("loads again");
    live.set(LiveStemsState::Off);
    rig.loader.pump(&rig.engine, &rig.services);
    assert!(!rig.engine.deck(0).has_stems());
    assert_eq!(
        rig.loader.stem_note(0),
        Some("live stems stopped; playing the plain track")
    );
}

fn with_live(rig: &mut LoaderRig, live: &std::sync::Arc<FakeLive>) {
    let provider: std::sync::Arc<dyn om_ui::stems::LiveStemProvider> = live.clone();
    rig.loader.configure_live(Some(provider));
}

#[test]
fn a_track_without_cached_stems_gets_live_stems_when_they_are_ready() {
    let mut rig = LoaderRig::new();
    let track = rig.add_file("song.wav", "8A", true);
    rig.loader
        .configure_stems(source(rig.dir.path().join("stems")), true, None);
    let live = FakeLive::new(ready());
    with_live(&mut rig, &live);
    rig.load(0, track).expect("loads");
    assert_eq!(live.registered(), [1]);
    assert_eq!(rig.loader.live_id(0), Some(1));
    assert!(rig.engine.deck(0).has_stems());
    assert_ne!(
        rig.engine.deck(0).live_stems().state,
        om_core::LiveStemState::Off,
        "the deck plays live stems (pending until the window fills)"
    );
    assert_eq!(rig.loader.stem_note(0), None);
}

#[test]
fn cached_stems_win_over_live_stems() {
    let mut rig = LoaderRig::new();
    let track = rig.add_file("song.wav", "8A", true);
    let root = cache_stems(&rig, track, false);
    rig.loader.configure_stems(source(root), true, None);
    let live = FakeLive::new(ready());
    with_live(&mut rig, &live);
    rig.load(0, track).expect("loads");
    assert!(rig.engine.deck(0).has_stems());
    assert!(
        live.registered().is_empty(),
        "a cached track never separates live"
    );
    assert_eq!(rig.loader.live_id(0), None);
}

#[test]
fn unavailable_or_off_live_stems_load_the_plain_track() {
    use om_ui::stems::{LiveStemsState, LiveUnavailable};
    let mut rig = LoaderRig::new();
    let track = rig.add_file("song.wav", "8A", true);
    let live = FakeLive::new(LiveStemsState::Unavailable(
        LiveUnavailable::LicenceNotAccepted,
    ));
    with_live(&mut rig, &live);
    rig.load(0, track).expect("loads");
    assert!(!rig.engine.deck(0).has_stems());
    let note = rig.loader.stem_note(0).expect("a note").to_owned();
    assert!(
        note.starts_with("Live stems unavailable: the model licence")
            && note.ends_with("playing the plain track"),
        "{note}"
    );
    live.set(LiveStemsState::Off);
    rig.load(1, track).expect("loads");
    assert!(!rig.engine.deck(1).has_stems());
    assert_eq!(rig.loader.stem_note(1), None, "off by choice says nothing");
    assert!(live.registered().is_empty());
}

#[test]
fn a_track_loaded_while_live_stems_start_gets_them_once_ready_if_stopped() {
    use om_ui::stems::LiveStemsState;
    let mut rig = LoaderRig::new();
    let track = rig.add_file("song.wav", "8A", true);
    let live = FakeLive::new(LiveStemsState::Starting);
    with_live(&mut rig, &live);
    rig.load(0, track).expect("loads");
    assert!(rig
        .loader
        .stem_note(0)
        .is_some_and(|n| n.starts_with("live stems are starting")));
    rig.loader.pump(&rig.engine, &rig.services);
    assert!(live.registered().is_empty(), "still starting");
    live.set(ready());
    rig.engine.deck(0).play();
    rig.loader.pump(&rig.engine, &rig.services);
    assert!(
        live.registered().is_empty(),
        "a playing deck does not switch mode"
    );
    rig.engine.deck(0).pause();
    rig.loader.pump(&rig.engine, &rig.services);
    assert_eq!(live.registered(), [1]);
    assert!(rig.engine.deck(0).has_stems());
    assert_eq!(rig.loader.stem_note(0), None);
}

#[test]
fn loading_another_track_or_switching_stems_off_unregisters_the_live_deck() {
    let mut rig = LoaderRig::new();
    let first = rig.add_file("a.wav", "8A", true);
    let second = rig.add_file("b.wav", "8A", true);
    let live = FakeLive::new(ready());
    with_live(&mut rig, &live);
    rig.load(0, first).expect("loads");
    rig.load(0, second).expect("loads");
    assert_eq!(live.registered(), [1, 2]);
    assert_eq!(live.unregistered(), [1], "the old track's separation stops");
    assert_eq!(rig.loader.live_id(0), Some(2));
    let on = rig
        .loader
        .toggle_stems(&rig.engine, &rig.services, 0)
        .expect("stops");
    assert!(!on && !rig.engine.deck(0).has_stems());
    assert_eq!(live.unregistered(), [1, 2]);
    assert_eq!(rig.loader.live_id(0), None);
    let on = rig
        .loader
        .toggle_stems(&rig.engine, &rig.services, 0)
        .expect("live again");
    assert!(on && rig.engine.deck(0).has_stems());
    assert_eq!(live.registered(), [1, 2, 3]);
}

#[test]
fn a_failed_load_keeps_the_live_deck_registered() {
    let mut rig = LoaderRig::new();
    let first = rig.add_file("a.wav", "8A", true);
    let missing = rig.add_file("gone.wav", "8A", false);
    let live = FakeLive::new(ready());
    with_live(&mut rig, &live);
    rig.load(0, first).expect("loads");
    assert!(rig.load(0, missing).is_err());
    assert!(
        live.unregistered().is_empty(),
        "the deck still plays the first track"
    );
    assert_eq!(rig.loader.live_id(0), Some(1));
}

fn pump_paced(rig: &mut LoaderRig, mut done: impl FnMut(&LoaderRig) -> bool) -> bool {
    wait_until(Duration::from_secs(8), DEFAULT_POLL, || {
        rig.services.pump();
        rig.loader.pump(&rig.engine, &rig.services);
        done(rig)
    })
}

#[test]
fn the_deck_fills_from_a_live_prefix_and_lands_bpm_and_grid_on_completion() {
    let (paced, started, release) = PacedWaveform::new();
    let mut options = memory_options();
    options.analyzers = Some(registry_with(Some(paced)));
    let mut rig = LoaderRig::with_options(options);
    let id = rig.add_file("paced.wav", "8A", true);
    rig.load(0, id).expect("loads");
    assert_eq!(
        rig.loader.waveform_progress(0).state,
        WaveformState::Pending
    );
    assert!(rig.loader.waveform(0).is_none());
    assert!(pump_paced(&mut rig, |rig| {
        started.load(Ordering::SeqCst)
            && rig.loader.waveform_progress(0).state == WaveformState::Partial
    }));
    assert!(started.load(Ordering::SeqCst));
    let progress = rig.loader.waveform_progress(0);
    assert_eq!(progress.coverage, 0.25);
    assert_eq!(progress.version, PARTIAL_WAVEFORM_VERSION);
    assert_eq!(progress.revision, 1, "a repeated revision is ignored");
    assert!(progress.attempt > 0);
    let partial = rig.loader.waveform(0).expect("prefix shown");
    assert_eq!(partial.levels()[0].points.len(), 16);
    assert!(
        rig.engine.deck_control(0).grid().is_none(),
        "metadata waits for the analysis job"
    );
    assert_eq!(rig.loader.track_info(0).bpm, 0.0);

    release.store(true, Ordering::SeqCst);
    assert!(pump_paced(&mut rig, |rig| {
        rig.loader.waveform_progress(0).state == WaveformState::Complete
    }));
    let done = rig.loader.waveform_progress(0);
    assert_eq!(done.coverage, 1.0);
    assert_eq!(
        rig.loader.waveform(0).expect("full").levels()[0]
            .points
            .len(),
        64
    );
    assert!((rig.loader.track_info(0).bpm - 128.0).abs() < 1e-9);
    let grid = rig.engine.deck_control(0).grid().expect("grid landed");
    assert!((grid.bpm() - 128.0).abs() < 1e-9);
}

#[test]
fn switching_tracks_never_shows_the_previous_tracks_prefix() {
    let (paced, _started, release) = PacedWaveform::new();
    let mut options = memory_options();
    options.analyzers = Some(registry_with(Some(paced)));
    let mut rig = LoaderRig::with_options(options);
    let first = rig.add_file("first.wav", "8A", true);
    let second = rig.add_file("second.wav", "8A", true);
    rig.load(0, first).expect("first loads");
    assert!(pump_paced(&mut rig, |rig| {
        rig.loader.waveform_progress(0).state == WaveformState::Partial
    }));
    let first_attempt = rig.loader.waveform_progress(0).attempt;
    rig.load(0, second).expect("second loads");
    let switched = rig.loader.waveform_progress(0);
    assert_eq!(switched.state, WaveformState::Pending);
    assert!(rig.loader.waveform(0).is_none());
    assert!(pump_paced(&mut rig, |rig| {
        let progress = rig.loader.waveform_progress(0);
        progress.state == WaveformState::Partial && progress.attempt > first_attempt
    }));
    release.store(true, Ordering::SeqCst);
    assert!(pump_paced(&mut rig, |rig| {
        rig.loader.waveform_progress(0).state == WaveformState::Complete
    }));
    assert_eq!(
        rig.loader.waveform(0).expect("second full").levels()[0]
            .points
            .len(),
        64
    );
}

fn retry_after_complete_waveform(mode: RetryMode) {
    let cache_dir = tempfile::tempdir().unwrap();
    let cache_path = cache_dir.path().join("analysis.db");
    let waveform = RetryWaveform::new(mode);
    let mut options = memory_options();
    options.cache_path = cache_path.to_string_lossy().into_owned();
    options.analyzers = Some(registry_with(Some(waveform.clone())));
    let mut rig = LoaderRig::with_options(options);
    let id = rig.add_file("retry.wav", "8A", true);
    let hash = rig.loader_hash(id);
    let cache = om_analysis::SqliteResultCache::open(&cache_path.to_string_lossy()).unwrap();
    assert!(om_analysis::ResultCache::store(
        &cache,
        &hash,
        "waveform",
        1,
        &legacy_waveform_json(),
    ));

    rig.load(0, id).expect("loads with legacy silhouette");
    assert_eq!(
        rig.loader.waveform_progress(0).state,
        WaveformState::Complete
    );
    assert_eq!(has_spectrum(&rig, 0), Some(false), "legacy silhouette");
    assert_eq!(rig.loader.track_info(0).bpm, 0.0);
    assert!(rig.engine.deck_control(0).grid().is_none());

    // The first job fails or is cancelled; the legacy waveform stays complete and analysis is
    // still pending a successful result.
    if matches!(mode, RetryMode::Cancel) {
        assert!(pump_paced(&mut rig, |_| waveform
            .started
            .load(Ordering::SeqCst)));
        rig.services.prep_queue_mut().cancel(id);
    }
    let target = match mode {
        RetryMode::Fail => PrepStatus::Failed,
        RetryMode::Cancel => PrepStatus::Cancelled,
    };
    assert!(wait_until(Duration::from_secs(8), DEFAULT_POLL, || {
        rig.services.pump();
        rig.loader.pump(&rig.engine, &rig.services);
        rig.services.prep_queue().list().unwrap()[0].status == target
    }));
    rig.services.pump();
    rig.loader.pump(&rig.engine, &rig.services);
    assert_eq!(
        rig.loader.waveform_progress(0).state,
        WaveformState::Complete,
        "the legacy complete waveform survives the failed attempt"
    );
    assert_eq!(has_spectrum(&rig, 0), Some(false));
    assert_eq!(rig.loader.track_info(0).bpm, 0.0);
    assert!(rig.engine.deck_control(0).grid().is_none());

    // Retrying re-arms the deck; Done must refresh metadata, grid and the replacement waveform.
    rig.services.prep_queue_mut().enqueue(id, true).unwrap();
    assert!(pump_paced(&mut rig, |rig| {
        rig.loader.waveform_progress(0).state == WaveformState::Complete
            && has_spectrum(rig, 0) == Some(true)
            && (rig.loader.track_info(0).bpm - 128.0).abs() < 1e-9
    }));
    assert_eq!(
        rig.loader.waveform(0).expect("replacement").levels()[0]
            .points
            .len(),
        64
    );
    assert_eq!(rig.loader.track_info(0).camelot, "8A");
    assert_eq!(rig.loader.track_info(0).key, "Am");
    let grid = rig.engine.deck_control(0).grid().expect("grid landed");
    assert!((grid.bpm() - 128.0).abs() < 1e-9);
    assert_eq!(waveform.attempts.load(Ordering::SeqCst), 2);
}

#[test]
fn loading_a_track_mid_analysis_turns_on_its_partial_waveform_stream() {
    let mid = Arc::new(MidWaveform::default());
    let mut options = memory_options();
    options.analyzers = Some(registry_with(Some(mid.clone())));
    let mut rig = LoaderRig::with_options(options);
    let id = rig.add_file("mid.wav", "8A", true);

    rig.services.prep_queue_mut().enqueue(id, true).unwrap();
    assert!(wait_until(Duration::from_secs(8), DEFAULT_POLL, || {
        rig.services.pump();
        mid.started.load(Ordering::SeqCst)
    }));
    assert!(!rig.services.prep_queue().is_watched(id));
    let running = rig
        .services
        .prep_queue()
        .running_job(id)
        .expect("in flight");
    assert!(
        running.partial_waveform().is_none(),
        "a background job starts without partials"
    );

    rig.load(0, id).expect("loads mid-analysis");
    assert!(rig.services.prep_queue().is_watched(id));
    assert!(pump_paced(&mut rig, |rig| {
        rig.loader.waveform_progress(0).state == WaveformState::Partial
            && rig.loader.waveform(0).is_some()
    }));
    assert_eq!(rig.loader.waveform(0).unwrap().levels()[0].points.len(), 16);

    mid.release.store(true, Ordering::SeqCst);
    assert!(pump_paced(&mut rig, |rig| {
        rig.loader.waveform_progress(0).state == WaveformState::Complete
            && rig
                .loader
                .waveform(0)
                .is_some_and(|w| w.levels()[0].points.len() == 64)
    }));
    assert!((rig.loader.track_info(0).bpm - 128.0).abs() < 1e-9);
    assert!(rig.engine.deck_control(0).grid().is_some());
}

#[test]
fn retrying_after_a_failure_refreshes_metadata_grid_and_replacement_waveform() {
    retry_after_complete_waveform(RetryMode::Fail);
}

#[test]
fn retrying_after_a_cancellation_refreshes_metadata_grid_and_replacement_waveform() {
    retry_after_complete_waveform(RetryMode::Cancel);
}

#[test]
fn cancelling_analysis_clears_the_prefix_and_keeps_it_from_coming_back() {
    let (paced, _started, release) = PacedWaveform::new();
    let mut options = memory_options();
    options.analyzers = Some(registry_with(Some(paced)));
    let mut rig = LoaderRig::with_options(options);
    let id = rig.add_file("paced.wav", "8A", true);
    rig.load(0, id).expect("loads");
    assert!(pump_paced(&mut rig, |rig| {
        rig.loader.waveform_progress(0).state == WaveformState::Partial
    }));
    rig.services.prep_queue_mut().cancel(id);
    rig.services.pump();
    rig.loader.pump(&rig.engine, &rig.services);
    let cancelled = rig.loader.waveform_progress(0);
    assert_eq!(cancelled.state, WaveformState::Failed);
    assert_eq!(cancelled.coverage, 0.0);
    assert!(rig.loader.waveform(0).is_none());
    release.store(true, Ordering::SeqCst);
    assert!(wait_until(Duration::from_secs(8), DEFAULT_POLL, || {
        rig.services.pump();
        rig.loader.pump(&rig.engine, &rig.services);
        rig.services.prep_queue().list().unwrap()[0].status == PrepStatus::Cancelled
    }));
    rig.services.pump();
    rig.loader.pump(&rig.engine, &rig.services);
    assert_eq!(rig.loader.waveform_progress(0).state, WaveformState::Failed);
    assert!(rig.loader.waveform(0).is_none());
}

#[test]
fn a_grid_correction_is_saved_as_the_tracks_own_grid_and_wins_on_reload() {
    let mut rig = LoaderRig::new();
    let id = rig.add_file("grid.wav", "8A", true);
    assert!(rig.load(0, id).is_ok());
    assert!(rig.wait_for_waveform(0));
    let initial = rig.engine.deck_control(0).grid().expect("grid").bpm();
    assert!((initial - 128.0).abs() < 1e-6);
    assert!(rig
        .engine
        .deck_control(0)
        .set_deck_param(&DeckParam::GridDouble, 1.0));
    rig.loader.pump(&rig.engine, &rig.services);

    let row = rig
        .services
        .library()
        .tracks()
        .find_by_id(id)
        .unwrap()
        .unwrap();
    let stored = row.beat_grid.expect("saved library grid");
    assert!(stored.is_manual());
    assert!((stored.bpm() - initial * 2.0).abs() < 1e-6);
    assert_eq!(row.bpm, Some(initial * 2.0));
    assert_eq!(
        rig.loader.grid_confidence(0),
        None,
        "a user-corrected grid is trusted"
    );

    assert!(rig.load(1, id).is_ok());
    let reloaded = rig.engine.deck_control(1).grid().expect("reloaded grid");
    assert!(
        (reloaded.bpm() - initial * 2.0).abs() < 1e-6,
        "the stored grid wins over the analysed one"
    );
}

#[test]
fn auto_gain_sets_the_deck_trim_on_load_only_when_enabled() {
    let mut options = memory_options();
    options.auto_gain = true;
    let mut rig = LoaderRig::with_options(options);
    let id = rig.add_file("quiet.wav", "8A", true);
    rig.services
        .library()
        .tracks()
        .update_loudness(id, Some(-20.0), Some(-10.0))
        .unwrap();
    assert!(rig.load(0, id).is_ok());
    let trim = rig.engine.mixer().trim(0);
    assert!((trim - 1.995_262).abs() < 0.01, "auto gain trim {trim}");

    let mut off = LoaderRig::new();
    let id = off.add_file("quiet.wav", "8A", true);
    off.services
        .library()
        .tracks()
        .update_loudness(id, Some(-20.0), Some(-10.0))
        .unwrap();
    assert!(off.load(0, id).is_ok());
    assert!((off.engine.mixer().trim(0) - 1.0).abs() < 1e-6);
}
