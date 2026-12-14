//! Live-stem duties of the decoder: how far ahead of the playhead it may fill the ring, and when a
//! loop prefetch filled with fallback audio is worth filling again. Pure reads of the window's
//! atomics; decoder thread only.

use crate::deck::stem_window::StemWindow;

/// Ring lead in fallback at rate 1 (186 ms at 44.1 kHz), so ready stems reach the ear quickly.
pub(super) const FALLBACK_LEAD_FRAMES: usize = 8192;
/// Smallest live chunk worth decoding when the lead cap leaves only a little room.
pub(super) const MIN_LIVE_CHUNK: usize = 256;

/// Most frames the ring may hold while the reader produces fallback.
pub(super) fn fallback_lead(rate: f64) -> usize {
    (FALLBACK_LEAD_FRAMES as f64 * rate.max(1.0)).ceil() as usize
}

/// First frame at or after `from` that the window's contiguous run of published segments does not
/// cover, or `i64::MAX` when the run reaches `track_len`. Equal to `from` when nothing covers it.
pub(super) fn ready_horizon(window: &StemWindow, from: i64, track_len: i64) -> i64 {
    let grid = window.grid();
    let first = grid.segment_at(from);
    let mut end = from;
    // `from` in the head of `first` may still be covered by its left neighbour alone.
    if first > 0 && from < grid.end(first - 1) && window.contains(first - 1) {
        end = grid.end(first - 1);
    }
    // At most one run of published segments fits in the window's slots.
    for c in (first..).take(window.slot_count()) {
        if grid.start(c) > end || !window.contains(c) {
            break;
        }
        end = grid.end(c);
        if end >= track_len {
            return i64::MAX;
        }
    }
    end
}

/// Frames a separating reader may produce from `read_pos` before it must start fading out: up to
/// one crossfade before the window's ready horizon.
pub(super) fn separated_room(
    window: &StemWindow,
    read_pos: i64,
    track_len: i64,
    crossfade: usize,
) -> usize {
    let horizon = ready_horizon(window, read_pos, track_len);
    if horizon == i64::MAX {
        return usize::MAX;
    }
    let room = horizon
        .saturating_sub(crossfade as i64)
        .saturating_sub(read_pos)
        .max(0);
    usize::try_from(room).unwrap_or(usize::MAX)
}

/// One bit per segment touching `[start, end)`, lowest first (at most 64): set when the window
/// holds it.
pub(super) fn coverage(window: &StemWindow, start: i64, end: i64) -> u64 {
    let grid = window.grid();
    let mut first = grid.segment_at(start);
    if first > 0 && start < grid.end(first - 1) {
        first -= 1;
    }
    let last = grid.segment_at((end - 1).max(start));
    (first..=last)
        .take(64)
        .enumerate()
        .filter(|&(_, c)| window.contains(c))
        .fold(0, |mask, (bit, _)| mask | 1 << bit)
}

/// A loop prefetch slot that holds fallback frames, and what the window held when it was filled.
#[derive(Debug, Clone, Copy)]
struct Stale {
    start: i64,
    end: i64,
    version: u64,
    coverage: u64,
}

/// Decides when a prefetch slot filled with fallback audio should be filled again: once the
/// window's version moves and it holds a segment over the slot that it did not hold before.
#[derive(Debug, Default)]
pub(super) struct PrefetchWatch {
    stale: Option<Stale>,
}

impl PrefetchWatch {
    /// Call before filling, so a segment published during the fill still triggers a refill.
    pub(super) fn snapshot(window: &StemWindow, start: i64, end: i64) -> (u64, u64) {
        let version = window.version();
        (version, coverage(window, start, end))
    }

    /// Records a finished fill; `fallback_frames` is how many of its frames carried fallback.
    pub(super) fn filled(
        &mut self,
        start: i64,
        end: i64,
        (version, coverage): (u64, u64),
        fallback_frames: usize,
    ) {
        self.stale = (fallback_frames > 0).then_some(Stale {
            start,
            end,
            version,
            coverage,
        });
    }

    pub(super) fn clear(&mut self) {
        self.stale = None;
    }

    /// True when the slot should be filled again from its start.
    pub(super) fn due(&mut self, window: &StemWindow) -> bool {
        let Some(stale) = self.stale.as_mut() else {
            return false;
        };
        let version = window.version();
        if version == stale.version {
            return false;
        }
        stale.version = version;
        let now = coverage(window, stale.start, stale.end);
        now & !stale.coverage != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deck::stem_window::{SegmentGrid, StemWake, WINDOW_FRAME_FLOATS};
    use std::sync::Arc;

    /// Segments of 96 frames every 64 (regions: Body(0) [0,64), Overlap(1) [64,96), Body(1)
    /// [96,128), Overlap(2) [128,160), ...).
    fn window() -> StemWindow {
        let grid = SegmentGrid::new(96, 64, 44_100, 44_100).expect("grid");
        StemWindow::new(grid, 6, Arc::new(StemWake::new())).expect("window")
    }

    fn publish(window: &StemWindow, c: u32) {
        let mut writer = window.begin_write(c).expect("free slot");
        let frames = vec![[0.0; WINDOW_FRAME_FLOATS]; writer.frames()];
        writer.write_frames(0, &frames);
        writer.publish();
    }

    #[test]
    fn horizon_follows_the_contiguous_run_of_segments() {
        let w = window();
        assert_eq!(ready_horizon(&w, 10, 10_000), 10, "nothing published");
        publish(&w, 0);
        assert_eq!(ready_horizon(&w, 10, 10_000), 96);
        publish(&w, 1);
        publish(&w, 3);
        assert_eq!(ready_horizon(&w, 10, 10_000), 160, "segment 2 is missing");
        // In overlap 1, segment 0 alone still covers the head.
        let w = window();
        publish(&w, 0);
        assert_eq!(ready_horizon(&w, 70, 10_000), 96);
        assert_eq!(ready_horizon(&w, 100, 10_000), 100);
        publish(&w, 2);
        assert_eq!(ready_horizon(&w, 130, 150), i64::MAX, "reaches the end");
    }

    #[test]
    fn the_lead_follows_the_rate_and_the_room_ends_a_crossfade_early() {
        assert_eq!(fallback_lead(0.0), 8192);
        assert_eq!(fallback_lead(2.0), 16_384);
        let w = window();
        assert_eq!(separated_room(&w, 10, 10_000, 8), 0);
        publish(&w, 0);
        publish(&w, 1);
        assert_eq!(separated_room(&w, 10, 10_000, 8), 160 - 8 - 10);
        assert_eq!(separated_room(&w, 155, 10_000, 8), 0);
        assert_eq!(separated_room(&w, 10, 150, 8), usize::MAX);
    }

    #[test]
    fn a_fallback_slot_is_due_once_a_new_segment_covers_it() {
        let w = window();
        let mut watch = PrefetchWatch::default();
        let seen = PrefetchWatch::snapshot(&w, 70, 140);
        watch.filled(70, 140, seen, 70);
        assert!(!watch.due(&w), "nothing changed");
        publish(&w, 5);
        assert!(!watch.due(&w), "a segment elsewhere");
        publish(&w, 1);
        assert!(watch.due(&w));
        assert!(!watch.due(&w), "reported once per change");
        watch.filled(70, 140, PrefetchWatch::snapshot(&w, 70, 140), 0);
        publish(&w, 2);
        assert!(!watch.due(&w), "a separated slot is never refilled");
    }
}
