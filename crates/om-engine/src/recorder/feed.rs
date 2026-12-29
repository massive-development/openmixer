//! The ring between the tap and the writer. Sample rate changes travel beside it as marks that name
//! the exact stream position where the new rate begins.

/// Every sample from stream position `at` on was rendered at `rate`.
#[derive(Clone, Copy)]
struct RateMark {
    at: u64,
    rate: u32,
}

/// One mark per recording and per rate change waits here, so this is far more than enough.
const MARKS: usize = 32;

/// Audio side.
pub(super) struct FeedTx {
    samples: rtrb::Producer<f32>,
    marks: rtrb::Producer<RateMark>,
    /// Samples pushed since the ring was made: the positions the marks refer to.
    pushed: u64,
    /// The recording and rate the writer was last told about.
    marked: (u64, u32),
}

/// Writer side.
pub(super) struct FeedRx {
    samples: rtrb::Consumer<f32>,
    marks: rtrb::Consumer<RateMark>,
    /// Samples taken since the ring was made.
    read: u64,
}

/// A ring of `samples` interleaved samples.
pub(super) fn feed(samples: usize) -> (FeedTx, FeedRx) {
    let (tx, rx) = rtrb::RingBuffer::new(samples);
    let (mark_tx, mark_rx) = rtrb::RingBuffer::new(MARKS);
    (
        FeedTx {
            samples: tx,
            marks: mark_tx,
            pushed: 0,
            marked: (0, 0),
        },
        FeedRx {
            samples: rx,
            marks: mark_rx,
            read: 0,
        },
    )
}

impl FeedTx {
    /// Queues a block of `recording` and returns the frames that did not fit. Audio thread.
    pub(super) fn push(&mut self, recording: u64, rate: u32, left: &[f32], right: &[f32]) -> usize {
        let frames = left.len().min(right.len());
        // Without its mark a block could land in a part with the wrong rate, so it is dropped.
        if !self.mark(recording, rate) {
            return frames;
        }
        let take = (frames * 2).min(self.samples.slots()) & !1;
        if take > 0 {
            if let Ok(chunk) = self.samples.write_chunk_uninit(take) {
                let it = left.iter().zip(right).flat_map(|(l, r)| [*l, *r]);
                self.pushed += chunk.fill_from_iter(it) as u64;
            }
        }
        frames - take / 2
    }

    /// Announces the rate ahead of the first samples that have it.
    fn mark(&mut self, recording: u64, rate: u32) -> bool {
        if self.marked == (recording, rate) {
            return true;
        }
        let at = self.pushed;
        let sent = self.marks.push(RateMark { at, rate }).is_ok();
        if sent {
            self.marked = (recording, rate);
        }
        sent
    }

    #[cfg(test)]
    pub(super) fn free_samples(&self) -> usize {
        self.samples.slots()
    }
}

impl FeedRx {
    /// Drops everything queued: it belongs to an earlier recording.
    pub(super) fn discard(&mut self) {
        let stale = self.samples.slots();
        if let Ok(chunk) = self.samples.read_chunk(stale) {
            chunk.commit_all();
            self.read += stale as u64;
        }
        while self.marks.pop().is_ok() {}
    }

    /// Appends up to `max` samples that share one rate to `out`. Returns the rate when a mark is
    /// due at the first of them.
    pub(super) fn read(&mut self, out: &mut Vec<f32>, max: usize) -> Option<u32> {
        // Count samples before looking at marks: a mark is pushed before the samples it covers.
        let queued = self.samples.slots() & !1;
        if queued == 0 {
            return None;
        }
        let rate = self.due_rate();
        let take = queued.min(max).min(self.until_next_mark());
        if let Ok(chunk) = self.samples.read_chunk(take) {
            let (a, b) = chunk.as_slices();
            out.extend_from_slice(a);
            out.extend_from_slice(b);
            chunk.commit_all();
            self.read += take as u64;
        }
        rate
    }

    fn due_rate(&mut self) -> Option<u32> {
        let mut due = None;
        while self.marks.peek().is_ok_and(|m| m.at <= self.read) {
            due = self.marks.pop().ok().map(|m| m.rate);
        }
        due
    }

    fn until_next_mark(&self) -> usize {
        self.marks.peek().map_or(usize::MAX, |m| {
            usize::try_from(m.at - self.read).unwrap_or(usize::MAX)
        })
    }
}
