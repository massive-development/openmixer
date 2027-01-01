//! The decoder worker: owns the file reader and the producer half of the frame ring. It services
//! seek and ring-reposition requests from the audio thread's handshake and keeps the ring topped
//! up in chunks. Never runs on the audio thread.
//!
//! With live stems the decoder also tells the separation worker where it reads (the ring's read
//! head, never a loop prefetch read) and which frames an active loop plays from its prefetch slot,
//! caps the ring lead while stems are pending, and refills a loop prefetch slot holding fallback
//! audio once separated audio covers it.

mod live;

use super::live_stems::LiveStemReader;
use super::shared::Shared;
use super::source::SourceReader;
use super::stem_window::{Direction, Region};
use super::stems::StemSource;
use live::PrefetchWatch;
use om_core::sync::LockExt;
use om_core::DeckFault;
use om_dsp::STEM_FRAME_FLOATS;
use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};
use std::sync::Arc;
use std::time::Duration;

/// Frames decoded per ring write.
pub(super) const CHUNK_FRAMES: usize = 2048;
/// Frames in the first chunk after a reposition: audio reaches the ring sooner, then chunks grow.
const FIRST_CHUNK_FRAMES: usize = 256;
/// A read that fails this close to the end (half a second at 44.1 kHz) counts as the end.
const END_SLACK_FRAMES: i64 = 22_050;
const IDLE_SLEEP: Duration = Duration::from_millis(3);
/// Poll interval while a seek or drain handshake is waiting on the other side.
const HANDSHAKE_SLEEP: Duration = Duration::from_micros(200);

pub(super) struct DecoderWorker {
    shared: Arc<Shared>,
    ring: rtrb::Producer<f32>,
    /// The main file: metadata, length, and the frames in plain mode.
    reader: Option<SourceReader>,
    /// Stem files or a live separation, read instead of `reader` while present.
    stems: Option<StemSource>,
    /// Floats per ring frame: 2 in plain mode, 8 in stem mode.
    stride: usize,
    /// Epoch a hand-over must be acknowledged at before anything is produced from its sources.
    hold_epoch: Option<u32>,
    read_pos: i64,
    local_ack: u32,
    local_seq: u32,
    local_ring_req: u32,
    local_written: u64,
    /// Set by a reposition; the next chunk is short so the first audio arrives sooner.
    first_chunk: bool,
    reader_load_id: u32,
    /// Loop start the prefetch slot currently holds, or -1.
    prefetched_start: i64,
    /// Live mode: whether the prefetch slot holds fallback frames worth replacing.
    prefetch_watch: PrefetchWatch,
    /// Live mode: the rate last published to the window.
    published_rate: f64,
    /// Live mode: the loop hold last published to the window; `None` until published.
    published_hold: Option<Option<(i64, i64)>>,
    /// Live mode: the last ring chunk was separated audio only, so the reader will go on
    /// separating while the window covers the frames ahead.
    ring_separated: bool,
    chunk: Vec<[f32; 2]>,
    stem_chunk: Vec<[f32; STEM_FRAME_FLOATS]>,
    /// Test-only hook run on the decoder thread before each chunk. A panic in it takes the same
    /// fault path as a decode failure, which is what the fault test exercises.
    #[cfg(test)]
    pub(super) before_chunk: Option<Box<dyn FnMut() + Send>>,
}

impl DecoderWorker {
    pub(super) fn new(shared: Arc<Shared>, ring: rtrb::Producer<f32>) -> Self {
        Self {
            shared,
            ring,
            reader: None,
            stems: None,
            stride: 2,
            hold_epoch: None,
            read_pos: 0,
            local_ack: 0,
            local_seq: 0,
            local_ring_req: 0,
            local_written: 0,
            first_chunk: false,
            reader_load_id: 0,
            prefetched_start: -1,
            prefetch_watch: PrefetchWatch::default(),
            published_rate: f64::NAN,
            published_hold: None,
            ring_separated: false,
            chunk: vec![[0.0; 2]; CHUNK_FRAMES],
            stem_chunk: vec![[0.0; STEM_FRAME_FLOATS]; CHUNK_FRAMES],
            #[cfg(test)]
            before_chunk: None,
        }
    }

    /// After a panic: forgets the track and everything built from it, so the thread can serve
    /// the next load. The ring and the handshake counters carry on.
    pub(super) fn recover(&mut self) {
        self.reader = None;
        self.stems = None;
        self.stride = 2;
        self.hold_epoch = None;
        self.prefetched_start = -1;
        self.prefetch_watch.clear();
        self.published_rate = f64::NAN;
        self.published_hold = None;
        self.shared.prefetch.withdraw();
        self.shared.live.begin(None);
    }

    pub(super) fn run(&mut self) {
        while !self.shared.stop.load(Acquire) {
            // Epoch first, reader second: a reader is published before the epoch bump naming it.
            let epoch = self.shared.request_epoch.load(Acquire);
            self.take_pending_reader();
            if epoch != self.local_ack {
                self.sync_to(epoch);
            } else {
                self.service_ring_request();
            }
            self.publish_rate();
            self.service_prefetch();
            self.publish_loop_hold();

            if self.can_produce() {
                self.produce_chunk();
            } else if self.handshake_pending() {
                std::thread::sleep(HANDSHAKE_SLEEP);
            } else {
                std::thread::sleep(IDLE_SLEEP);
            }
        }
    }

    /// A seek, ring request or drain is in flight, so the next step is due within a block or two.
    fn handshake_pending(&self) -> bool {
        self.reader.is_some()
            && (self.local_ack != self.shared.request_epoch.load(Acquire)
                || self.local_ring_req != self.shared.ring_req_epoch.load(Acquire)
                || self.local_seq != self.shared.drained_seq.load(Acquire))
    }

    fn take_pending_reader(&mut self) {
        let mut pending = self.shared.pending.lock_unpoisoned();
        // A new track, or new stems after a failed read, starts without the old fault.
        if pending.has || (pending.has_stems && self.shared.fault() == Some(DeckFault::Read)) {
            self.shared.set_fault(None);
        }
        let changed = pending.has || pending.has_stems;
        if pending.has {
            self.reader = pending.reader.take();
            self.reader_load_id = pending.load_id;
            pending.has = false;
        }
        if pending.has_stems {
            if let Some(live) = self.live() {
                // This reader's loop no longer plays from its window.
                live.window().publish_hold(None);
            }
            self.stems = pending.stems.take();
            self.stride = if self.stems.is_some() {
                STEM_FRAME_FLOATS
            } else {
                2
            };
            pending.has_stems = false;
        }
        if changed {
            self.reader_load_id = pending.load_id;
            self.hold_epoch = Some(pending.min_epoch);
            self.shared.prefetch.withdraw();
            self.prefetched_start = -1;
            self.prefetch_watch.clear();
            self.published_rate = f64::NAN;
            self.published_hold = None;
            let live_id = self.live().map(|_| self.reader_load_id);
            self.shared.live.begin(live_id);
        }
    }

    fn live(&self) -> Option<&LiveStemReader> {
        self.stems.as_ref().and_then(StemSource::live)
    }

    /// Live mode: keeps the window's rate current, so the worker predicts the playhead.
    fn publish_rate(&mut self) {
        let rate = self.shared.effective_rate();
        if rate == self.published_rate {
            return;
        }
        if let Some(live) = self.live() {
            live.window().set_rate(rate);
            self.published_rate = rate;
        }
    }

    /// Live mode: tells the worker which frames an active loop plays from its prefetch slot. The
    /// ring's read head (the want frame) sits past the slot then, so without this the worker
    /// would never separate the loop.
    fn publish_loop_hold(&mut self) {
        let Some(snap) = self.shared.loop_state.load() else {
            return;
        };
        let slot_end = snap.start.saturating_add(self.shared.prefetch.capacity());
        let hold = snap
            .active()
            .then(|| (snap.start, snap.end.min(slot_end).min(self.length())))
            .filter(|&(start, end)| end > start);
        if self.published_hold == Some(hold) {
            return;
        }
        if let Some(live) = self.live() {
            live.window().publish_hold(hold);
            self.published_hold = Some(hold);
        }
    }

    fn length(&self) -> i64 {
        self.reader.as_ref().map_or(0, |r| r.info().length_frames)
    }

    /// Publishes a repositioned read head. `ack_seq` is bumped last-but-one so the audio thread
    /// sees a consistent target when it observes the new sequence number.
    fn publish_ack(&mut self, target: i64) {
        let len = self.length();
        self.read_pos = target.clamp(0, len);
        self.shared.ack_target.store(self.read_pos, Relaxed);
        self.shared.ack_stride.store(self.stride as u32, Relaxed);
        self.shared
            .end_of_stream
            .store(self.reader.is_none() || self.read_pos >= len, Relaxed);
        self.local_seq = self.local_seq.wrapping_add(1);
        self.first_chunk = true;
        self.shared.ack_seq.store(self.local_seq, Release);
        self.ring_separated = false;
        if let Some(live) = self.live() {
            live.window()
                .publish_reposition(self.read_pos, Direction::Forward);
            self.shared.live.repositioned();
        }
    }

    fn sync_to(&mut self, epoch: u32) {
        let target = self.shared.seek_target.load(Relaxed);
        self.publish_ack(target);
        self.shared.ack_load_id.store(self.reader_load_id, Relaxed);
        self.local_ack = epoch;
        if self
            .hold_epoch
            .is_some_and(|h| epoch.wrapping_sub(h) < u32::MAX / 2)
        {
            self.hold_epoch = None;
        }
        // After ack_seq: the audio thread reads the epoch first.
        self.shared.ack_epoch.store(epoch, Release);
    }

    /// Fills a prefetch slot when the loop start changes. Loops that are not set, or are invalid,
    /// leave the slot alone.
    fn service_prefetch(&mut self) {
        if self.reader.is_none() {
            return;
        }
        let Some(loop_snap) = self.shared.loop_state.load() else {
            return;
        };
        if !loop_snap.valid() {
            return;
        }
        let refresh = loop_snap.start == self.prefetched_start && self.live_prefetch_due();
        if loop_snap.start != self.prefetched_start || refresh {
            self.fill_prefetch(loop_snap.start);
        }
    }

    /// Live mode: the slot holds fallback frames and the window now covers more of it.
    fn live_prefetch_due(&mut self) -> bool {
        let Some(stems) = self.stems.as_ref() else {
            return false;
        };
        stems
            .live()
            .is_some_and(|live| self.prefetch_watch.due(live.window()))
    }

    fn fill_prefetch(&mut self, start: i64) {
        let prefetch = &self.shared.prefetch;
        let index = prefetch.begin_fill();
        let len = (self.length() - start).clamp(0, prefetch.capacity());
        let seen = self
            .live()
            .map(|live| PrefetchWatch::snapshot(live.window(), start, start + len));
        let mut fallback = 0;
        let mut done = 0;
        let mut good = start + len;
        while done < len {
            let n = (len - done).min(CHUNK_FRAMES as i64) as usize;
            if let Some(stems) = self.stems.as_mut() {
                let got = stems.read_frames(start + done, &mut self.stem_chunk[..n]);
                good = good.min(if got < n {
                    start + done + got as i64
                } else {
                    good
                });
                if let StemSource::Live(live) = stems {
                    fallback += live.last_read().fallback_frames;
                }
                for (i, frame) in self.stem_chunk[..n].iter().enumerate() {
                    prefetch.write_frame(index, done as usize + i, frame);
                }
            } else {
                if let Some(reader) = self.reader.as_mut() {
                    let got = reader.read_stereo(start + done, &mut self.chunk[..n]);
                    good = good.min(if got < n {
                        start + done + got as i64
                    } else {
                        good
                    });
                }
                for (i, frame) in self.chunk[..n].iter().enumerate() {
                    prefetch.write_frame(index, done as usize + i, frame);
                }
            }
            done += n as i64;
        }
        if self.read_failed(good) {
            self.shared.set_fault(Some(DeckFault::Read));
        }
        let prefetch = &self.shared.prefetch;
        prefetch.set_meta(index, start, len, self.reader_load_id, self.stride);
        prefetch.publish(index);
        self.prefetched_start = start;
        match seen {
            Some(seen) => self
                .prefetch_watch
                .filled(start, start + len, seen, fallback),
            None => self.prefetch_watch.clear(),
        }
        self.record_live_stats();
    }

    fn record_live_stats(&self) {
        if let Some(live) = self.live() {
            self.shared.live.record_stats(&live.stats());
        }
    }

    fn service_ring_request(&mut self) {
        let req = self.shared.ring_req_epoch.load(Acquire);
        if req == self.local_ring_req || self.shared.drained_seq.load(Acquire) != self.local_seq {
            return;
        }
        self.local_ring_req = req;
        // A request whose base predates the latest control seek is stale and dropped.
        if self.shared.ring_req_base.load(Relaxed) == self.local_ack {
            let target = self.shared.ring_req_target.load(Relaxed);
            self.publish_ack(target);
        }
    }

    /// Produce only when the latest control seek or load is acknowledged. The epoch is re-read
    /// here: a reader can be taken in the same pass that the epoch naming it is bumped, and
    /// producing from that reader before its ack would hand the audio thread stale frames.
    fn can_produce(&self) -> bool {
        // The ring holds `capacity` floats. Plain mode keeps the depth the ring always had
        // (`capacity / 4` floats, two per frame); stem mode buffers the same number of frames
        // at eight floats each, so `capacity * stride / 8` floats in either mode.
        let capacity = self.ring.buffer().capacity();
        let free = self.ring.slots();
        let need = CHUNK_FRAMES * self.stride;
        self.reader.is_some()
            && self.hold_epoch.is_none()
            && self.local_ack == self.shared.request_epoch.load(Acquire)
            && self.shared.drained_seq.load(Acquire) == self.local_seq
            && self.read_pos < self.length()
            && free >= need
            && capacity - free + need <= capacity * self.stride / STEM_FRAME_FLOATS
            && self.live_budget().is_none_or(|budget| {
                let left = (self.length() - self.read_pos) as usize;
                budget >= live::MIN_LIVE_CHUNK.min(left)
            })
    }

    /// Live mode: the most frames the next chunk may add to the ring (the lead cap); `None`
    /// otherwise.
    fn live_budget(&self) -> Option<usize> {
        let live = self.live()?;
        let buffered = (self.ring.buffer().capacity() - self.ring.slots()) / self.stride;
        let lead = live::fallback_lead(self.shared.effective_rate()).saturating_sub(buffered);
        let in_body = matches!(
            live.window().grid().region_at(self.read_pos),
            Region::Body(_)
        );
        if !self.ring_separated && !in_body {
            // A stream in fallback stays there to the end of an overlap it entered without
            // stems (the region is frozen), so the window's horizon is not yet a promise.
            return Some(lead);
        }
        let room = live::separated_room(
            live.window(),
            self.read_pos,
            self.length(),
            live.crossfade_frames(),
        );
        Some(lead.max(room))
    }

    fn produce_chunk(&mut self) {
        #[cfg(test)]
        if let Some(hook) = self.before_chunk.as_mut() {
            hook();
        }
        let len = self.length();
        let chunk = if self.first_chunk {
            FIRST_CHUNK_FRAMES
        } else {
            CHUNK_FRAMES
        };
        self.first_chunk = false;
        let n = (len - self.read_pos).min(chunk as i64) as usize;
        let n = self.live_budget().map_or(n, |budget| n.min(budget));
        let (frames, written, failed) = if let Some(stems) = self.stems.as_mut() {
            let got = stems.read_frames(self.read_pos, &mut self.stem_chunk[..n]);
            if let StemSource::Live(live) = stems {
                let summary = live.last_read();
                self.ring_separated = n > 0 && summary.fallback_frames == 0;
                self.shared.live.record_ring(n, &summary);
                self.shared.live.record_stats(&live.stats());
            }
            let (written, _) = self
                .ring
                .push_partial_slice(self.stem_chunk[..n].as_flattened());
            let written = written.len();
            (n, written, self.read_failed(self.read_pos + got as i64))
        } else {
            let Some(reader) = self.reader.as_mut() else {
                return;
            };
            let got = reader.read_stereo(self.read_pos, &mut self.chunk[..n]);
            let failed = self.read_failed(self.read_pos + got as i64);
            // The silence after a failed read is not audio: play up to it and stop.
            let n = if failed { got } else { n };
            let (written, _) = self.ring.push_partial_slice(self.chunk[..n].as_flattened());
            (n, written.len(), failed)
        };
        self.local_written += written as u64;
        self.shared
            .written_samples
            .store(self.local_written, Relaxed);
        // Nothing past a failed read is produced until the deck moves.
        self.read_pos = if failed {
            len
        } else {
            self.read_pos + frames as i64
        };
        if failed {
            self.shared.set_fault(Some(DeckFault::Read));
        }
        if self.read_pos >= len {
            self.shared.end_of_stream.store(true, Release);
        }
        if let Some(live) = self.live() {
            // The ring's read head, so the worker keeps the segments the reader is using.
            live.window()
                .publish_want(self.read_pos, Direction::Forward);
        }
    }

    /// Takes the report of a read that failed, and says whether it cost audible audio: `reached`
    /// is where the good frames end. A damaged tail just before the end is not worth a fault.
    fn read_failed(&mut self, reached: i64) -> bool {
        let stems = self.stems.as_mut().is_some_and(StemSource::take_read_error);
        let main = self
            .reader
            .as_mut()
            .is_some_and(SourceReader::take_read_error);
        (stems || main) && reached < self.length() - END_SLACK_FRAMES
    }
}
