//! What one deck needs from the worker, as pure arithmetic over its window's grid and the decoder's
//! published want frame: the segments to keep, the ones to separate next with their deadlines, and
//! whether a segment already being separated is still worth finishing.
//!
//! A reader stream enters an overlap with whatever the window holds then and keeps that to the
//! overlap's end, so a segment that arrives after the stream passed its last chance is useless. The
//! first segment after a reposition is therefore the first one the stream can still enter when
//! the run ends (`lead` frames later), in the direction of travel.

use om_engine::deck::{Direction, SegmentGrid, Want, MAX_SLOTS};

/// Slowest rate used for deadlines, so a stopped deck still orders its segments by distance.
const MIN_RATE: f64 = 1e-3;

/// What the planner knows about one deck.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct DeckView {
    pub grid: SegmentGrid,
    /// Segments the track has.
    pub segments: u32,
    pub want: Want,
    /// First and last segment of an active loop's prefetch slot.
    pub hold: Option<(u32, u32)>,
    /// Window slots; a plan keeps at most one fewer, so a write always has a slot to take.
    pub slots: usize,
}

/// One segment of a plan. `deadline` is the seconds until the reader needs it, or `None` for a
/// segment only kept (in use, but too late to start separating).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Need {
    pub segment: u32,
    pub deadline: Option<f64>,
}

/// The segments one deck needs, most important first.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Plan {
    items: [Need; MAX_SLOTS],
    len: usize,
    cap: usize,
}

impl Plan {
    fn new(cap: usize) -> Self {
        Self {
            items: [Need {
                segment: 0,
                deadline: None,
            }; MAX_SLOTS],
            len: 0,
            cap: cap.clamp(1, MAX_SLOTS),
        }
    }

    pub fn needs(&self) -> &[Need] {
        &self.items[..self.len]
    }

    /// The segments the window must not evict.
    pub fn keep(&self) -> impl Iterator<Item = u32> + '_ {
        self.needs().iter().map(|n| n.segment)
    }

    /// Adds a segment, or gives one already there a deadline; false when the plan is full.
    fn push(&mut self, segment: u32, deadline: Option<f64>) -> bool {
        if let Some(n) = self.items[..self.len]
            .iter_mut()
            .find(|n| n.segment == segment)
        {
            n.deadline = n.deadline.or(deadline);
            return true;
        }
        if self.len == self.cap {
            return false;
        }
        self.items[self.len] = Need { segment, deadline };
        self.len += 1;
        true
    }
}

/// The deck's needs when a run started now ends `lead` frames of playback later: the loop hold,
/// the segments the reader is in, then segments from the first it can still enter, in the
/// direction of travel, as far as the window holds.
pub(crate) fn plan(view: &DeckView, lead: i64) -> Plan {
    let mut plan = Plan::new(view.slots.saturating_sub(1));
    let Some(last) = view.segments.checked_sub(1) else {
        return plan;
    };
    if let Some((first, end)) = view.hold {
        for c in first..=end.min(last) {
            plan.push(c, Some(0.0));
        }
    }
    for c in in_use(view).into_iter().flatten() {
        plan.push(c, None);
    }
    let mut next = first_useful(view, lead);
    while let Some(c) = next {
        if !plan.push(c, Some(deadline(view, c))) {
            break;
        }
        next = step(view.want.direction, c, last);
    }
    plan
}

/// True while separating `c` is still worth finishing when it is ready `lead` frames from now:
/// the loop holds it, the reader is in it, or the reader can still enter it and it lies within
/// the window's reach.
pub(crate) fn useful(view: &DeckView, lead: i64, c: u32) -> bool {
    if view
        .hold
        .is_some_and(|(first, end)| (first..=end).contains(&c))
        || in_use(view).contains(&Some(c))
    {
        return true;
    }
    let Some(first) = first_useful(view, lead) else {
        return false;
    };
    let reach = view.slots.saturating_sub(2) as u32;
    match view.want.direction {
        Direction::Forward => c >= first && c - first <= reach,
        Direction::Backward => c <= first && first - c <= reach,
    }
}

/// The segments holding the want frame: its own and, inside an overlap, the one before.
fn in_use(view: &DeckView) -> [Option<u32>; 2] {
    let (g, w) = (&view.grid, view.want.frame.max(0));
    let c = g.segment_at(w);
    let inside = |s: u32| (s < view.segments).then_some(s);
    let prev = (c > 0 && w < g.end(c - 1)).then(|| c - 1);
    [inside(c), prev.and_then(inside)]
}

/// The first segment the reader can still enter `lead` frames from now, or `None` past the end.
fn first_useful(view: &DeckView, lead: i64) -> Option<u32> {
    let (g, w) = (&view.grid, view.want.frame.max(0));
    let last = view.segments.checked_sub(1)?;
    match view.want.direction {
        Direction::Forward => {
            let at = w.saturating_add(lead.max(0));
            let mut c = g.segment_at(w);
            // Useful until the stream reaches the next overlap without it.
            while c < last && g.start(c + 1) <= at {
                c += 1;
            }
            (c <= last).then_some(c)
        }
        Direction::Backward => {
            let at = w.saturating_sub(lead.max(0));
            let mut c = g.segment_at(w);
            if c > 0 && w < g.end(c - 1) {
                c -= 1;
            }
            c = c.min(last);
            while c > 0 && g.end(c - 1) > at {
                c -= 1;
            }
            Some(c)
        }
    }
}

/// Seconds until the reader, moving at the published rate, first needs `c`: entering its overlap
/// with the segment before (forward) or after (backward).
fn deadline(view: &DeckView, c: u32) -> f64 {
    let (g, w) = (&view.grid, view.want.frame);
    let frames = match view.want.direction {
        Direction::Forward => g.start(c) - w,
        Direction::Backward => w - g.end(c),
    };
    let speed = view.want.rate.max(MIN_RATE) * f64::from(g.file_rate());
    frames.max(0) as f64 / speed
}

fn step(direction: Direction, c: u32, last: u32) -> Option<u32> {
    match direction {
        Direction::Forward => (c < last).then(|| c + 1),
        Direction::Backward => c.checked_sub(1),
    }
}

/// Frames the playhead moves in `seconds` at the published rate.
pub(crate) fn lead_frames(view: &DeckView, seconds: f64) -> i64 {
    let frames = view.want.rate.max(0.0) * f64::from(view.grid.file_rate()) * seconds.max(0.0);
    frames.min(i64::MAX as f64) as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Segments of 96 frames every 64: Body(0) [0, 64), Overlap(1) [64, 96), Body(1) [96, 128),
    /// Overlap(2) [128, 160), ...
    fn view(frame: i64, direction: Direction, slots: usize) -> DeckView {
        DeckView {
            grid: SegmentGrid::new(96, 64, 44_100, 44_100).expect("grid"),
            segments: 10,
            want: Want {
                frame,
                seq: 0,
                direction,
                rate: 1.0,
            },
            hold: None,
            slots,
        }
    }

    fn segments(plan: &Plan) -> Vec<u32> {
        plan.keep().collect()
    }

    fn jobs(plan: &Plan) -> Vec<u32> {
        plan.needs()
            .iter()
            .filter(|n| n.deadline.is_some())
            .map(|n| n.segment)
            .collect()
    }

    #[test]
    fn forward_plans_start_at_the_reader_and_look_ahead() {
        let p = plan(&view(100, Direction::Forward, 4), 0);
        assert_eq!(segments(&p), [1, 2, 3]);
        assert_eq!(p.needs()[0].deadline, Some(0.0), "the reader is in it");
        let ahead = p.needs()[1].deadline.expect("a job");
        assert!((ahead - 28.0 / 44_100.0).abs() < 1e-12, "{ahead}");
        // Inside overlap 2 the reader may hold segment 1 too: kept, not separated again.
        let p = plan(&view(140, Direction::Forward, 4), 0);
        assert_eq!(segments(&p), [2, 1, 3]);
        assert_eq!(jobs(&p), [2, 3]);
    }

    #[test]
    fn the_first_segment_is_the_first_the_reader_can_still_enter() {
        // At 100 with a 20-frame run, segment 1 arrives at 120, before overlap 2 starts at 128.
        assert_eq!(
            jobs(&plan(&view(100, Direction::Forward, 4), 20)),
            [1, 2, 3]
        );
        // With a 30-frame run the reader enters overlap 2 without segment 1, which is useless.
        let p = plan(&view(100, Direction::Forward, 4), 30);
        assert_eq!(jobs(&p), [2, 3]);
        assert_eq!(segments(&p), [1, 2, 3], "segment 1 is still kept");
        // Far ahead: the playhead's predicted position.
        assert_eq!(jobs(&plan(&view(100, Direction::Forward, 3), 200)), [4]);
    }

    #[test]
    fn reverse_plans_fill_behind() {
        let p = plan(&view(100, Direction::Backward, 4), 0);
        assert_eq!(segments(&p), [1, 0]);
        // Inside overlap 2 going backward, segment 1 is the one the reader moves into.
        let p = plan(&view(140, Direction::Backward, 4), 0);
        assert_eq!(segments(&p), [2, 1, 0]);
        assert_eq!(jobs(&p), [1, 0]);
        let d = p.needs()[2].deadline.expect("a job");
        assert!((d - 44.0 / 44_100.0).abs() < 1e-12, "{d}");
        // Backward from 300 with a 40-frame run the reader is inside overlap 4 [256, 288) when
        // segment 4 is ready, too late for it.
        assert_eq!(jobs(&plan(&view(300, Direction::Backward, 4), 40)), [3, 2]);
    }

    #[test]
    fn the_loop_hold_comes_first_and_shares_the_window() {
        let mut v = view(400, Direction::Forward, 4);
        v.hold = Some((1, 2));
        let p = plan(&v, 0);
        assert_eq!(segments(&p), [1, 2, 6]);
        assert_eq!(jobs(&p), [1, 2, 6]);
        assert!(p.needs().iter().take(2).all(|n| n.deadline == Some(0.0)));
    }

    #[test]
    fn faster_decks_and_nearer_segments_have_earlier_deadlines() {
        let slow = view(100, Direction::Forward, 4);
        let fast = DeckView {
            want: Want {
                rate: 2.0,
                ..slow.want
            },
            ..slow
        };
        let deadline_of = |v: &DeckView| plan(v, 0).needs()[1].deadline.expect("a job");
        assert!((deadline_of(&fast) * 2.0 - deadline_of(&slow)).abs() < 1e-12);
    }

    #[test]
    fn a_run_is_useful_while_the_reader_can_still_enter_its_segment() {
        let v = view(100, Direction::Forward, 4);
        assert!(useful(&v, 0, 1) && useful(&v, 0, 2) && useful(&v, 0, 3));
        assert!(!useful(&v, 0, 4), "beyond the window's reach");
        assert!(!useful(&v, 0, 0), "behind the reader");
        assert!(useful(&v, 30, 1), "kept while the reader is in it");
        let behind = view(300, Direction::Forward, 4);
        assert!(!useful(&behind, 0, 1), "the deck moved past it");
        let mut looping = behind;
        looping.hold = Some((1, 1));
        assert!(useful(&looping, 0, 1), "the loop still plays it");
        assert!(!useful(&view(100, Direction::Backward, 4), 0, 2));
    }

    #[test]
    fn an_empty_track_or_a_want_past_the_end_needs_nothing() {
        let mut v = view(100, Direction::Forward, 4);
        v.segments = 0;
        assert!(plan(&v, 0).needs().is_empty());
        let past = view(10_000, Direction::Forward, 4);
        assert!(plan(&past, 0).needs().is_empty());
        assert_eq!(lead_frames(&past, 0.5), 22_050);
    }
}
