//! The audio half: copies the master output into the ring. Audio thread only, except `prepare`.

use om_core::atomic::AtomicF64;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{Arc, Mutex};

/// Ring size in samples: two seconds of stereo at 96 kHz.
const RING_SAMPLES: usize = 2 * 96_000 * 2;
const RATES: std::ops::RangeInclusive<f64> = 8_000.0..=384_000.0;

#[derive(Default)]
pub(crate) struct TapShared {
    pub enabled: AtomicBool,
    pub rate: AtomicF64,
    /// Frames that did not fit in the ring.
    pub dropped: AtomicU64,
    /// A running server owns the consumer.
    pub claimed: AtomicBool,
}

/// The reading end of a tap, handed to [`crate::ConnectorServer::start`]. Cloneable so a stopped
/// server can be started again; only one server at a time may use it.
#[derive(Clone)]
pub struct AudioFeed {
    pub(crate) shared: Arc<TapShared>,
    pub(crate) rx: Arc<Mutex<rtrb::Consumer<f32>>>,
}

impl AudioFeed {
    /// The tap has been told a usable sample rate.
    pub(crate) fn ready(&self) -> bool {
        RATES.contains(&self.shared.rate.load())
    }
}

/// Audio half of the connector. Feed it the final master output.
pub struct ConnectorTap {
    shared: Arc<TapShared>,
    tx: rtrb::Producer<f32>,
}

impl ConnectorTap {
    pub fn channel() -> (Self, AudioFeed) {
        Self::with_capacity(RING_SAMPLES)
    }

    fn with_capacity(samples: usize) -> (Self, AudioFeed) {
        let shared = Arc::new(TapShared::default());
        let (tx, rx) = rtrb::RingBuffer::new(samples);
        let feed = AudioFeed {
            shared: Arc::clone(&shared),
            rx: Arc::new(Mutex::new(rx)),
        };
        (Self { shared, tx }, feed)
    }

    /// Records the sample rate of the master output. Control/prepare time.
    pub fn prepare(&mut self, sample_rate: f64) {
        self.shared.rate.store(sample_rate);
    }

    /// Audio thread. `left` and `right` have equal length. Never blocks or allocates.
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

#[cfg(test)]
mod tests {
    use super::*;
    use om_core::sync::LockExt;

    #[test]
    fn a_full_ring_drops_and_counts_whole_frames() {
        let (mut tap, feed) = ConnectorTap::with_capacity(8);
        let mut rx = feed.rx.lock_unpoisoned();
        tap.process(&[1.0; 3], &[2.0; 3]);
        assert_eq!(rx.slots(), 0, "off means nothing is queued");

        feed.shared.enabled.store(true, Relaxed);
        tap.process(&[1.0; 3], &[2.0; 3]);
        tap.process(&[3.0; 3], &[4.0; 3]);
        tap.process(&[5.0; 3], &[6.0; 3]);
        assert_eq!(feed.shared.dropped.load(Relaxed), 5);
        let queued: Vec<f32> = std::iter::from_fn(|| rx.pop().ok()).collect();
        assert_eq!(queued, [1.0, 2.0, 1.0, 2.0, 1.0, 2.0, 3.0, 4.0]);
    }
}
