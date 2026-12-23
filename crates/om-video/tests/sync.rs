use om_video::clip_frame_index as index;

#[test]
fn position_maps_to_frames_from_the_offset() {
    assert_eq!(index(0.0, 0.0, 30.0, Some(90), false), Some(0));
    assert_eq!(index(1.0, 0.0, 30.0, Some(90), false), Some(30));
    assert_eq!(index(2.3, 2.0, 10.0, Some(90), false), Some(3));
    assert_eq!(index(1.999, 2.0, 30.0, Some(90), false), None);
    assert_eq!(index(1.999, 2.0, 30.0, Some(90), true), None);
}

#[test]
fn a_negative_offset_starts_inside_the_clip() {
    assert_eq!(index(0.0, -1.0, 30.0, Some(90), false), Some(30));
    assert_eq!(index(-0.5, -1.0, 30.0, Some(90), false), Some(15));
    assert_eq!(index(-2.0, -1.0, 30.0, Some(90), false), None);
}

#[test]
fn past_the_end_stops_or_loops() {
    assert_eq!(index(2.99, 0.0, 30.0, Some(90), false), Some(89));
    assert_eq!(index(3.0, 0.0, 30.0, Some(90), false), None);
    assert_eq!(index(3.0, 0.0, 30.0, Some(90), true), Some(0));
    assert_eq!(index(7.5, 0.0, 30.0, Some(90), true), Some(45));
    assert_eq!(index(1.0, 0.0, 30.0, Some(0), true), None);
}

#[test]
fn seeking_and_reverse_play_follow_the_position_alone() {
    let positions = [2.0, 0.5, 0.5, 0.4, 0.3, 4.0, -1.0];
    let frames = positions.map(|p| index(p, 0.0, 10.0, Some(30), true));
    let expected = [Some(20), Some(5), Some(5), Some(4), Some(3), Some(10), None];
    assert_eq!(frames, expected);
}

#[test]
fn stills_and_bad_input() {
    assert_eq!(index(500.0, 0.0, 30.0, None, false), Some(0));
    assert_eq!(index(1.0, 2.0, 30.0, None, false), None);
    assert_eq!(index(f64::NAN, 0.0, 30.0, None, false), None);
    assert_eq!(index(1.0, f64::INFINITY, 30.0, Some(9), false), None);
    assert_eq!(index(1.0, 0.0, 0.0, Some(9), false), None);
}
