//! Where a saved cue or loop goes when a track's beat grid is replaced. Positions are source
//! frames; the audio does not move, so only positions that were on the old grid's beats follow it.

use crate::beat_grid::BeatGridModel;

/// How close to an old beat a position must be to count as grid-aligned.
const ALIGN_SECONDS: f64 = 0.010;
/// Loop ends on a fraction of a beat this fine keep their length in beats.
const LOOP_DIVISIONS_PER_BEAT: f64 = 16.0;

/// The new position of the cue at `frame`. A cue on an old beat moves to the nearest new beat,
/// the earlier one on a tie (version 1 grids sat half a beat late). Any other cue was placed
/// against the audio and stays.
pub fn follow_frame(old: &BeatGridModel, new: &BeatGridModel, frame: i64) -> i64 {
    if aligned(old, frame, 1.0) {
        nearest_beat(new, frame)
    } else {
        frame
    }
}

/// The new start and end of a loop. A loop starting on an old beat follows it and, when its end
/// was on a sixteenth of a beat, keeps its length in beats.
pub fn follow_loop(old: &BeatGridModel, new: &BeatGridModel, start: i64, end: i64) -> (i64, i64) {
    if !aligned(old, start, 1.0) {
        return (start, end);
    }
    let moved = nearest_beat(new, start);
    let new_end = if aligned(old, end, LOOP_DIVISIONS_PER_BEAT) {
        let beats = old.beat_at_frame(end as f64) - old.beat_at_frame(start as f64);
        new.frame_at_beat(new.beat_at_frame(moved as f64) + beats)
            .round() as i64
    } else {
        end
    };
    if new_end > moved {
        (moved, new_end)
    } else {
        (moved, moved + (end - start))
    }
}

fn aligned(grid: &BeatGridModel, frame: i64, divisions: f64) -> bool {
    if !grid.is_valid() {
        return false;
    }
    let beat = grid.beat_at_frame(frame as f64);
    let line = (beat * divisions).round() / divisions;
    (grid.frame_at_beat(line) - frame as f64).abs() <= ALIGN_SECONDS * grid.sample_rate()
}

fn nearest_beat(grid: &BeatGridModel, frame: i64) -> i64 {
    if !grid.is_valid() {
        return frame;
    }
    let beat = grid.beat_at_frame(frame as f64).floor();
    let before = grid.frame_at_beat(beat);
    let after = grid.frame_at_beat(beat + 1.0);
    let slack = ALIGN_SECONDS * grid.sample_rate();
    let at = frame as f64;
    let chosen = if before >= 0.0 && at - before <= after - at + slack {
        before
    } else {
        after
    };
    chosen.round().max(0.0) as i64
}

#[cfg(test)]
mod tests;
