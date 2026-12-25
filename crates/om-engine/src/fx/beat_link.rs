//! Ties an FX rack to the beat grid of the deck it follows. The control thread publishes a piece of
//! the grid (about 30 Hz); the audio thread evaluates it at the frame the deck is sounding, so the
//! beat is exact however late the piece is.

use crate::deck::{DeckClock, Heard};
use crate::grid::{BeatGrid, GridSegment};
use om_core::atomic::AtomicF64;
use om_core::sync::LockExt;
use std::sync::atomic::{fence, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// Slower than this the grid is not followed: a cycle would seem stuck.
const MIN_FOLLOWED_BPM: f64 = 20.0;
/// Attempts to read a piece before keeping the previous one while a writer is mid-update.
const READ_ATTEMPTS: usize = 4;
const NO_DECK: usize = usize::MAX;
const SEGMENTS: usize = 2;
const FIELDS: usize = 5;

/// Where an effect's block starts on the beat grid.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BeatPosition {
    /// Beat of the block's first sample, counted from the grid's beat 0 (a downbeat).
    pub beat: f64,
    /// Beats per output sample, from the deck's real speed.
    pub per_sample: f64,
}

/// The part of a deck's grid around its playhead: the segment it is in and the one it enters next.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct GridPiece {
    pub deck: usize,
    pub segments: [GridSegment; SEGMENTS],
}

impl GridPiece {
    /// The segment at the playhead and the one playback reaches next: the loop start's when a loop
    /// leads back over a tempo change, else the following one. Control thread.
    pub fn around(
        deck: usize,
        grid: &dyn BeatGrid,
        playhead: i64,
        loop_start: Option<i64>,
    ) -> Self {
        let current = grid.segment_at(playhead);
        let next = match loop_start {
            Some(start) if (start as f64) < current.start_frame => grid.segment_at(start),
            _ if current.end_frame.is_finite() => grid.segment_at(current.end_frame.ceil() as i64),
            _ => current,
        };
        Self {
            deck,
            segments: [current, next],
        }
    }
}

/// One rack's grid piece, and the clocks of the decks it can follow. Writers serialise on a mutex
/// (control side only); the audio thread takes a lock-free seqlock copy, as for `LoopState`.
#[derive(Debug, Default)]
pub(crate) struct BeatLink {
    clocks: Vec<Arc<DeckClock>>,
    write_lock: Mutex<()>,
    seq: AtomicU32,
    deck: AtomicUsize,
    fields: [[AtomicF64; FIELDS]; SEGMENTS],
}

impl BeatLink {
    pub fn new(clocks: Vec<Arc<DeckClock>>) -> Self {
        Self {
            clocks,
            deck: AtomicUsize::new(NO_DECK),
            ..Self::default()
        }
    }

    /// Control thread. `None` lets the effects run freely.
    pub fn publish(&self, piece: Option<&GridPiece>) {
        let _guard = self.write_lock.lock_unpoisoned();
        let seq = self.seq.load(Ordering::Relaxed);
        self.seq.store(seq.wrapping_add(1), Ordering::Relaxed);
        // Keeps the odd sequence number visible before any of the new fields.
        fence(Ordering::Release);
        self.deck
            .store(piece.map_or(NO_DECK, |p| p.deck), Ordering::Relaxed);
        for (cells, segment) in self
            .fields
            .iter()
            .zip(piece.iter().flat_map(|p| &p.segments))
        {
            for (cell, value) in cells.iter().zip(to_fields(segment)) {
                cell.store(value);
            }
        }
        self.seq.store(seq.wrapping_add(2), Ordering::Release);
    }

    /// The published piece; the outer `None` only while a writer is mid-update.
    fn load(&self) -> Option<Option<GridPiece>> {
        for _ in 0..READ_ATTEMPTS {
            let seq = self.seq.load(Ordering::Acquire);
            if seq & 1 != 0 {
                continue;
            }
            let deck = self.deck.load(Ordering::Relaxed);
            let segments = std::array::from_fn(|s| {
                from_fields(std::array::from_fn(|f| self.fields[s][f].load()))
            });
            fence(Ordering::Acquire);
            if self.seq.load(Ordering::Relaxed) == seq {
                return Some((deck != NO_DECK).then_some(GridPiece { deck, segments }));
            }
        }
        None
    }
}

fn to_fields(s: &GridSegment) -> [f64; FIELDS] {
    [
        s.start_frame,
        s.end_frame,
        s.anchor_frame,
        s.anchor_beat,
        s.beats_per_frame,
    ]
}

fn from_fields(fields: [f64; FIELDS]) -> GridSegment {
    let [start_frame, end_frame, anchor_frame, anchor_beat, beats_per_frame] = fields;
    GridSegment {
        start_frame,
        end_frame,
        anchor_frame,
        anchor_beat,
        beats_per_frame,
    }
}

/// Audio-thread end of a [`BeatLink`].
#[derive(Debug)]
pub(crate) struct BeatFollower {
    link: Arc<BeatLink>,
    piece: Option<GridPiece>,
    /// Frames the block's audio lags the deck clocks (plugin delay compensation).
    lag: usize,
}

impl BeatFollower {
    pub fn new(link: Arc<BeatLink>) -> Self {
        Self {
            link,
            piece: None,
            lag: 0,
        }
    }

    pub fn set_lag(&mut self, frames: usize) {
        self.lag = frames;
    }

    /// The beats under a block of `frames` samples the followed deck has just rendered. `None` when
    /// there is no deck or grid to follow, or the deck is not playing.
    pub fn block(&mut self, frames: usize, sample_rate: f64) -> Option<BlockBeats> {
        if let Some(piece) = self.link.load() {
            self.piece = piece;
        }
        let piece = self.piece?;
        Some(BlockBeats {
            segments: piece.segments,
            heard: self.link.clocks.get(piece.deck)?.heard()?,
            frames,
            lag: self.lag,
            min_per_sample: MIN_FOLLOWED_BPM / (60.0 * sample_rate),
        })
    }
}

/// Beat positions inside one block, measured back from the block's last frame.
#[derive(Debug, Clone, Copy)]
pub(crate) struct BlockBeats {
    segments: [GridSegment; SEGMENTS],
    heard: Heard,
    frames: usize,
    lag: usize,
    min_per_sample: f64,
}

impl BlockBeats {
    /// The beat under sample `offset`. `None` off the known piece of the grid (for one control tick
    /// after a jump to another tempo) and when the deck is all but standing still.
    pub fn at(&self, offset: usize) -> Option<BeatPosition> {
        let back = (self.frames + self.lag) as f64 - 1.0 - offset as f64;
        let frame = self.heard.frame - back * self.heard.step;
        let segment = self.segments.iter().find(|s| s.contains(frame))?;
        let position = BeatPosition {
            beat: segment.beat_at(frame),
            per_sample: segment.beats_per_frame * self.heard.step,
        };
        // A broken grid gives a beat that is no number, or a speed that fails the comparison.
        let followable =
            position.beat.is_finite() && position.per_sample.abs() >= self.min_per_sample;
        followable.then_some(position)
    }
}
