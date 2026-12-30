//! Audible reverse. The decoder only reads forward, so every frame pulled from it is also kept in a
//! ring of recent source frames; reverse reads that ring backwards, and when the playhead nears its
//! old end the decoder is asked to re-read an earlier block, which is prepended. Turning forward
//! again reads the ring until it catches up with the decoder. Stem tracks keep every stem, not the
//! mix, so reverse hears the stem controls as they are now; their ring holds fewer frames.
//! Allocation happens in `prepare`; the audio thread only indexes.

use super::{clear_tail, Playback, Shared};
use om_dsp::STEM_FRAME_FLOATS;
use std::sync::atomic::Ordering::Relaxed;

/// Floats kept per deck (16 MB).
const HISTORY_FLOATS: usize = 1 << 22;
/// Most frames kept: about 22 s at 48 kHz for a plain track (a stem track keeps 11 s).
const HISTORY_FRAMES: usize = 1 << 20;
/// Re-read this share of the history at once.
const BACKFILL_SHARE: i64 = 4;
/// Start re-reading when this share of the history is left behind the playhead.
const MARGIN_SHARE: i64 = 8;
/// Most frames moved from the decode ring per block while re-reading.
const BACKFILL_PER_BLOCK: usize = 16_384;
/// Output frames over which the switch into reverse is blended from the last forward frame.
const DECLICK: usize = 64;

/// A source frame as the decoder gives it: stereo in the first two floats, or all stems.
pub(super) type RawFrame = [f32; STEM_FRAME_FLOATS];

/// Recent source frames, addressed by source frame index; holds the contiguous range `lo..hi`.
pub(super) struct History {
    data: Box<[f32]>,
    /// Floats per frame.
    stride: usize,
    /// Frames the data holds at this stride, a power of two.
    frames: usize,
    most: usize,
    lo: i64,
    hi: i64,
}

impl History {
    pub(super) fn new(floats: usize, most_frames: usize) -> Self {
        let mut history = Self {
            data: vec![0.0; floats].into_boxed_slice(),
            stride: 0,
            frames: 1,
            most: most_frames,
            lo: 0,
            hi: 0,
        };
        history.set_stride(2);
        history
    }

    /// Changes the frame layout, which forgets everything held.
    fn set_stride(&mut self, stride: usize) {
        if stride == self.stride {
            return;
        }
        self.stride = stride;
        // Rounded down to a power of two so a slot is a mask.
        self.frames = 1 << (self.data.len() / stride).min(self.most).max(1).ilog2();
        (self.lo, self.hi) = (0, 0);
    }

    fn capacity(&self) -> i64 {
        self.frames as i64
    }

    fn slot(&self, index: i64) -> usize {
        (index as usize & (self.frames - 1)) * self.stride
    }

    fn write(&mut self, index: i64, frame: &RawFrame) {
        let (slot, stride) = (self.slot(index), self.stride);
        self.data[slot..slot + stride].copy_from_slice(&frame[..stride]);
    }

    pub(super) fn contains(&self, index: i64) -> bool {
        index >= self.lo && index < self.hi
    }

    pub(super) fn get(&self, index: i64) -> Option<RawFrame> {
        self.contains(index).then(|| {
            let slot = self.slot(index);
            let mut frame = [0.0; STEM_FRAME_FLOATS];
            frame[..self.stride].copy_from_slice(&self.data[slot..slot + self.stride]);
            frame
        })
    }

    /// Keeps a frame just decoded. A frame that does not touch the range starts a new one.
    pub(super) fn record(&mut self, index: i64, frame: &RawFrame) {
        if index != self.hi && !self.contains(index) {
            (self.lo, self.hi) = (index, index);
        }
        self.write(index, frame);
        if index == self.hi {
            self.hi += 1;
            self.lo = self.lo.max(self.hi - self.capacity());
        }
    }

    /// Empties the range, leaving it ready to grow from `index`.
    pub(super) fn reset(&mut self, index: i64) {
        (self.lo, self.hi) = (index, index);
    }

    /// Makes room to write `start..lo`: the newest frames that would share slots are forgotten.
    fn prepare_prepend(&mut self, start: i64) {
        self.hi = self.hi.min(start + self.capacity()).max(self.lo);
    }

    fn write_below(&mut self, index: i64, frame: &RawFrame) {
        self.write(index, frame);
    }

    /// The prepended block is complete and joins the range.
    fn extend_down(&mut self, start: i64) {
        self.lo = self.lo.min(start);
    }
}

/// A block being re-read: it joins the history once `next` reaches the old lower end.
#[derive(Clone, Copy)]
struct Backfill {
    start: i64,
    next: i64,
}

/// Reverse state of one deck.
#[derive(Default)]
pub(super) struct Reverse {
    pub(super) history: Option<History>,
    /// Source position of the next reversed output frame; `None` when playing forward.
    pos: Option<f64>,
    /// The block being re-read below the history.
    backfill: Option<Backfill>,
    /// Source step of the last reversed block, ramped from to avoid zipper noise.
    step: f64,
    /// The two frames last mixed down, so the stem mixer sees each source frame once.
    folded: [Option<(i64, [f32; 2])>; 2],
}

impl Reverse {
    /// Allocates the history; control thread.
    pub(super) fn prepare(&mut self) {
        if self.history.is_none() {
            self.history = Some(History::new(HISTORY_FLOATS, HISTORY_FRAMES));
        }
    }

    /// Drops what is in flight after a seek or load; history survives when `keep_at` is inside it.
    pub(super) fn reposition(&mut self, ring_idx: i64, same_track: bool) {
        self.pos = None;
        self.backfill = None;
        self.folded = [None; 2];
        if let Some(history) = &mut self.history {
            if !same_track || !(history.contains(ring_idx) || ring_idx == history.hi) {
                history.reset(ring_idx);
            }
        }
    }
}

impl Playback {
    /// Allocates the history the reverse needs; control thread, before audio runs.
    pub(in crate::deck) fn prepare_reverse(&mut self) {
        self.rev.prepare();
    }

    pub(super) fn reversing(&self) -> bool {
        self.rev.pos.is_some()
    }

    /// Renders one reversed block at `step` source frames per output frame.
    pub(super) fn render_reverse(
        &mut self,
        sh: &Shared,
        left: &mut [f32],
        right: &mut [f32],
        step: f64,
    ) {
        if self.rev.history.is_none() {
            clear_tail(left, right, 0);
            return;
        }
        let entering = self.rev.pos.is_none();
        if entering {
            self.rev.folded = [None; 2];
        }
        let mut pos = match self.rev.pos {
            Some(pos) => pos,
            None => self.enter_reverse(sh),
        };
        self.service_backfill(sh, pos);
        let from = if entering { step } else { self.rev.step };
        let ramp = (step - from) / left.len().max(1) as f64;
        let mut current = from;
        let last = self.last_out;
        for (i, (l, r)) in left.iter_mut().zip(right.iter_mut()).enumerate() {
            let frame = self.reverse_frame(pos);
            (*l, *r) = (frame[0], frame[1]);
            if entering && i < DECLICK {
                let t = (i + 1) as f32 / DECLICK as f32;
                *l = last[0] + (*l - last[0]) * t;
                *r = last[1] + (*r - last[1]) * t;
            }
            current += ramp;
            // Hold at the oldest frame available, so a slow re-read pauses rather than skips.
            pos = self.step_back(pos, current);
        }
        self.rev.step = step;
        self.rev.pos = Some(pos);
        sh.finished.store(false, Relaxed);
        self.remember_last_frame(left, right);
        sh.position_frames.store(pos.max(0.0) as i64, Relaxed);
    }

    /// Takes over from the forward renderers at the frame last heard.
    fn enter_reverse(&mut self, sh: &Shared) -> f64 {
        self.release_slot(sh);
        let pos = if self.primed {
            self.prev_idx as f64 + self.phase.min(1.0)
        } else {
            self.read_idx as f64
        };
        let newest = self.rev.history.as_ref().map_or(0, |h| h.hi - 1);
        pos.min(newest.max(0) as f64)
    }

    /// The mix of one held frame, reusing the last ones mixed.
    fn held_frame(&mut self, index: i64) -> Option<[f32; 2]> {
        let mixed = self.rev.folded.iter().flatten();
        if let Some(&(_, frame)) = mixed.into_iter().find(|(i, _)| *i == index) {
            return Some(frame);
        }
        let raw = self.rev.history.as_ref()?.get(index)?;
        let frame = self.fold(raw);
        self.rev.folded = [Some((index, frame)), self.rev.folded[0]];
        Some(frame)
    }

    fn reverse_frame(&mut self, pos: f64) -> [f32; 2] {
        let index = pos.floor() as i64;
        let Some(a) = self.held_frame(index) else {
            return [0.0; 2];
        };
        let b = self.held_frame(index + 1).unwrap_or(a);
        let t = (pos - index as f64) as f32;
        [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]
    }

    fn step_back(&self, pos: f64, step: f64) -> f64 {
        let lo = self.rev.history.as_ref().map_or(0, |h| h.lo);
        let next = pos - step;
        let loop_ = self.loop_snap;
        if loop_.active() && pos >= loop_.start as f64 && next < loop_.start as f64 {
            let wrapped = next + (loop_.end - loop_.start) as f64;
            let held = self
                .rev
                .history
                .as_ref()
                .is_some_and(|h| h.contains(wrapped as i64));
            if held {
                return wrapped;
            }
        }
        next.max(lo as f64)
    }

    /// Asks for, and drains, the block of audio before the history when the playhead nears it.
    fn service_backfill(&mut self, sh: &Shared, pos: f64) {
        let Some(history) = &mut self.rev.history else {
            return;
        };
        let Some(backfill) = self.rev.backfill else {
            let margin = history.capacity() / MARGIN_SHARE;
            if history.lo <= 0 || pos - (history.lo as f64) > margin as f64 {
                return;
            }
            let start = (history.lo - history.capacity() / BACKFILL_SHARE).max(0);
            history.prepare_prepend(start);
            self.rev.backfill = Some(Backfill { start, next: start });
            self.request_ring(sh, start);
            return;
        };
        // Until the decoder answers, the ring still holds frames from elsewhere.
        if self.ring_idx != backfill.next {
            self.request_ring(sh, backfill.next);
            return;
        }
        self.drain_backfill(sh, backfill.start);
    }

    fn drain_backfill(&mut self, sh: &Shared, start: i64) {
        let floor = self.rev.history.as_ref().map_or(0, |h| h.lo);
        let mut moved = 0;
        while self.ring_idx < floor && moved < BACKFILL_PER_BLOCK {
            let mut raw = [0.0_f32; STEM_FRAME_FLOATS];
            let (got, _) = self.ring.pop_partial_slice(&mut raw[..self.stride]);
            if got.len() < self.stride {
                break;
            }
            self.consume(sh, self.stride);
            if let Some(history) = &mut self.rev.history {
                history.write_below(self.ring_idx, &raw);
            }
            self.ring_idx += 1;
            self.ring_wanted = self.ring_idx;
            moved += 1;
        }
        if self.ring_idx < floor {
            self.rev.backfill = Some(Backfill {
                start,
                next: self.ring_idx,
            });
            return;
        }
        if let Some(history) = &mut self.rev.history {
            history.extend_down(start);
        }
        self.rev.backfill = None;
    }

    /// Returns to forward play at the reversed playhead. Frames up to the history's end come from
    /// the history; the decoder is pointed there so it takes over without a gap.
    pub(super) fn leave_reverse(&mut self, sh: &Shared) {
        let Some(pos) = self.rev.pos.take() else {
            return;
        };
        self.rev.backfill = None;
        let resume = self.rev.history.as_ref().map(|h| h.hi);
        self.read_idx = pos.max(0.0) as i64;
        self.prev_idx = self.read_idx;
        self.next_idx = self.read_idx;
        self.primed = false;
        self.have_first = false;
        self.phase = 0.0;
        self.path = super::Path::Cold;
        self.keylock.on_playhead_reset();
        if let Some(end) = resume.filter(|&end| end != self.ring_idx) {
            self.request_ring(sh, end);
        }
    }

    /// A frame behind the decoder's head that is still held.
    pub(super) fn read_history_frame(&self) -> Option<RawFrame> {
        if self.ring_idx == self.read_idx {
            return None;
        }
        self.rev.history.as_ref()?.get(self.read_idx)
    }

    pub(super) fn record_history(&mut self, index: i64, frame: &RawFrame) {
        if let Some(history) = &mut self.rev.history {
            history.set_stride(self.stride);
            history.record(index, frame);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{History, RawFrame};

    fn frame(i: i64) -> RawFrame {
        let mut frame = RawFrame::default();
        frame[..2].copy_from_slice(&[i as f32, -(i as f32)]);
        frame
    }

    #[test]
    fn recording_grows_a_range_bounded_by_the_capacity() {
        let mut h = History::new(16, 8);
        for i in 0..20 {
            h.record(i, &frame(i));
        }
        assert_eq!((h.lo, h.hi), (12, 20));
        assert_eq!(h.get(12), Some(frame(12)));
        assert_eq!(h.get(11), None);
        // Re-reading a held frame keeps the range; a jump starts over.
        h.record(15, &frame(15));
        assert_eq!((h.lo, h.hi), (12, 20));
        h.record(100, &frame(100));
        assert_eq!((h.lo, h.hi), (100, 101));
    }

    #[test]
    fn prepending_forgets_the_newest_frames_that_share_slots() {
        let mut h = History::new(16, 8);
        for i in 16..24 {
            h.record(i, &frame(i));
        }
        h.prepare_prepend(12);
        assert_eq!((h.lo, h.hi), (16, 20));
        for i in 12..16 {
            h.write_below(i, &frame(i));
        }
        h.extend_down(12);
        assert_eq!((h.lo, h.hi), (12, 20));
        for i in 12..20 {
            assert_eq!(h.get(i), Some(frame(i)), "{i}");
        }
    }

    #[test]
    fn stem_frames_are_kept_whole_and_a_new_layout_starts_over() {
        let mut h = History::new(64, 16);
        h.record(0, &frame(1));
        h.set_stride(8);
        assert_eq!(h.get(0), None);
        assert_eq!(h.capacity(), 8);
        let stems = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0];
        h.record(5, &stems);
        assert_eq!(h.get(5), Some(stems));
    }
}
