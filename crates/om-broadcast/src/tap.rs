//! The audio half: copies the master output into the ring. Audio thread only, except `prepare`.

use crate::status::Shared;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;

/// Audio half of a broadcaster. Feed it the final master output.
pub struct BroadcastTap {
    pub(crate) shared: Arc<Shared>,
    pub(crate) tx: rtrb::Producer<f32>,
}

impl BroadcastTap {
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

    #[test]
    fn a_full_ring_drops_and_counts_whole_frames() {
        let shared = Arc::new(Shared::default());
        let (tx, mut rx) = rtrb::RingBuffer::new(8);
        let mut tap = BroadcastTap {
            shared: Arc::clone(&shared),
            tx,
        };
        tap.process(&[1.0; 3], &[2.0; 3]);
        assert_eq!(rx.slots(), 0, "off means nothing is queued");

        shared.enabled.store(true, Relaxed);
        tap.process(&[1.0; 3], &[2.0; 3]);
        tap.process(&[3.0; 3], &[4.0; 3]);
        tap.process(&[5.0; 3], &[6.0; 3]);
        assert_eq!(shared.dropped.load(Relaxed), 5);
        let queued: Vec<f32> = std::iter::from_fn(|| rx.pop().ok()).collect();
        assert_eq!(queued, [1.0, 2.0, 1.0, 2.0, 1.0, 2.0, 3.0, 4.0]);
    }
}
