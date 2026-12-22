//! Change points on synthetic tracks.

use super::*;
use crate::test_signals::{click_track, silence, Part, Song, RATE};

#[test]
fn finds_each_change_within_a_beat() {
    let song = Song {
        bpm: 128.0,
        beats_per_bar: 4,
        downbeat_seconds: 0.2,
        parts: &[
            (8, Part::Quiet),
            (8, Part::Full),
            (8, Part::Pad),
            (8, Part::Full),
        ],
    };
    let changes = find_changes(&song.render());
    let expected = song.boundaries();
    assert_eq!(changes.len(), expected.len(), "{changes:?}");
    for (change, at) in changes.iter().zip(expected) {
        assert!(
            (change.seconds - at).abs() <= song.beat_seconds(),
            "{change:?} for {at}"
        );
        assert!((MIN_STRENGTH..=1.0).contains(&change.strength));
    }
}

#[test]
fn the_bass_alone_is_a_change() {
    let song = Song {
        bpm: 124.0,
        beats_per_bar: 4,
        downbeat_seconds: 0.0,
        parts: &[(8, Part::NoBass), (8, Part::Full)],
    };
    let changes = find_changes(&song.render());
    assert_eq!(changes.len(), 1, "{changes:?}");
}

#[test]
fn steady_silent_and_empty_clips_have_none() {
    for bpm in [70.0, 100.0, 128.0, 174.0] {
        let steady = find_changes(&click_track(bpm, 60.0, 0.0, 0, 4, RATE));
        assert!(steady.is_empty(), "{bpm}: {steady:?}");
    }
    assert!(find_changes(&silence(30.0, RATE)).is_empty());
    assert!(find_changes(&AudioClip::default()).is_empty());
}
