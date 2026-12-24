//! The audio half: copies the master output into a ring. Audio thread only, except `prepare`.

use std::sync::atomic::Ordering::Relaxed;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{Arc, Mutex, PoisonError};

/// Ring size in samples: two seconds of stereo at 96 kHz.
const RING_SAMPLES: usize = 2 * 96_000 * 2;
const RATES: std::ops::RangeInclusive<f64> = 8_000.0..=384_000.0;

#[derive(Default)]
struct Shared {
    enabled: AtomicBool,
    /// The sample rate as `f64` bits; zero until prepared.
    rate: AtomicU64,
    /// Frames that did not fit in the ring.
    dropped: AtomicU64,
}

/// Audio half of the lighting feed. Feed it the final master output.
pub struct LightingTap {
    shared: Arc<Shared>,
    tx: rtrb::Producer<f32>,
}

/// The reading end of a tap. Cloneable, so a stopped worker can be started again.
#[derive(Clone)]
pub struct LightingFeed {
    shared: Arc<Shared>,
    rx: Arc<Mutex<rtrb::Consumer<f32>>>,
}

impl LightingTap {
    /// A tap and its feed, switched off.
    pub fn channel() -> (Self, LightingFeed) {
        Self::with_capacity(RING_SAMPLES)
    }

    fn with_capacity(samples: usize) -> (Self, LightingFeed) {
        let shared = Arc::new(Shared::default());
        let (tx, rx) = rtrb::RingBuffer::new(samples);
        let feed = LightingFeed {
            shared: Arc::clone(&shared),
            rx: Arc::new(Mutex::new(rx)),
        };
        (Self { shared, tx }, feed)
    }

    /// Records the sample rate of the master output. Control/prepare time.
    pub fn prepare(&mut self, sample_rate: f64) {
        self.shared.rate.store(sample_rate.to_bits(), Relaxed);
    }

    /// Audio thread. Copies the shorter of the two channel lengths. Never blocks or allocates.
    pub fn process(&mut self, left: &[f32], right: &[f32]) {
        if !self.shared.enabled.load(Relaxed) {
            return;
        }
        let frames = left.len().min(right.len());
        // Whole frames only, so a full ring can never swap the channels.
        let take = (frames * 2).min(self.tx.slots()) & !1;
        if take > 0 {
            if let Ok(chunk) = self.tx.write_chunk_uninit(take) {
                chunk.fill_from_iter(left.iter().zip(right).flat_map(|(l, r)| [*l, *r]));
            }
        }
        let lost = (frames - take / 2) as u64;
        if lost > 0 {
            self.shared.dropped.fetch_add(lost, Relaxed);
        }
    }
}

impl LightingFeed {
    pub fn set_enabled(&self, on: bool) {
        self.shared.enabled.store(on, Relaxed);
    }

    pub fn is_enabled(&self) -> bool {
        self.shared.enabled.load(Relaxed)
    }

    /// The prepared sample rate, or `None` while unprepared or out of range.
    pub fn sample_rate(&self) -> Option<f64> {
        let rate = f64::from_bits(self.shared.rate.load(Relaxed));
        RATES.contains(&rate).then_some(rate)
    }

    /// Frames lost because the reader fell behind.
    pub fn dropped_frames(&self) -> u64 {
        self.shared.dropped.load(Relaxed)
    }

    /// Drains the queued interleaved stereo samples into `out`, replacing its contents.
    pub fn drain_into(&self, out: &mut Vec<f32>) {
        out.clear();
        // The consumer stays usable after a panic elsewhere: it holds no invariants of its own.
        let mut rx = self.rx.lock().unwrap_or_else(PoisonError::into_inner);
        let take = rx.slots() & !1;
        if let Ok(chunk) = rx.read_chunk(take) {
            let (head, tail) = chunk.as_slices();
            out.extend_from_slice(head);
            out.extend_from_slice(tail);
            chunk.commit_all();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drained(feed: &LightingFeed) -> Vec<f32> {
        let mut out = vec![9.0];
        feed.drain_into(&mut out);
        out
    }

    #[test]
    fn a_disabled_tap_queues_nothing() {
        let (mut tap, feed) = LightingTap::with_capacity(8);
        assert!(!feed.is_enabled());
        tap.process(&[1.0; 3], &[2.0; 3]);
        assert!(drained(&feed).is_empty());
        assert_eq!(feed.dropped_frames(), 0);
    }

    #[test]
    fn samples_are_interleaved_left_then_right() {
        let (mut tap, feed) = LightingTap::with_capacity(16);
        feed.set_enabled(true);
        tap.process(&[1.0, 3.0], &[2.0, 4.0, 6.0]);
        assert_eq!(drained(&feed), [1.0, 2.0, 3.0, 4.0]);
        assert!(drained(&feed).is_empty());
    }

    #[test]
    fn a_full_ring_drops_and_counts_whole_frames() {
        let (mut tap, feed) = LightingTap::with_capacity(8);
        feed.set_enabled(true);
        tap.process(&[1.0; 3], &[2.0; 3]);
        tap.process(&[3.0; 3], &[4.0; 3]);
        tap.process(&[5.0; 3], &[6.0; 3]);
        assert_eq!(feed.dropped_frames(), 5);
        assert_eq!(drained(&feed), [1.0, 2.0, 1.0, 2.0, 1.0, 2.0, 3.0, 4.0]);
        // Reading frees the ring, including across its wrap point.
        tap.process(&[7.0; 3], &[8.0; 3]);
        assert_eq!(drained(&feed), [7.0, 8.0, 7.0, 8.0, 7.0, 8.0]);
    }

    #[test]
    fn only_a_usable_prepared_rate_is_reported() {
        let (mut tap, feed) = LightingTap::channel();
        assert_eq!(feed.sample_rate(), None);
        for bad in [0.0, 7_999.0, 500_000.0, f64::NAN] {
            tap.prepare(bad);
            assert_eq!(feed.sample_rate(), None, "{bad}");
        }
        tap.prepare(48_000.0);
        assert_eq!(feed.clone().sample_rate(), Some(48_000.0));
    }
}
