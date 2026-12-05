//! Position-indexed window of separated stem segments. The separation worker writes whole segments
//! into K slots; a deck's decoder thread pins and reads them by file position, in either direction.
//! Slots are `AtomicF32` cells guarded by a tag and a pin count (the hazard protocol of
//! `LoopPrefetch`), so nothing here needs `unsafe` and a reader never locks, blocks or allocates.
//!
//! Threads: one writer at a time ([`StemWindow::begin_write`], the worker); any number of readers
//! ([`StemWindow::pin`], the decoder). The decoder publishes where it reads
//! ([`StemWindow::publish_want`]) and what an active loop plays ([`StemWindow::publish_hold`]), and
//! wakes the worker through the shared [`StemWake`]. The deck closes a window it stops using for
//! good ([`StemWindow::close`]), which tells the worker to drop it.

mod grid;
#[cfg(test)]
mod tests;

use om_core::atomic::{AtomicF32, AtomicF64};
use om_core::sync::LockExt;
use std::sync::atomic::Ordering::{AcqRel, Acquire, Relaxed, Release, SeqCst};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

pub(crate) use grid::Region;
pub use grid::{SegmentGrid, MAX_SEGMENT};

/// Floats per window frame: L/R of drums, bass and vocals. "Other" is the reader's residual.
pub const WINDOW_FRAME_FLOATS: usize = 6;
/// Most slots a window may have (the writer tracks tried slots in a `u64`).
pub const MAX_SLOTS: usize = 64;

const EMPTY: u64 = u64::MAX;
const WRITING: u64 = u64::MAX - 1;
/// No loop hold. Segment indexes stay below `2^31`, so a packed pair never equals it.
const NO_HOLD: u64 = u64::MAX;

fn tag_of(segment: u32, generation: u32) -> u64 {
    (u64::from(segment) << 32) | u64::from(generation)
}

fn tag_segment(tag: u64) -> Option<u32> {
    (tag < WRITING).then_some((tag >> 32) as u32)
}

/// Why a window or a live reader could not be built.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StemWindowError {
    #[error("invalid segment grid: {0}")]
    Grid(&'static str),
    #[error("a stem window needs 1 to {MAX_SLOTS} slots, not {0}")]
    Slots(usize),
    #[error("a {crossfade}-frame crossfade does not fit a {overlap}-frame segment overlap")]
    Crossfade { crossfade: usize, overlap: i64 },
    #[error("the stem window is closed: its deck moved on to another track")]
    Closed,
}

/// Which way a reader moves through the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Direction {
    #[default]
    Forward,
    Backward,
}

impl Direction {
    /// +1 going forward, -1 going backward.
    pub(crate) fn sign(self) -> i64 {
        match self {
            Self::Forward => 1,
            Self::Backward => -1,
        }
    }

    /// True once `frame` is at or past `mark` in this direction.
    pub(crate) fn reached(self, frame: i64, mark: i64) -> bool {
        match self {
            Self::Forward => frame >= mark,
            Self::Backward => frame <= mark,
        }
    }
}

/// What the decoder last published: where it reads, how often it repositioned, which way it moves
/// and at what playback rate.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Want {
    pub frame: i64,
    pub seq: u32,
    pub direction: Direction,
    pub rate: f64,
}

/// Wakes the separation worker. One per worker, shared by every window it serves; notifying takes
/// no lock, and a wake-up lost in the race costs the worker one wait timeout. Every waiting thread
/// wakes (the worker and the watcher that stops its stale runs).
#[derive(Debug, Default)]
pub struct StemWake {
    lock: Mutex<()>,
    cond: Condvar,
    count: AtomicU64,
}

impl StemWake {
    pub fn new() -> Self {
        Self::default()
    }

    /// Any thread: counts a wake-up and signals the waiting threads without locking.
    pub fn notify(&self) {
        self.count.fetch_add(1, Release);
        self.cond.notify_all();
    }

    /// Wake-ups so far; pass it to [`Self::wait`].
    pub fn count(&self) -> u64 {
        self.count.load(Acquire)
    }

    /// Worker: sleeps until a wake-up after `seen` or `timeout`, and returns the new count.
    pub fn wait(&self, seen: u64, timeout: Duration) -> u64 {
        let guard = self.lock.lock_unpoisoned();
        if self.count() == seen {
            drop(self.cond.wait_timeout(guard, timeout));
        }
        self.count()
    }
}

struct Slot {
    tag: AtomicU64,
    pins: AtomicU32,
    cells: Box<[AtomicF32]>,
}

impl Slot {
    fn new(cells: usize) -> Self {
        Self {
            tag: AtomicU64::new(EMPTY),
            pins: AtomicU32::new(0),
            cells: (0..cells).map(|_| AtomicF32::new(0.0)).collect(),
        }
    }
}

/// Separated segments of one track, keyed by segment index. See the module docs for the threads.
pub struct StemWindow {
    grid: SegmentGrid,
    slots: Box<[Slot]>,
    wake: Arc<StemWake>,
    want_frame: AtomicI64,
    want_seq: AtomicU32,
    backward: AtomicBool,
    rate: AtomicF64,
    version: AtomicU64,
    next_generation: AtomicU32,
    writer_active: AtomicBool,
    /// Segments an active loop plays from its prefetch slot, `first << 32 | last`, or `NO_HOLD`.
    hold: AtomicU64,
    closed: AtomicBool,
}

impl StemWindow {
    /// Allocates `slots` slots of `grid.capacity()` frames each. Control or worker thread.
    pub fn new(
        grid: SegmentGrid,
        slots: usize,
        wake: Arc<StemWake>,
    ) -> Result<Self, StemWindowError> {
        if slots == 0 || slots > MAX_SLOTS {
            return Err(StemWindowError::Slots(slots));
        }
        let cells = grid.capacity() * WINDOW_FRAME_FLOATS;
        Ok(Self {
            grid,
            slots: (0..slots).map(|_| Slot::new(cells)).collect(),
            wake,
            want_frame: AtomicI64::new(0),
            want_seq: AtomicU32::new(0),
            backward: AtomicBool::new(false),
            rate: AtomicF64::new(1.0),
            version: AtomicU64::new(0),
            next_generation: AtomicU32::new(0),
            writer_active: AtomicBool::new(false),
            hold: AtomicU64::new(NO_HOLD),
            closed: AtomicBool::new(false),
        })
    }

    pub fn grid(&self) -> &SegmentGrid {
        &self.grid
    }

    pub fn slot_count(&self) -> usize {
        self.slots.len()
    }

    /// The worker's wake-up, shared with the other windows it serves.
    pub fn wake(&self) -> &Arc<StemWake> {
        &self.wake
    }

    /// Bumped on every publish, so the decoder can tell that new audio arrived.
    pub fn version(&self) -> u64 {
        self.version.load(Acquire)
    }

    /// True when segment `segment` is published (it may still be evicted at any time).
    pub fn contains(&self, segment: u32) -> bool {
        self.find(segment).is_some()
    }

    /// Reader: pins the newest copy of `segment` until the guard drops, or `None` when it is
    /// missing or being rewritten. Never waits, locks or allocates.
    pub fn pin(&self, segment: u32) -> Option<PinnedSegment<'_>> {
        let (index, tag) = self.find(segment)?;
        self.pin_at(index, tag)
    }

    fn find(&self, segment: u32) -> Option<(usize, u64)> {
        self.slots
            .iter()
            .map(|slot| slot.tag.load(SeqCst))
            .enumerate()
            .filter(|&(_, tag)| tag_segment(tag) == Some(segment))
            .max_by_key(|&(_, tag)| tag as u32)
    }

    fn pin_at(&self, index: usize, tag: u64) -> Option<PinnedSegment<'_>> {
        let slot = &self.slots[index];
        slot.pins.fetch_add(1, SeqCst);
        if slot.tag.load(SeqCst) != tag {
            // Rewritten since the lookup: report it missing instead of waiting for the writer.
            slot.pins.fetch_sub(1, SeqCst);
            return None;
        }
        let segment = tag_segment(tag)?;
        Some(PinnedSegment {
            slot,
            start: self.grid.start(segment),
            frames: self.grid.frames(segment),
        })
    }

    /// Worker: claims the unpinned slot farthest from the wanted frame (an empty slot or an old
    /// copy of `segment` first). `None` when every slot is pinned or another writer is active.
    pub fn begin_write(&self, segment: u32) -> Option<SegmentWriter<'_>> {
        self.begin_write_keeping(segment, &[])
    }

    /// Worker: as [`Self::begin_write`], but never evicts a segment in `keep` (the ones the
    /// worker still needs, which the distance to the want frame alone does not tell apart from
    /// stale ones). `None` also when every other slot is kept.
    pub fn begin_write_keeping(&self, segment: u32, keep: &[u32]) -> Option<SegmentWriter<'_>> {
        if segment > MAX_SEGMENT || self.writer_active.swap(true, SeqCst) {
            return None;
        }
        let want = self.want();
        let mut tried = 0_u64;
        while let Some(index) = self.pick_victim(segment, &want, tried, keep) {
            tried |= 1 << index;
            if self.claim(index) {
                return Some(self.writer(index, segment));
            }
        }
        self.writer_active.store(false, SeqCst);
        None
    }

    // Hides the slot, then backs off if a reader pinned it in between (its content is untouched).
    fn claim(&self, index: usize) -> bool {
        let slot = &self.slots[index];
        let old = slot.tag.load(SeqCst);
        slot.tag.store(WRITING, SeqCst);
        if slot.pins.load(SeqCst) == 0 {
            return true;
        }
        slot.tag.store(old, SeqCst);
        false
    }

    fn writer(&self, index: usize, segment: u32) -> SegmentWriter<'_> {
        SegmentWriter {
            window: self,
            index,
            segment,
            generation: self.next_generation.fetch_add(1, Relaxed),
            frames: self.grid.frames(segment),
            filled: 0,
            published: false,
        }
    }

    fn pick_victim(&self, segment: u32, want: &Want, tried: u64, keep: &[u32]) -> Option<usize> {
        let kept = |slot: &Slot| {
            tag_segment(slot.tag.load(SeqCst)).is_some_and(|s| s != segment && keep.contains(&s))
        };
        self.slots
            .iter()
            .enumerate()
            .filter(|&(i, slot)| {
                tried & (1 << i) == 0 && slot.pins.load(SeqCst) == 0 && !kept(slot)
            })
            .max_by_key(|&(_, slot)| self.eviction_rank(slot, segment, want))
            .map(|(i, _)| i)
    }

    /// Higher is evicted first: an old copy, then empty, then farthest, behind before ahead.
    fn eviction_rank(&self, slot: &Slot, segment: u32, want: &Want) -> (u8, i64, bool) {
        match tag_segment(slot.tag.load(SeqCst)) {
            Some(held) if held == segment => (2, 0, false),
            None => (1, 0, false),
            Some(held) => {
                let (gap, behind) = self.distance(held, want);
                (0, gap, behind)
            }
        }
    }

    /// Frames between the wanted frame and `segment`, and whether the segment lies behind it.
    fn distance(&self, segment: u32, want: &Want) -> (i64, bool) {
        let (lo, hi) = (self.grid.start(segment), self.grid.end(segment));
        let before = hi <= want.frame;
        let after = lo > want.frame;
        let gap = if before {
            want.frame - hi + 1
        } else {
            (lo - want.frame).max(0)
        };
        let behind = match want.direction {
            Direction::Forward => before,
            Direction::Backward => after,
        };
        (gap, behind)
    }

    /// Decoder: where it reads now and which way it moves; wakes the worker.
    pub fn publish_want(&self, frame: i64, direction: Direction) {
        self.store_want(frame, direction);
        self.wake.notify();
    }

    /// Decoder: like [`Self::publish_want`], and counts a reposition (seek, load, loop jump).
    pub fn publish_reposition(&self, frame: i64, direction: Direction) {
        self.store_want(frame, direction);
        // After the frame: a worker that sees the new count also sees where it points.
        self.want_seq.fetch_add(1, Release);
        self.wake.notify();
    }

    fn store_want(&self, frame: i64, direction: Direction) {
        self.want_frame.store(frame, Relaxed);
        self.backward
            .store(direction == Direction::Backward, Relaxed);
    }

    /// Decoder: the playback rate, so the worker can predict where the playhead will be.
    pub fn set_rate(&self, rate: f64) {
        self.rate.store(rate);
    }

    /// Decoder: the frames `[start, end)` an active loop plays from its prefetch slot, or `None`.
    /// The ring's read head sits past the slot then, so the worker keeps these segments as well
    /// as those around the want frame. Wakes the worker when the segments change.
    pub fn publish_hold(&self, frames: Option<(i64, i64)>) {
        let packed = frames
            .filter(|&(start, end)| end > start)
            .map_or(NO_HOLD, |(start, end)| {
                let (first, last) = self.grid.touching(start, end);
                (u64::from(first) << 32) | u64::from(last)
            });
        if self.hold.swap(packed, AcqRel) != packed {
            self.wake.notify();
        }
    }

    /// Worker: the first and last segment (inclusive) of the decoder's loop hold.
    pub fn hold(&self) -> Option<(u32, u32)> {
        let packed = self.hold.load(Acquire);
        (packed != NO_HOLD).then_some(((packed >> 32) as u32, packed as u32))
    }

    /// Control: the deck stopped reading this window for good (another track, unload, a new
    /// window). The worker drops it and decks refuse to attach it again. Wakes the worker.
    pub fn close(&self) {
        if !self.closed.swap(true, SeqCst) {
            self.wake.notify();
        }
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Acquire)
    }

    /// Worker: the decoder's last published position.
    pub fn want(&self) -> Want {
        let seq = self.want_seq.load(Acquire);
        Want {
            frame: self.want_frame.load(Relaxed),
            seq,
            direction: if self.backward.load(Relaxed) {
                Direction::Backward
            } else {
                Direction::Forward
            },
            rate: self.rate.load(),
        }
    }
}

/// A published segment that cannot be evicted until this guard drops.
pub struct PinnedSegment<'a> {
    slot: &'a Slot,
    start: i64,
    frames: usize,
}

impl PinnedSegment<'_> {
    /// First file frame of the segment.
    pub fn start(&self) -> i64 {
        self.start
    }

    /// File frames the segment spans.
    pub fn frames(&self) -> usize {
        self.frames
    }

    /// Drums, bass and vocals (L/R) at file frame `frame`; silence outside the segment.
    pub fn frame(&self, frame: i64) -> [f32; WINDOW_FRAME_FLOATS] {
        let mut out = [0.0; WINDOW_FRAME_FLOATS];
        let offset = frame - self.start;
        if (0..self.frames as i64).contains(&offset) {
            let base = offset as usize * WINDOW_FRAME_FLOATS;
            let cells = &self.slot.cells[base..base + WINDOW_FRAME_FLOATS];
            for (value, cell) in out.iter_mut().zip(cells) {
                *value = cell.load();
            }
        }
        out
    }
}

impl Drop for PinnedSegment<'_> {
    fn drop(&mut self) {
        self.slot.pins.fetch_sub(1, SeqCst);
    }
}

/// A claimed slot being filled with one segment. Readers cannot see it until [`Self::publish`];
/// dropping it unpublished leaves the slot empty.
pub struct SegmentWriter<'a> {
    window: &'a StemWindow,
    index: usize,
    segment: u32,
    generation: u32,
    frames: usize,
    filled: usize,
    published: bool,
}

impl SegmentWriter<'_> {
    pub fn segment(&self) -> u32 {
        self.segment
    }

    /// First file frame of the segment.
    pub fn start(&self) -> i64 {
        self.window.grid.start(self.segment)
    }

    /// File frames the segment spans; frames past it are ignored.
    pub fn frames(&self) -> usize {
        self.frames
    }

    /// Writes frames starting `offset` frames into the segment.
    pub fn write_frames(&mut self, offset: usize, frames: &[[f32; WINDOW_FRAME_FLOATS]]) {
        let end = (offset + frames.len()).min(self.frames);
        if offset >= end {
            return;
        }
        let cells = &self.window.slots[self.index].cells;
        let span = &cells[offset * WINDOW_FRAME_FLOATS..end * WINDOW_FRAME_FLOATS];
        for (dst, src) in span.chunks_exact(WINDOW_FRAME_FLOATS).zip(frames) {
            for (cell, value) in dst.iter().zip(src) {
                cell.store(*value);
            }
        }
        self.filled = self.filled.max(end);
    }

    /// Makes the segment visible to readers. Frames after the last one written read as silence.
    pub fn publish(mut self) {
        let slot = &self.window.slots[self.index];
        for cell in &slot.cells[self.filled * WINDOW_FRAME_FLOATS..] {
            cell.store(0.0);
        }
        slot.tag
            .store(tag_of(self.segment, self.generation), SeqCst);
        self.window.version.fetch_add(1, Release);
        self.published = true;
    }
}

impl Drop for SegmentWriter<'_> {
    fn drop(&mut self) {
        if !self.published {
            self.window.slots[self.index].tag.store(EMPTY, SeqCst);
        }
        self.window.writer_active.store(false, SeqCst);
    }
}
