use super::*;

const RATE: f64 = 48_000.0;
/// 120 BPM at 48 kHz.
const BEAT: i64 = 24_000;

fn grid(bpm: f64, downbeat: i64) -> BeatGridModel {
    BeatGridModel::constant(bpm, RATE, downbeat as f64, 4)
}

#[test]
fn a_cue_on_a_late_beat_moves_to_the_earlier_new_beat() {
    let (old, new) = (grid(120.0, BEAT + BEAT / 2), grid(120.0, BEAT));
    assert_eq!(follow_frame(&old, &new, 3 * BEAT + BEAT / 2), 3 * BEAT);
}

#[test]
fn a_cue_placed_off_the_old_grid_stays_on_its_audio() {
    let (old, new) = (grid(120.0, BEAT / 2), grid(120.0, 0));
    assert_eq!(follow_frame(&old, &new, 4 * BEAT), 4 * BEAT);
}

#[test]
fn a_cue_on_a_drifted_grid_goes_to_the_nearest_new_beat() {
    let (old, new) = (grid(119.0, 0), grid(120.0, 0));
    let old_beat_8 = old.frame_at_beat(8.0).round() as i64;
    assert_eq!(follow_frame(&old, &new, old_beat_8), 8 * BEAT);
}

#[test]
fn following_twice_changes_nothing_more() {
    let (old, new) = (grid(120.0, BEAT / 2), grid(120.0, 0));
    let once = follow_frame(&old, &new, BEAT / 2 + 2 * BEAT);
    assert_eq!(follow_frame(&old, &new, once), once);
}

#[test]
fn the_first_beat_never_goes_below_zero() {
    let (old, new) = (grid(120.0, 100), grid(120.0, BEAT / 2 + 100));
    assert_eq!(follow_frame(&old, &new, 100), BEAT / 2 + 100);
}

#[test]
fn a_loop_keeps_its_length_in_beats_at_the_new_tempo() {
    let (old, new) = (grid(120.0, 0), grid(100.0, 0));
    let (start, end) = follow_loop(&old, &new, 4 * BEAT, 8 * BEAT);
    assert_eq!(start, new.frame_at_beat(3.0).round() as i64);
    assert_eq!(end, new.frame_at_beat(7.0).round() as i64);
}

#[test]
fn a_hand_set_loop_end_stays_on_its_audio() {
    let (old, new) = (grid(120.0, BEAT / 2), grid(120.0, 0));
    let (start, end) = follow_loop(&old, &new, BEAT / 2, 5 * BEAT + 1_000);
    assert_eq!((start, end), (0, 5 * BEAT + 1_000));
}

#[test]
fn a_loop_off_the_old_grid_stays() {
    let (old, new) = (grid(120.0, BEAT / 2), grid(120.0, 0));
    assert_eq!(follow_loop(&old, &new, BEAT, 2 * BEAT), (BEAT, 2 * BEAT));
}

#[test]
fn an_unusable_grid_moves_nothing() {
    let empty = BeatGridModel::default();
    assert_eq!(follow_frame(&empty, &grid(120.0, 0), BEAT), BEAT);
    assert_eq!(follow_frame(&grid(120.0, 0), &empty, BEAT), BEAT);
}
