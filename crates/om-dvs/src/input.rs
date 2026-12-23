//! Real-time hand-off of the phono input from the audio thread to the decoder.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::Arc;

/// Ring size in samples: one second of stereo at 96 kHz.
pub const INPUT_RING_SAMPLES: usize = 96_000 * 2;

/// Namespace for [`DvsInput::create`].
pub struct DvsInput;

impl DvsInput {
    /// Allocates the ring; call off the audio thread.
    pub fn create() -> (DvsInputTap, DvsInputConsumer) {
        let (tx, rx) = rtrb::RingBuffer::new(INPUT_RING_SAMPLES);
        let dropped = Arc::new(AtomicU64::new(0));
        (
            DvsInputTap {
                tx,
                dropped: Arc::clone(&dropped),
            },
            DvsInputConsumer { rx, dropped },
        )
    }
}

/// Audio-thread half.
pub struct DvsInputTap {
    tx: rtrb::Producer<f32>,
    dropped: Arc<AtomicU64>,
}

impl DvsInputTap {
    /// Audio thread. Queues whole interleaved stereo frames; never blocks or allocates.
    pub fn push(&mut self, interleaved: &[f32]) {
        let offered = interleaved.len() & !1;
        let take = offered.min(self.tx.slots()) & !1;
        if take > 0 {
            if let Ok(chunk) = self.tx.write_chunk_uninit(take) {
                chunk.fill_from_iter(interleaved.iter().copied());
            }
        }
        if take < offered {
            self.dropped
                .fetch_add(((offered - take) / 2) as u64, Relaxed);
        }
    }
}

/// Consumer half, owned by the thread that decodes.
pub struct DvsInputConsumer {
    rx: rtrb::Consumer<f32>,
    dropped: Arc<AtomicU64>,
}

impl DvsInputConsumer {
    /// Moves queued whole frames into `out`, returning the number of samples written.
    pub fn drain_into(&mut self, out: &mut [f32]) -> usize {
        let take = self.rx.slots().min(out.len()) & !1;
        let Ok(chunk) = self.rx.read_chunk(take) else {
            return 0;
        };
        let (first, second) = chunk.as_slices();
        out[..first.len()].copy_from_slice(first);
        out[first.len()..take].copy_from_slice(second);
        chunk.commit_all();
        take
    }

    /// Total frames lost because the ring was full.
    pub fn dropped_frames(&self) -> u64 {
        self.dropped.load(Relaxed)
    }
}
