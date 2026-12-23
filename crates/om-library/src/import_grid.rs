//! Converts an importer-neutral [`ImportedBeatGrid`] (seconds) into the library's frame-based
//! [`BeatGridModel`], using the track's sample rate. The first marker anchors beat 0 unless it
//! states its 1-based beat in the bar; later markers keep beats continuous unless a stated bar
//! phase decorates them. Imported grids are marked manual so re-analysis leaves them alone.

use crate::import_cues::ASSUMED_SAMPLE_RATE;
use crate::import_fields::{plausible_bpm, plausible_grid_seconds, plausible_sample_rate};
use crate::import_model::{ImportedBeatGrid, ImportedBeatMarker};
use om_analysis::{BeatGridModel, TempoMarker};

/// `None` when no marker is usable or the sample rate is invalid. An unknown rate (0) falls back
/// to [`ASSUMED_SAMPLE_RATE`], like cues; a nonzero out-of-range or non-finite rate is refused.
pub fn build_beat_grid(grid: &ImportedBeatGrid, sample_rate: f64) -> Option<BeatGridModel> {
    let rate = if sample_rate == 0.0 {
        ASSUMED_SAMPLE_RATE
    } else {
        plausible_sample_rate(sample_rate)?
    };
    let beats_per_bar = grid.beats_per_bar.clamp(1, 32);
    let mut markers: Vec<&ImportedBeatMarker> = grid
        .markers
        .iter()
        .filter(|m| plausible_bpm(m.bpm).is_some() && plausible_grid_seconds(m.start_sec).is_some())
        .collect();
    markers.sort_by(|a, b| a.start_sec.total_cmp(&b.start_sec));
    markers.dedup_by(|a, b| a.start_sec == b.start_sec);
    markers.first()?;
    let mut out: Vec<TempoMarker> = Vec::with_capacity(markers.len());
    for (i, m) in markers.into_iter().enumerate() {
        let frame = m.start_sec * rate;
        let beat = if i == 0 {
            phase_of(m.beat_in_bar, beats_per_bar).unwrap_or(0) as f64
        } else {
            let prev = *out.last()?;
            let continuous = prev.beat + (frame - prev.frame) / frames_per_beat(rate, prev.bpm);
            match phase_of(m.beat_in_bar, beats_per_bar) {
                Some(phase) => {
                    let snapped = snap_to_bar_phase(continuous, phase, beats_per_bar);
                    // Only nudge near the nearest beat: a bar phase must not jump beats backwards.
                    if (snapped - continuous).abs() <= 0.5 && snapped > prev.beat {
                        snapped
                    } else {
                        continuous
                    }
                }
                None => continuous,
            }
        };
        out.push(TempoMarker {
            frame,
            beat,
            bpm: m.bpm,
        });
    }
    BeatGridModel::from_tempo_markers(rate, beats_per_bar, out, true)
}

fn frames_per_beat(rate: f64, bpm: f64) -> f64 {
    rate * 60.0 / bpm
}

/// 0-based beat offset within the bar from a 1-based beat number.
fn phase_of(beat_in_bar: Option<i32>, beats_per_bar: i32) -> Option<i32> {
    let beat = beat_in_bar?;
    (1..=beats_per_bar).contains(&beat).then_some(beat - 1)
}

/// Nearest beat whose bar phase matches `phase`, keeping the continuous beat otherwise.
fn snap_to_bar_phase(continuous: f64, phase: i32, beats_per_bar: i32) -> f64 {
    let bar = f64::from(beats_per_bar);
    let phase = f64::from(phase);
    ((continuous - phase) / bar).round() * bar + phase
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import_model::ImportedBeatMarker;

    fn marker(start_sec: f64, bpm: f64, beat: Option<i32>) -> ImportedBeatMarker {
        ImportedBeatMarker {
            start_sec,
            bpm,
            beat_in_bar: beat,
        }
    }

    #[test]
    fn steady_grid_uses_the_track_rate_and_downbeat() {
        let grid = ImportedBeatGrid {
            beats_per_bar: 4,
            markers: vec![marker(0.5, 128.0, Some(1))],
        };
        let built = build_beat_grid(&grid, 48_000.0).expect("valid");
        assert_eq!(built.sample_rate(), 48_000.0);
        assert!(built.is_manual());
        assert!((built.bpm() - 128.0).abs() < 1e-9);
        let m = built.markers()[0];
        assert!((m.frame - 24_000.0).abs() < 1e-6);
        assert!((m.beat - 0.0).abs() < 1e-9);
    }

    #[test]
    fn bar_phase_and_tempo_change_keep_beats_continuous() {
        let grid = ImportedBeatGrid {
            beats_per_bar: 4,
            markers: vec![marker(0.0, 120.0, Some(2)), marker(4.0, 60.0, Some(3))],
        };
        let built = build_beat_grid(&grid, 8000.0).expect("valid");
        assert!((built.frame_at_beat(0.0) - -4000.0).abs() < 1e-6);
        assert!((built.beat_at_frame(32_000.0) - 9.0).abs() < 1e-6);
        assert!((built.bpm_at_frame(32_000.0) - 60.0).abs() < 1e-9);
        assert_eq!(built.markers().len(), 2);
    }

    #[test]
    fn hostile_sample_rates_are_refused_for_grids() {
        let grid = ImportedBeatGrid {
            beats_per_bar: 4,
            markers: vec![marker(0.5, 128.0, Some(1))],
        };
        for bad in [
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            1e308,
            -44_100.0,
            1.0,
            384_001.0,
        ] {
            assert!(build_beat_grid(&grid, bad).is_none(), "{bad}");
        }
        assert!(build_beat_grid(&grid, 384_000.0).is_some());
        let built = build_beat_grid(&grid, 0.0).expect("unknown rate uses assumed");
        assert_eq!(built.sample_rate(), ASSUMED_SAMPLE_RATE);
    }

    #[test]
    fn unknown_rate_and_junk_markers_are_handled() {
        let grid = ImportedBeatGrid {
            beats_per_bar: 0,
            markers: vec![
                marker(-1e9, 120.0, None),
                marker(f64::NAN, 120.0, None),
                marker(1.0, 0.0, None),
                marker(0.0, 128.0, None),
            ],
        };
        let built = build_beat_grid(&grid, 0.0).expect("fallback rate");
        assert_eq!(built.sample_rate(), ASSUMED_SAMPLE_RATE);
        assert_eq!(built.beats_per_bar(), 1);
        assert!((built.frame_at_beat(0.0)).abs() < 1e-9);
        assert!(build_beat_grid(
            &ImportedBeatGrid {
                beats_per_bar: 4,
                markers: vec![marker(1.0, -1.0, None)],
            },
            44_100.0
        )
        .is_none());
    }
}
