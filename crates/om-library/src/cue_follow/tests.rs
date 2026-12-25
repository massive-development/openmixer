use super::*;
use crate::database::OpenMode;
use crate::migrations::core_migrations;
use crate::track_record::TrackRecord;

const RATE: f64 = 48_000.0;
/// 120 BPM at 48 kHz.
const BEAT: i64 = 24_000;

fn grid(downbeat: i64) -> BeatGridModel {
    BeatGridModel::constant(120.0, RATE, downbeat as f64, 4)
}

fn library_with_track() -> (Library, i64) {
    let library = Library::open(":memory:", OpenMode::ReadWrite, core_migrations()).expect("open");
    let id = library
        .tracks()
        .insert(&TrackRecord {
            path: "/music/a.wav".into(),
            ..TrackRecord::default()
        })
        .expect("insert");
    (library, id)
}

#[test]
fn cues_and_loops_move_and_keep_their_slot_colour_and_label() {
    let (library, id) = library_with_track();
    let dao = library.cues();
    let late = BEAT / 2;
    dao.set_cue(&CuePoint {
        track_id: id,
        slot: 3,
        position_frames: late + 2 * BEAT,
        colour_argb: 0xff00_ff00,
        label: "drop".into(),
    })
    .expect("cue");
    dao.set_main_cue(id, late).expect("main cue");
    dao.set_loop(&SavedLoop {
        track_id: id,
        slot: 0,
        start_frames: late + 4 * BEAT,
        end_frames: late + 8 * BEAT,
        colour_argb: 1,
        label: "loop".into(),
    })
    .expect("loop");

    let moved = follow_grid(&library, id, &grid(late), &grid(0)).expect("follow");

    assert_eq!(moved, 3);
    let cues = dao.cues(id).expect("cues");
    assert_eq!(cues.len(), 2);
    assert_eq!(
        (cues[0].slot, cues[0].position_frames, cues[0].colour_argb),
        (3, 2 * BEAT, 0xff00_ff00)
    );
    assert_eq!(cues[0].label, "drop");
    assert_eq!((cues[1].slot, cues[1].position_frames), (MAIN_CUE_SLOT, 0));
    let saved = dao.loops(id).expect("loops").remove(0);
    assert_eq!((saved.start_frames, saved.end_frames), (4 * BEAT, 8 * BEAT));
    assert_eq!(saved.label, "loop");
}

#[test]
fn hand_placed_cues_are_not_rewritten() {
    let (library, id) = library_with_track();
    library
        .cues()
        .set_cue(&CuePoint {
            track_id: id,
            slot: 0,
            position_frames: 3 * BEAT,
            ..CuePoint::default()
        })
        .expect("cue");
    let revision = library.database().cue_revision();

    let moved = follow_grid(&library, id, &grid(BEAT / 2), &grid(0)).expect("follow");

    assert_eq!(moved, 0);
    assert_eq!(library.database().cue_revision(), revision);
}
