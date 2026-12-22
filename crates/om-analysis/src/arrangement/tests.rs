//! Boundaries on bars and phrases, on rendered tracks of known structure and on made-up sections.

use super::*;
use crate::test_signals::{click_track, silence, Part, Song, RATE};
use crate::{AnalysedBeatGrid, AudioClip, BeatGridModel, NullAnalysisContext, StructureEstimator};

fn analyse(clip: &AudioClip) -> StructureResult {
    StructureEstimator::default()
        .estimate(clip, &NullAnalysisContext)
        .expect("not cancelled")
}

fn on(structure: &StructureResult, grid: &BeatGridModel) -> Arrangement {
    arrange(
        structure,
        Some(&AnalysedBeatGrid::new(grid.clone())),
        grid.sample_rate(),
    )
}

fn starts(sections: &[Section]) -> Vec<f64> {
    sections.iter().skip(1).map(|s| s.start_seconds).collect()
}

fn assert_starts(found: &[Section], expected: &[f64], what: &str) {
    let found = starts(found);
    assert_eq!(found.len(), expected.len(), "{what}: {found:?}");
    for (a, b) in found.iter().zip(expected) {
        // A frame is the resolution of the grid.
        assert!(
            (a - b).abs() <= 1.5 / RATE,
            "{what}: {found:?}, not {expected:?}"
        );
    }
}

fn assert_well_formed(arranged: &Arrangement, structure: &StructureResult, what: &str) {
    let (new, old) = (&arranged.sections, &structure.sections);
    assert_eq!(new.len(), old.len(), "{what}");
    assert!(
        new.iter().all(|s| s.start_seconds < s.end_seconds),
        "{what}"
    );
    assert!(
        new.windows(2)
            .all(|w| w[0].end_seconds == w[1].start_seconds),
        "{what}"
    );
    let span = |s: &[Section]| {
        let ends = s.first().zip(s.last());
        ends.map(|(a, b)| (a.start_seconds, b.end_seconds))
    };
    assert_eq!(span(new), span(old), "{what}");
}

/// Eight-bar phrases, starting `pickup` bars into the grid.
fn club_parts(pickup: usize) -> [(usize, Part); 6] {
    [
        (8 + pickup, Part::Quiet),
        (16, Part::Full),
        (8, Part::Pad),
        (8, Part::Rise),
        (16, Part::Full),
        (8, Part::Quiet),
    ]
}

#[test]
fn boundaries_land_on_the_bars_of_the_track_at_several_tempos() {
    let mut raw_misses = 0;
    for bpm in [92.0, 120.0, 128.0, 140.0, 174.0] {
        let song = Song {
            bpm,
            beats_per_bar: 4,
            downbeat_seconds: 0.37,
            parts: &club_parts(0),
        };
        let structure = analyse(&song.render());
        let arranged = on(&structure, &song.grid());
        let what = format!("{bpm} BPM");
        assert_starts(&arranged.sections, &song.boundaries(), &what);
        assert_well_formed(&arranged, &structure, &what);
        assert_eq!(
            arranged.phrase.map(|p| (p.first_beat, p.beats)),
            Some((0.0, 32)),
            "{what}"
        );
        raw_misses += starts(&structure.sections)
            .iter()
            .zip(song.boundaries())
            .filter(|(a, b)| (*a - b).abs() > 0.05)
            .count();
    }
    // The signal really needs aligning: the analysed boundaries are off by an audible amount.
    assert!(raw_misses >= 10, "{raw_misses}");
}

#[test]
fn finds_phrases_that_do_not_start_on_beat_zero() {
    for pickup in [2, 3, 5] {
        let song = Song {
            bpm: 126.0,
            beats_per_bar: 4,
            downbeat_seconds: 0.8,
            parts: &club_parts(pickup),
        };
        let structure = analyse(&song.render());
        let arranged = on(&structure, &song.grid());
        assert_eq!(
            arranged.phrase,
            Some(PhraseEstimate {
                first_beat: pickup as f64 * 4.0,
                beats: 32
            })
        );
        assert_starts(&arranged.sections, &song.boundaries(), "pickup");
    }
}

#[test]
fn works_in_other_bar_lengths() {
    for beats_per_bar in [3, 5] {
        let song = Song {
            bpm: 132.0,
            beats_per_bar,
            downbeat_seconds: 0.25,
            parts: &club_parts(1),
        };
        let structure = analyse(&song.render());
        let arranged = on(&structure, &song.grid());
        assert_starts(&arranged.sections, &song.boundaries(), "bar length");
        let phrase = arranged.phrase.expect("phrases");
        assert_eq!(phrase.first_beat, beats_per_bar as f64);
        assert_eq!(phrase.beats, 8 * beats_per_bar as u32);
    }
}

#[test]
fn a_corrected_grid_moves_the_sections_without_a_new_analysis() {
    let song = Song {
        bpm: 128.0,
        beats_per_bar: 4,
        downbeat_seconds: 0.37,
        parts: &club_parts(0),
    };
    let structure = analyse(&song.render());
    // The first grid has its downbeat a beat late; the user then puts it right.
    let mut grid = song.grid();
    grid.set_downbeat_near((0.37 + song.beat_seconds()) * RATE);
    let wrong = on(&structure, &grid);
    let late: Vec<f64> = song
        .boundaries()
        .iter()
        .map(|t| t + song.beat_seconds())
        .collect();
    assert_starts(&wrong.sections, &late, "a beat late");
    grid.set_downbeat_near(0.37 * RATE);
    let right = on(&structure, &grid);
    assert_starts(&right.sections, &song.boundaries(), "corrected");
}

#[test]
fn without_a_usable_grid_the_sections_stay_as_analysed() {
    let song = Song {
        bpm: 128.0,
        beats_per_bar: 4,
        downbeat_seconds: 0.37,
        parts: &club_parts(0),
    };
    let structure = analyse(&song.render());
    let empty = AnalysedBeatGrid::new(BeatGridModel::default());
    let good = AnalysedBeatGrid::new(song.grid());
    for (grid, rate) in [
        (None, RATE),
        (Some(&empty as &dyn BeatGrid), RATE),
        (Some(&good as &dyn BeatGrid), 0.0),
        (Some(&good as &dyn BeatGrid), f64::NAN),
    ] {
        let arranged = arrange(&structure, grid, rate);
        assert_eq!(arranged.sections, structure.sections);
        assert_eq!(arranged.mix_in_seconds, structure.mix_in_seconds);
        assert_eq!(arranged.mix_out_seconds, structure.mix_out_seconds);
        assert_eq!(arranged.phrase, None);
    }
}

#[test]
fn mix_points_move_with_their_sections() {
    let song = Song {
        bpm: 128.0,
        beats_per_bar: 4,
        downbeat_seconds: 0.37,
        parts: &club_parts(0),
    };
    let arranged = on(&analyse(&song.render()), &song.grid());
    let bounds = song.boundaries();
    assert!((arranged.mix_in_seconds - bounds[0]).abs() <= 1.5 / RATE);
    assert!((arranged.mix_out_seconds - bounds[4]).abs() <= 1.5 / RATE);
}

#[test]
fn steady_silent_and_short_clips_pass_through() {
    let grid = BeatGridModel::constant(128.0, RATE, 0.2 * RATE, 4);
    for clip in [
        click_track(128.0, 60.0, 0.2, 0, 4, RATE),
        silence(60.0, RATE),
        click_track(128.0, 1.0, 0.2, 0, 4, RATE),
        AudioClip::default(),
    ] {
        let structure = analyse(&clip);
        let arranged = on(&structure, &grid);
        assert_eq!(arranged.sections, structure.sections);
        assert_eq!(arranged.phrase, None, "{} s", clip.duration_seconds());
    }
}

#[test]
fn the_shared_mix_fixture_is_cut_on_its_four_bar_sections() {
    use om_testing::mix::{mix_fixture, MixStyle};
    let clip = AudioClip::new(mix_fixture(MixStyle::Full, RATE, 128.0), RATE);
    let structure = analyse(&clip);
    let grid = BeatGridModel::constant(120.0, RATE, 0.0, 4);
    let arranged = on(&structure, &grid);
    assert_well_formed(&arranged, &structure, "mix");
    // Bass and drums leave for every fourth section of 8 s, so there is a cut around each gap.
    let found = starts(&arranged.sections);
    assert!(found.len() >= 6, "{found:?}");
    assert!(
        found.iter().all(|t| (t / 8.0).fract().abs() < 1e-4),
        "{found:?}"
    );
}

/// Sections cut at `bars` of 2 s (120 BPM), the last one ending at bar 100.
fn made_up(bars: &[f64], changes: &[f64]) -> StructureResult {
    let mut ends = bars.to_vec();
    ends.push(100.0);
    StructureResult {
        sections: ends
            .windows(2)
            .map(|w| Section {
                start_seconds: w[0] * 2.0,
                end_seconds: w[1] * 2.0,
                energy: 0.5,
                label: "main".into(),
            })
            .collect(),
        changes: changes
            .iter()
            .map(|bar| ChangePoint {
                seconds: bar * 2.0,
                strength: 0.5,
            })
            .collect(),
        ..StructureResult::default()
    }
}

fn grid_120() -> BeatGridModel {
    BeatGridModel::constant(120.0, RATE, 0.0, 4)
}

fn bars_of(arranged: &Arrangement) -> Vec<f64> {
    starts(&arranged.sections).iter().map(|t| t / 2.0).collect()
}

#[test]
fn a_phrase_line_attracts_from_one_bar_away_and_no_further() {
    let on_phrases = [8.0, 24.0, 32.0, 48.0, 56.0, 72.0];
    for (cut, expected) in [
        (39.0, 40.0),
        (41.0, 40.0),
        (38.0, 38.0),
        (42.0, 42.0),
        (43.8, 44.0),
    ] {
        let arranged = on(&made_up(&[0.0, cut], &on_phrases), &grid_120());
        assert_eq!(arranged.phrase.map(|p| p.beats), Some(32));
        assert_eq!(bars_of(&arranged), [expected], "cut at bar {cut}");
    }
    // The same cuts without phrase evidence only go to their own bar.
    let arranged = on(&made_up(&[0.0, 39.2], &[8.0]), &grid_120());
    assert_eq!(arranged.phrase, None);
    assert_eq!(bars_of(&arranged), [39.0]);
}

#[test]
fn two_cuts_never_share_a_line() {
    let on_phrases = [8.0, 24.0, 32.0, 48.0, 56.0, 72.0];
    let structure = made_up(&[0.0, 39.2, 40.6, 40.8], &on_phrases);
    let arranged = on(&structure, &grid_120());
    assert_well_formed(&arranged, &structure, "crowded");
    assert_eq!(bars_of(&arranged)[0], 40.0);
}

#[test]
fn odd_grids_never_break_the_order() {
    let on_phrases = [8.0, 24.0, 32.0, 48.0, 56.0, 72.0];
    let structure = made_up(&[0.0, 4.0, 8.3, 12.6, 40.4, 95.9], &on_phrases);
    for bpm in [2.0, 9.0, 33.3, 60.0, 128.0, 999.0] {
        for beats_per_bar in [1, 3, 4, 7, 64] {
            for downbeat in [-3.0e6, 0.0, 12_345.6, 9.0e7] {
                let grid = BeatGridModel::constant(bpm, RATE, downbeat, beats_per_bar);
                let what = format!("{bpm} BPM, {beats_per_bar} beats, downbeat {downbeat}");
                assert_well_formed(&on(&structure, &grid), &structure, &what);
            }
        }
    }
    let mut changing = grid_120();
    changing.insert_tempo_change(60.0 * RATE, 87.0);
    assert_well_formed(&on(&structure, &changing), &structure, "tempo change");
}

#[test]
fn unordered_sections_from_a_damaged_payload_are_left_alone() {
    let mut structure = made_up(&[0.0, 10.2, 20.2], &[]);
    structure.sections.swap(1, 2);
    let arranged = on(&structure, &grid_120());
    assert_eq!(arranged.sections, structure.sections);
}

#[test]
fn a_version_one_payload_aligns_from_its_section_boundaries() {
    let bars = [0.0, 8.1, 24.2, 32.1, 48.2, 56.1];
    let mut structure = made_up(&bars, &[]);
    for (i, section) in structure.sections.iter_mut().enumerate() {
        section.energy = if i % 2 == 0 { 0.3 } else { 0.9 };
    }
    let arranged = on(&structure, &grid_120());
    assert_eq!(arranged.phrase.map(|p| p.beats), Some(32));
    assert_eq!(bars_of(&arranged), [8.0, 24.0, 32.0, 48.0, 56.0]);
}

#[test]
fn the_change_point_decides_the_bar_of_a_coarse_boundary() {
    // The half-second boundary is nearer to bar 11, the change behind it to bar 10.
    let arranged = on(&made_up(&[0.0, 10.55], &[10.4]), &grid_120());
    assert_eq!(bars_of(&arranged), [10.0]);
    // A change over a second away belongs to something else.
    let arranged = on(&made_up(&[0.0, 10.55], &[9.9]), &grid_120());
    assert_eq!(bars_of(&arranged), [11.0]);
}
