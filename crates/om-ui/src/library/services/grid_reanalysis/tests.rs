use super::*;
use crate::library::{Options, TrackLoader, MEMORY_PATH};
use om_analysis::{hash_file_content, BeatGridModel};
use om_engine::DjEngine;
use om_library::CuePoint;
use om_testing::{signals::impulse_train, wav::write_float_wav};
use std::time::{Duration, Instant};

const RATE: u32 = 44_100;
/// 120 BPM at 44.1 kHz.
const BEAT: i64 = 22_050;

fn services() -> LibraryServices {
    LibraryServices::create(Options::for_path(MEMORY_PATH)).expect("in-memory library opens")
}

/// A track with one cue on beat 4 of a version 1 grid that sits half a beat late.
fn old_track(services: &LibraryServices, path: &str, hash: &str) -> i64 {
    let id = services
        .library()
        .tracks()
        .insert(&TrackRecord {
            path: path.to_owned(),
            content_hash: hash.to_owned(),
            ..TrackRecord::default()
        })
        .expect("insert");
    services
        .library()
        .cues()
        .set_cue(&CuePoint {
            track_id: id,
            slot: 0,
            position_frames: 4 * BEAT + BEAT / 2,
            ..CuePoint::default()
        })
        .expect("cue");
    store_grid(services, hash, LEGACY_BPM_VERSION, BEAT / 2);
    id
}

fn store_grid(services: &LibraryServices, hash: &str, version: i32, downbeat: i64) {
    let result = BpmResult {
        bpm: 120.0,
        confidence: 1.0,
        grid: BeatGridModel::constant(120.0, f64::from(RATE), downbeat as f64, 4),
    };
    let cache = services.cache.as_ref().expect("cache");
    assert!(cache.store(hash, "bpm", version, &result.to_json()));
}

fn cue_frame(services: &LibraryServices, id: i64) -> i64 {
    services.library().cues().cues(id).expect("cues")[0].position_frames
}

fn current_version(services: &LibraryServices) -> i32 {
    services.analyzers.find("bpm").expect("bpm").version()
}

#[test]
fn an_already_reanalysed_track_and_its_duplicate_move_their_cues_once() {
    let mut services = services();
    let first = old_track(&services, "/music/a.wav", "same");
    let second = old_track(&services, "/music/copy.wav", "same");
    store_grid(&services, "same", current_version(&services), 0);
    let events = services.subscribe();

    let done = services.reanalyse_old_grids().expect("bulk");

    assert_eq!(
        done,
        GridReanalysis {
            queued: 0,
            moved: 2
        }
    );
    assert_eq!(cue_frame(&services, first), 4 * BEAT);
    assert_eq!(cue_frame(&services, second), 4 * BEAT);
    let told: Vec<_> = events.try_iter().collect();
    assert_eq!(
        told,
        vec![
            LibraryEvent::CuesMoved(first),
            LibraryEvent::CuesMoved(second)
        ]
    );
    assert_eq!(
        services.reanalyse_old_grids().expect("again"),
        GridReanalysis::default()
    );
}

#[test]
fn a_stored_library_grid_is_left_alone() {
    let mut services = services();
    let id = old_track(&services, "/music/a.wav", "stored");
    store_grid(&services, "stored", current_version(&services), 0);
    let grid = BeatGridModel::constant(120.0, f64::from(RATE), (BEAT / 2) as f64, 4);
    services
        .library()
        .tracks()
        .set_colour_and_grid(id, 0, Some(&grid))
        .expect("grid");

    let done = services.reanalyse_old_grids().expect("bulk");

    assert_eq!(done, GridReanalysis::default());
    assert_eq!(cue_frame(&services, id), 4 * BEAT + BEAT / 2);
}

#[test]
fn bulk_reanalysis_runs_the_analyser_then_moves_the_cues() {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("clicks.wav");
    let clicks = impulse_train(BEAT as usize, 0.9, BEAT as usize * 64);
    write_float_wav(&path, 1, RATE, &clicks);
    let mut services = services();
    // The job keys its results on the file's own hash, as the library scan records it.
    let hash = hash_file_content(&path).expect("hash");
    let id = old_track(&services, &path.to_string_lossy(), &hash);

    let done = services.reanalyse_old_grids().expect("bulk");

    assert_eq!(
        done,
        GridReanalysis {
            queued: 1,
            moved: 0
        }
    );
    let deadline = Instant::now() + Duration::from_secs(60);
    while services.on_old_grid(
        &services
            .library()
            .tracks()
            .find_by_id(id)
            .expect("read")
            .expect("track"),
    ) {
        assert!(Instant::now() < deadline, "analysis did not finish");
        services.pump();
        std::thread::sleep(Duration::from_millis(10));
    }
    let off_beat = (cue_frame(&services, id) - 4 * BEAT).abs();
    assert!(
        off_beat < i64::from(RATE) / 50,
        "{off_beat} frames off the beat"
    );
}

#[test]
fn a_deck_holding_the_track_takes_the_moved_cues() {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("clicks.wav");
    write_float_wav(
        &path,
        1,
        RATE,
        &impulse_train(BEAT as usize, 0.9, BEAT as usize * 8),
    );
    let mut services = services();
    let hash = hash_file_content(&path).expect("hash");
    let id = old_track(&services, &path.to_string_lossy(), &hash);
    let (engine, _audio) = DjEngine::new(2);
    let mut loader = TrackLoader::new(&mut services, 2);
    loader
        .load(&engine, &mut services, 0, id, false)
        .expect("load");
    assert_eq!(engine.deck(0).hotcue(0), Some(4 * BEAT + BEAT / 2));
    store_grid(&services, &hash, current_version(&services), 0);

    services.reanalyse_old_grids().expect("bulk");
    loader.pump(&engine, &services);

    assert_eq!(engine.deck(0).hotcue(0), Some(4 * BEAT));
    assert_eq!(cue_frame(&services, id), 4 * BEAT);
}
