//! What the decode thread does next, as a pure function of what is wanted, what is held and where
//! the running ffmpeg stands.

use super::cache::FrameCache;

/// Most frames decoded ahead of the playhead.
const MAX_AHEAD: u64 = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Idle,
    /// Take the next frame of the running stream.
    Read,
    /// Start ffmpeg at this frame.
    Restart(u64),
}

/// The running stream: where it started and what it reads next.
#[derive(Debug, Clone, Copy)]
pub struct Position {
    pub start: u64,
    pub next: u64,
}

#[derive(Debug, Clone, Copy)]
pub struct Demand {
    /// The frame on screen or wanted there; `None` before the first request.
    pub wanted: Option<u64>,
    pub reverse: bool,
    /// The first index known to be past the clip.
    pub end: u64,
    /// A stream started past the end, so only a read from the start can find the length.
    pub need_length: bool,
    /// Forward jumps up to this many frames are read through.
    pub skip: u64,
}

impl Demand {
    pub fn plan(&self, cache: &FrameCache, stream: Option<Position>) -> Step {
        let Some(wanted) = self.wanted else {
            return self.find_length(stream);
        };
        if wanted >= self.end {
            return self.find_length(stream);
        }
        let capacity = cache.capacity() as u64;
        // Never more than a read-through, or a restart would undo itself.
        let backfill = (capacity / 3).clamp(1, self.skip.max(1));
        if cache.get(wanted).is_none() {
            let from = if self.reverse {
                wanted.saturating_sub(backfill)
            } else {
                wanted
            };
            return self.reach(stream, wanted, from);
        }
        let step = if self.reverse {
            self.behind(cache, stream, wanted, (capacity / 6).max(1), backfill)
        } else {
            self.ahead(cache, stream, wanted, (capacity / 8).clamp(1, MAX_AHEAD))
        };
        match step {
            Step::Idle => self.find_length(stream),
            step => step,
        }
    }

    /// Reads on when `target` is just ahead of the stream, else starts at `from`.
    fn reach(&self, stream: Option<Position>, target: u64, from: u64) -> Step {
        match stream {
            // A stream that has given nothing yet is left to give one frame: ffmpeg's start-up
            // must not be thrown away each time the playhead moves on.
            Some(s) if s.next <= target && (s.next == s.start || target - s.next <= self.skip) => {
                Step::Read
            }
            _ => Step::Restart(from),
        }
    }

    /// Keeps a few frames after the playhead decoded.
    fn ahead(&self, cache: &FrameCache, stream: Option<Position>, at: u64, ahead: u64) -> Step {
        let have = cache.run_end(at);
        if have >= self.end.min(at.saturating_add(ahead + 1)) {
            return Step::Idle;
        }
        self.reach(stream, have, have)
    }

    /// Refills below the playhead before reverse play runs out of frames.
    fn behind(
        &self,
        cache: &FrameCache,
        stream: Option<Position>,
        at: u64,
        margin: u64,
        backfill: u64,
    ) -> Step {
        let low = cache.run_start(at);
        if low == 0 || at - low >= margin {
            return Step::Idle;
        }
        let from = low.saturating_sub(backfill);
        match stream {
            Some(s) if (from..low).contains(&s.next) => Step::Read,
            _ => Step::Restart(from),
        }
    }

    fn find_length(&self, stream: Option<Position>) -> Step {
        match (self.need_length, stream) {
            (false, _) => Step::Idle,
            (true, Some(s)) if s.start == 0 => Step::Read,
            (true, _) => Step::Restart(0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::VideoFrame;

    fn cache(capacity: usize, held: std::ops::Range<u64>) -> FrameCache {
        let mut cache = FrameCache::new(capacity);
        for i in held {
            cache.insert(i, VideoFrame::solid(1, 1, [0; 4]).unwrap(), i, false);
        }
        cache
    }

    fn demand(wanted: u64, reverse: bool) -> Demand {
        Demand {
            wanted: Some(wanted),
            reverse,
            end: u64::MAX,
            need_length: false,
            skip: 60,
        }
    }

    fn at(start: u64, next: u64) -> Option<Position> {
        Some(Position { start, next })
    }

    #[test]
    fn nothing_is_decoded_before_a_frame_is_wanted() {
        let idle = Demand {
            wanted: None,
            ..demand(0, false)
        };
        assert_eq!(idle.plan(&cache(48, 0..0), None), Step::Idle);
    }

    #[test]
    fn a_missing_frame_is_read_through_when_close_and_restarted_otherwise() {
        let empty = cache(48, 0..0);
        assert_eq!(demand(5, false).plan(&empty, None), Step::Restart(5));
        assert_eq!(demand(50, false).plan(&empty, at(0, 10)), Step::Read);
        assert_eq!(
            demand(500, false).plan(&empty, at(0, 10)),
            Step::Restart(500)
        );
        assert_eq!(demand(5, false).plan(&empty, at(0, 10)), Step::Restart(5));
        // A stream still starting up is not abandoned because the playhead moved on.
        assert_eq!(demand(500, false).plan(&empty, at(100, 100)), Step::Read);
    }

    #[test]
    fn forward_play_decodes_a_few_frames_ahead_and_no_more() {
        let held = cache(48, 0..10);
        assert_eq!(demand(5, false).plan(&held, at(0, 10)), Step::Read);
        assert_eq!(demand(2, false).plan(&held, at(0, 10)), Step::Idle);
        let short = Demand {
            end: 10,
            ..demand(9, false)
        };
        assert_eq!(short.plan(&held, at(0, 10)), Step::Idle);
    }

    #[test]
    fn a_loop_inside_the_cache_needs_no_new_stream() {
        let held = cache(48, 0..24);
        for wanted in 0..15 {
            assert_eq!(demand(wanted, false).plan(&held, at(0, 24)), Step::Idle);
        }
    }

    #[test]
    fn reverse_play_refills_below_the_playhead_before_it_runs_out() {
        let held = cache(48, 100..140);
        assert_eq!(demand(130, true).plan(&held, at(100, 140)), Step::Idle);
        assert_eq!(
            demand(104, true).plan(&held, at(100, 140)),
            Step::Restart(84)
        );
        assert_eq!(demand(104, true).plan(&held, at(84, 90)), Step::Read);
        // A miss while reversing starts early enough to fill the way back.
        assert_eq!(
            demand(50, true).plan(&held, at(100, 140)),
            Step::Restart(34)
        );
        assert_eq!(demand(3, true).plan(&held, at(100, 140)), Step::Restart(0));
    }

    #[test]
    fn a_start_past_the_end_reads_from_the_beginning() {
        let lost = Demand {
            end: 50,
            need_length: true,
            ..demand(70, false)
        };
        assert_eq!(lost.plan(&cache(48, 0..0), None), Step::Restart(0));
        assert_eq!(lost.plan(&cache(48, 0..0), at(0, 7)), Step::Read);
    }
}
