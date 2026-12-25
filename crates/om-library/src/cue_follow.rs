//! Moves a track's saved cues and loops when its beat grid is replaced
//! ([`om_analysis::follow_frame`] decides where each goes).

use crate::cue_dao::{CuePoint, SavedLoop, MAIN_CUE_SLOT};
use crate::database::Transaction;
use crate::error::Result;
use crate::library::Library;
use om_analysis::{follow_frame, follow_loop, BeatGridModel};

/// Rewrites the hotcues, memory cues, main cue and loops of `track_id` from the `old` grid to the
/// `new` one, in one transaction, keeping slots, colours and labels. Returns how many moved.
pub fn follow_grid(
    library: &Library,
    track_id: i64,
    old: &BeatGridModel,
    new: &BeatGridModel,
) -> Result<usize> {
    let tx = Transaction::begin(library.database())?;
    let moved =
        follow_cues(library, track_id, old, new)? + follow_loops(library, track_id, old, new)?;
    tx.commit()?;
    Ok(moved)
}

fn follow_cues(
    library: &Library,
    track_id: i64,
    old: &BeatGridModel,
    new: &BeatGridModel,
) -> Result<usize> {
    let dao = library.cues();
    let mut moved = 0;
    for cue in dao.cues(track_id)? {
        let position_frames = follow_frame(old, new, cue.position_frames);
        if position_frames == cue.position_frames {
            continue;
        }
        if cue.slot == MAIN_CUE_SLOT {
            dao.set_main_cue(track_id, position_frames)?;
        } else {
            dao.set_cue(&CuePoint {
                position_frames,
                ..cue
            })?;
        }
        moved += 1;
    }
    Ok(moved)
}

fn follow_loops(
    library: &Library,
    track_id: i64,
    old: &BeatGridModel,
    new: &BeatGridModel,
) -> Result<usize> {
    let dao = library.cues();
    let mut moved = 0;
    for saved in dao.loops(track_id)? {
        let (start_frames, end_frames) =
            follow_loop(old, new, saved.start_frames, saved.end_frames);
        if (start_frames, end_frames) == (saved.start_frames, saved.end_frames) {
            continue;
        }
        dao.set_loop(&SavedLoop {
            start_frames,
            end_frames,
            ..saved
        })?;
        moved += 1;
    }
    Ok(moved)
}

#[cfg(test)]
mod tests;
