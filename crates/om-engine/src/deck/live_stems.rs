//! Live stems on the deck's decoder thread. A [`LiveStemReader`] decodes the track itself and
//! combines those mix frames with the separated segments in a [`StemWindow`] into the eight-float
//! frames file stems produce (drums, bass, vocals, other). "Other" is the residual of the mix, so
//! the four buses always sum to the decoded file; where no segment is ready every bus carries a
//! quarter of the mix (fallback F1). Composition changes are linear crossfades, so no bus jumps.
//!
//! Reads are random access in both directions. Each contiguous run of reads (the ring, a loop
//! prefetch) keeps its own crossfade state, matched by position, so interleaved runs do not
//! disturb each other. The read path never allocates, locks or waits.

mod cursor;
mod mixture;
#[cfg(test)]
mod tests;

use super::source::SourceReader;
use super::stem_window::{Direction, StemWindow, StemWindowError};
use cursor::{Block, Cursor, Env};
use mixture::{Comp, Mixture};
use om_dsp::STEM_FRAME_FLOATS;
use std::sync::Arc;

/// Crossfade length in file frames (23 ms at 44.1 kHz).
pub const CROSSFADE_FRAMES: usize = 1024;
/// Production streams tracked at once (the ring and a loop prefetch need two).
const STREAMS: usize = 4;

/// Random-access stereo frames of the track a live reader separates.
pub trait MixSource: Send {
    fn length_frames(&self) -> i64;
    /// Fills `dst` from frame `from` and returns how many frames were decoded; the rest is silence.
    fn read_stereo(&mut self, from: i64, dst: &mut [[f32; 2]]) -> usize;
    /// True once after a read failed for another reason than the end of the audio.
    fn take_read_error(&mut self) -> bool {
        false
    }
}

impl MixSource for SourceReader {
    fn length_frames(&self) -> i64 {
        self.info().length_frames
    }

    fn read_stereo(&mut self, from: i64, dst: &mut [[f32; 2]]) -> usize {
        SourceReader::read_stereo(self, from, dst)
    }

    fn take_read_error(&mut self) -> bool {
        SourceReader::take_read_error(self)
    }
}

/// What the last [`LiveStemReader::read_frames`] produced.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReadSummary {
    pub frames: usize,
    /// Frames that carried any fallback audio.
    pub fallback_frames: usize,
    /// First frame, in production order, made from separated audio only.
    pub first_separated: Option<i64>,
    /// The read did not continue an earlier one (a seek, a load or a loop prefetch).
    pub repositioned: bool,
}

/// Counters since the reader was built.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LiveStemStats {
    pub separated_frames: u64,
    pub fallback_frames: u64,
    /// Compositions dropped without a crossfade because their segment was evicted mid-use.
    pub hard_switches: u64,
}

/// Per-frame bookkeeping shared by the streams.
#[derive(Default)]
struct Tally {
    stats: LiveStemStats,
    summary: ReadSummary,
    #[cfg(test)]
    trace: Option<Vec<TraceFrame>>,
}

impl Tally {
    fn count(&mut self, mixture: &Mixture, frame: i64) {
        if mixture.weight(Comp::Fallback) > 0.0 {
            self.stats.fallback_frames += 1;
            self.summary.fallback_frames += 1;
        } else {
            self.stats.separated_frames += 1;
            self.summary.first_separated.get_or_insert(frame);
        }
    }
}

/// Builds stem frames for one deck from its own decoder and a separation window. Decoder thread.
pub struct LiveStemReader<S: MixSource = SourceReader> {
    source: S,
    window: Arc<StemWindow>,
    crossfade: usize,
    direction: Direction,
    streams: [Cursor; STREAMS],
    clock: u64,
    scratch: Vec<[f32; 2]>,
    tally: Tally,
}

impl<S: MixSource> LiveStemReader<S> {
    pub(super) fn take_read_error(&mut self) -> bool {
        self.source.take_read_error()
    }

    /// `scratch_frames` bounds one internal decode; longer reads are split. Control thread.
    pub fn new(
        source: S,
        window: Arc<StemWindow>,
        scratch_frames: usize,
    ) -> Result<Self, StemWindowError> {
        Self::with_crossfade(source, window, scratch_frames, CROSSFADE_FRAMES)
    }

    /// As [`Self::new`] with another crossfade length; it must fit the window's segment overlap.
    pub fn with_crossfade(
        source: S,
        window: Arc<StemWindow>,
        scratch_frames: usize,
        crossfade_frames: usize,
    ) -> Result<Self, StemWindowError> {
        let overlap = window.grid().min_overlap_frames();
        if crossfade_frames == 0 || crossfade_frames as i64 > overlap {
            return Err(StemWindowError::Crossfade {
                crossfade: crossfade_frames,
                overlap,
            });
        }
        Ok(Self {
            source,
            window,
            crossfade: crossfade_frames,
            direction: Direction::Forward,
            streams: [Cursor::IDLE; STREAMS],
            clock: 0,
            scratch: vec![[0.0; 2]; scratch_frames.max(1)],
            tally: Tally::default(),
        })
    }

    /// Production order for reads that start a new stream; a contiguous read keeps its stream's.
    pub fn set_direction(&mut self, direction: Direction) {
        self.direction = direction;
    }

    pub fn direction(&self) -> Direction {
        self.direction
    }

    pub fn window(&self) -> &Arc<StemWindow> {
        &self.window
    }

    /// Crossfade length in file frames.
    pub fn crossfade_frames(&self) -> usize {
        self.crossfade
    }

    pub fn source(&self) -> &S {
        &self.source
    }

    pub fn last_read(&self) -> ReadSummary {
        self.tally.summary
    }

    pub fn stats(&self) -> LiveStemStats {
        self.tally.stats
    }

    /// Fills `dst` with stem frames from source frame `from` (frames before 0 and past the end
    /// are silence). Returns how many frames the decoder produced, like file stems.
    pub fn read_frames(&mut self, from: i64, dst: &mut [[f32; STEM_FRAME_FLOATS]]) -> usize {
        self.tally.summary = ReadSummary {
            frames: dst.len(),
            ..ReadSummary::default()
        };
        let lead = usize::try_from(-from).unwrap_or(0).min(dst.len());
        dst[..lead].fill([0.0; STEM_FRAME_FLOATS]);
        let (from, body) = (from + lead as i64, &mut dst[lead..]);
        if body.is_empty() {
            return 0;
        }
        let stream = self.stream_for(from, body.len());
        match self.read_chunks(stream, from, body) {
            0 => 0,
            decoded => lead + decoded,
        }
    }

    /// The stream this read continues, or a fresh one in place of the least recently used.
    fn stream_for(&mut self, from: i64, len: usize) -> usize {
        self.clock += 1;
        let end = from + len as i64;
        let found = self.streams.iter().position(|s| s.continues(from, end));
        let index = found.unwrap_or_else(|| self.least_recent());
        if found.is_none() {
            self.streams[index] = Cursor::new(self.direction);
            self.tally.summary.repositioned = true;
        }
        self.streams[index].touch(from, end, self.clock);
        index
    }

    fn least_recent(&self) -> usize {
        (0..STREAMS)
            .min_by_key(|&i| self.streams[i].last_used)
            .unwrap_or(0)
    }

    /// Splits a read into scratch-sized chunks, visited in the stream's direction.
    fn read_chunks(
        &mut self,
        stream: usize,
        from: i64,
        dst: &mut [[f32; STEM_FRAME_FLOATS]],
    ) -> usize {
        let step = self.scratch.len();
        let count = dst.len().div_ceil(step);
        let backward = self.streams[stream].dir == Direction::Backward;
        let mut decoded = 0;
        for i in 0..count {
            let lo = if backward { count - 1 - i } else { i } * step;
            let hi = (lo + step).min(dst.len());
            let got = self.read_chunk(stream, from + lo as i64, &mut dst[lo..hi]);
            if got > 0 {
                decoded = decoded.max(lo + got);
            }
        }
        decoded
    }

    fn read_chunk(
        &mut self,
        stream: usize,
        start: i64,
        out: &mut [[f32; STEM_FRAME_FLOATS]],
    ) -> usize {
        let n = out.len();
        let got = self
            .source
            .read_stereo(start, &mut self.scratch[..n])
            .min(n);
        let track_len = self.source.length_frames();
        let live = usize::try_from(track_len - start).unwrap_or(0).min(n);
        out[live..].fill([0.0; STEM_FRAME_FLOATS]);
        let env = Env {
            window: &self.window,
            grid: *self.window.grid(),
            step: 1.0 / self.crossfade as f64,
            crossfade: self.crossfade as i64,
            track_len,
        };
        let mut block = Block {
            start,
            mix: &self.scratch[..live],
            decoded: got.min(live),
            out: &mut out[..live],
        };
        self.streams[stream].compose(&env, &mut block, &mut self.tally);
        got
    }
}

/// Test hook: the weight each audio source had at one produced frame (metric M5).
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct TraceFrame {
    pub frame: i64,
    pub fallback: f64,
    /// `(segment, weight)`; unused entries hold `u32::MAX`.
    pub segments: [(u32, f64); 2],
}

#[cfg(test)]
impl TraceFrame {
    fn capture(mixture: &Mixture, grid: &super::stem_window::SegmentGrid, frame: i64) -> Self {
        let mut trace = Self {
            frame,
            fallback: 0.0,
            segments: [(u32::MAX, 0.0); 2],
        };
        for (comp, w) in mixture.items() {
            match comp {
                Comp::Fallback => trace.fallback += w,
                Comp::Seg(s) => trace.add(s, w),
                Comp::Blend(c) => {
                    let t = f64::from(grid.prev_weight(c, frame));
                    trace.add(c - 1, w * t);
                    trace.add(c, w * (1.0 - t));
                }
            }
        }
        trace
    }

    fn add(&mut self, segment: u32, weight: f64) {
        let slot = self
            .segments
            .iter()
            .position(|&(s, _)| s == segment)
            .or_else(|| self.segments.iter().position(|&(s, _)| s == u32::MAX))
            .expect("a frame is covered by at most two segments");
        self.segments[slot] = (segment, self.segments[slot].1 + weight);
    }

    /// Weight of segment `segment` (0 when absent).
    pub fn segment(&self, segment: u32) -> f64 {
        self.segments
            .iter()
            .find(|&&(s, _)| s == segment)
            .map_or(0.0, |&(_, w)| w)
    }
}

#[cfg(test)]
impl Tally {
    fn trace(&mut self, mixture: &Mixture, grid: &super::stem_window::SegmentGrid, frame: i64) {
        if let Some(trace) = self.trace.as_mut() {
            trace.push(TraceFrame::capture(mixture, grid, frame));
        }
    }
}

#[cfg(test)]
impl<S: MixSource> LiveStemReader<S> {
    /// Starts recording a [`TraceFrame`] per produced frame.
    pub(crate) fn start_trace(&mut self) {
        self.tally.trace = Some(Vec::new());
    }

    pub(crate) fn take_trace(&mut self) -> Vec<TraceFrame> {
        self.tally.trace.take().unwrap_or_default()
    }
}
