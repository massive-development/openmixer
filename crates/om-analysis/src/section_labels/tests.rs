//! Labels of synthetic tracks, through the whole estimator, and the rules on made-up curves.

use super::*;
use crate::test_signals::{click_track, silence, Part, Song, RATE};
use crate::{NullAnalysisContext, StructureEstimator, StructureResult};

fn analyse(clip: &crate::AudioClip) -> StructureResult {
    StructureEstimator::default()
        .estimate(clip, &NullAnalysisContext)
        .expect("not cancelled")
}

fn labels(result: &StructureResult) -> Vec<&str> {
    result.sections.iter().map(|s| s.label.as_str()).collect()
}

fn labels_of(bpm: f64, parts: &[(usize, Part)]) -> Vec<String> {
    let song = Song {
        bpm,
        beats_per_bar: 4,
        downbeat_seconds: 0.0,
        parts,
    };
    let result = analyse(&song.render());
    labels(&result).into_iter().map(str::to_owned).collect()
}

const CLUB_TRACK: [(usize, Part); 7] = [
    (16, Part::Quiet),
    (16, Part::Full),
    (16, Part::Pad),
    (8, Part::Rise),
    (16, Part::Full),
    (8, Part::Pad),
    (16, Part::Quiet),
];

#[test]
fn names_every_part_of_a_club_track_at_several_tempos() {
    for bpm in [100.0, 128.0, 140.0, 174.0] {
        let found = labels_of(bpm, &CLUB_TRACK[..5]);
        let expected = [INTRO, MAIN, BREAKDOWN, BUILD, DROP];
        assert_eq!(found, expected, "{bpm} BPM");
    }
}

#[test]
fn the_end_after_the_last_loud_part_is_outro() {
    let found = labels_of(128.0, &CLUB_TRACK);
    assert_eq!(found.last().map(String::as_str), Some(OUTRO));
    assert_eq!(found[4], DROP);
}

#[test]
fn a_build_out_of_the_intro_leads_to_a_drop() {
    let parts = [
        (16, Part::Quiet),
        (8, Part::Rise),
        (16, Part::Full),
        (16, Part::Quiet),
    ];
    assert_eq!(labels_of(128.0, &parts), [INTRO, BUILD, DROP, OUTRO]);
}

#[test]
fn loud_music_without_its_bass_is_a_breakdown() {
    let parts = [
        (16, Part::Quiet),
        (32, Part::Full),
        (16, Part::NoBass),
        (32, Part::Full),
        (16, Part::Quiet),
    ];
    assert_eq!(
        labels_of(126.0, &parts),
        [INTRO, MAIN, BREAKDOWN, DROP, OUTRO]
    );
}

#[test]
fn a_track_that_never_has_bass_still_has_a_main_part() {
    let parts = [(16, Part::Quiet), (32, Part::NoBass), (16, Part::Quiet)];
    assert_eq!(labels_of(126.0, &parts), [INTRO, MAIN, OUTRO]);
}

#[test]
fn steady_silent_and_short_clips_are_one_main_section() {
    let clips = [
        click_track(70.0, 90.0, 0.0, 0, 4, RATE),
        click_track(93.0, 90.0, 0.0, 0, 3, RATE),
        click_track(128.0, 90.0, 0.0, 0, 4, RATE),
        click_track(174.0, 90.0, 0.0, 0, 4, RATE),
        silence(60.0, RATE),
        click_track(128.0, 3.0, 0.0, 0, 4, RATE),
        silence(0.01, RATE),
    ];
    for clip in &clips {
        let result = analyse(clip);
        assert_eq!(labels(&result), [MAIN], "{:?}", result.sections);
        assert_eq!(result.mix_in_seconds, 0.0);
        assert_eq!(result.mix_out_seconds, clip.duration_seconds());
    }
    assert!(analyse(&crate::AudioClip::default()).sections.is_empty());
}

#[test]
fn mix_points_span_the_loud_part_whatever_it_is_called() {
    let song = Song {
        bpm: 128.0,
        beats_per_bar: 4,
        downbeat_seconds: 0.0,
        parts: &[
            (16, Part::Quiet),
            (8, Part::Rise),
            (16, Part::Full),
            (16, Part::Quiet),
        ],
    };
    // No section here is "main": the loud part is a drop.
    let result = analyse(&song.render());
    assert!(!labels(&result).contains(&MAIN));
    let bounds = song.boundaries();
    assert!((result.mix_in_seconds - bounds[1]).abs() <= 1.0);
    assert!((result.mix_out_seconds - bounds[2]).abs() <= 1.0);
}

/// Energy at the start and at the end of a section, and its bass.
type Blocks = (f32, f32, f32);

/// Labels of sections of 16 blocks, one per entry of `parts`.
fn label_blocks(parts: &[Blocks], onsets: &[f64]) -> Vec<String> {
    const BLOCKS: usize = 16;
    let hop = 0.5;
    let curve = |of: &dyn Fn(&Blocks, f32) -> f32| EnergyCurve {
        hop_seconds: hop,
        values: parts
            .iter()
            .flat_map(|p| (0..BLOCKS).map(move |i| of(p, i as f32 / (BLOCKS - 1) as f32)))
            .collect(),
    };
    let energy = curve(&|p, x| p.0 + (p.1 - p.0) * x);
    let low = curve(&|p, _| p.2);
    let mut sections: Vec<Section> = (0..parts.len())
        .map(|i| Section {
            start_seconds: (i * BLOCKS) as f64 * hop,
            end_seconds: ((i + 1) * BLOCKS) as f64 * hop,
            energy: (parts[i].0 + parts[i].1) / 2.0,
            label: String::new(),
        })
        .collect();
    let inputs = LabelInputs {
        energy: &energy,
        low: &low,
        onset_seconds: onsets,
        main_within_db: 6.0,
    };
    label_sections(&mut sections, &inputs);
    sections.into_iter().map(|s| s.label).collect()
}

const LOUD: Blocks = (0.95, 0.95, 0.9);
const SOFT: Blocks = (0.4, 0.4, 0.1);

#[test]
fn a_rise_needs_a_loud_part_to_lead_into() {
    let rise = (0.3, 0.6, 0.1);
    assert_eq!(label_blocks(&[LOUD, rise, LOUD], &[]), [MAIN, BUILD, DROP]);
    assert_eq!(
        label_blocks(&[LOUD, rise, SOFT, LOUD], &[]),
        [MAIN, BREAKDOWN, BREAKDOWN, DROP]
    );
    // A ramp cut in two is all build.
    let on = (0.6, 0.75, 0.1);
    assert_eq!(
        label_blocks(&[LOUD, rise, on, LOUD], &[]),
        [MAIN, BUILD, BUILD, DROP]
    );
    assert_eq!(label_blocks(&[LOUD, rise], &[]), [MAIN, OUTRO]);
    assert_eq!(label_blocks(&[rise, LOUD], &[]), [INTRO, MAIN]);
}

#[test]
fn a_drum_roll_builds_at_a_steady_level() {
    // The soft middle section is 8 to 16 s; hits twice a second, then eight times.
    let sparse = (0..8).map(|i| 8.0 + f64::from(i) * 0.5);
    let dense = (0..32).map(|i| 12.0 + f64::from(i) * 0.125);
    let roll: Vec<f64> = sparse.chain(dense).collect();
    assert_eq!(
        label_blocks(&[LOUD, SOFT, LOUD], &roll),
        [MAIN, BUILD, DROP]
    );
    assert_eq!(
        label_blocks(&[LOUD, SOFT, LOUD], &[]),
        [MAIN, BREAKDOWN, DROP]
    );
}

#[test]
fn a_small_step_back_up_is_not_a_drop() {
    let dip = (0.78, 0.78, 0.9);
    assert_eq!(
        label_blocks(&[LOUD, dip, LOUD], &[]),
        [MAIN, BREAKDOWN, MAIN]
    );
}

#[test]
fn one_heavy_part_does_not_turn_the_rest_into_breakdowns() {
    let light = (0.9, 0.9, 0.4);
    assert_eq!(
        label_blocks(&[light, light, LOUD, light, light], &[]),
        [MAIN, MAIN, MAIN, MAIN, MAIN]
    );
}

#[test]
fn only_loud_sections_without_a_step_between_them_merge() {
    let hop_seconds = 0.5;
    let merged = |second: f32| {
        let curve = EnergyCurve {
            hop_seconds,
            values: [[0.95; 16], [second; 16]].concat(),
        };
        let section = |start_seconds: f64, energy| Section {
            start_seconds,
            end_seconds: start_seconds + 8.0,
            energy,
            label: MAIN.to_owned(),
        };
        let mut sections = vec![section(0.0, 0.95), section(8.0, second)];
        merge_alike(&mut sections, &curve, &curve);
        sections.len()
    };
    assert_eq!(merged(0.93), 1, "under 1 dB apart");
    assert_eq!(merged(0.83), 2, "nearly 5 dB apart");
}
