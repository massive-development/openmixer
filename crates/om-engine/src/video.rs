//! The engine's half of video mixing: only the status readers see. Rendering lives in the app's
//! video service, off the audio thread; the engine copies these atomics into its snapshot.
//!
//! Threads: atomics only, written by the video worker and read by the control side. The audio
//! thread never touches them.

use om_core::VideoSnapshot;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

#[derive(Debug, Default)]
pub struct VideoLink {
    enabled: AtomicBool,
    frames: AtomicU64,
    ready_a: AtomicBool,
    ready_b: AtomicBool,
    ready_c: AtomicBool,
    ready_d: AtomicBool,
}

impl VideoLink {
    /// Stores what the video service last did; readers get it in the engine snapshot.
    pub fn publish(&self, status: VideoSnapshot) {
        self.enabled.store(status.enabled, Relaxed);
        self.frames.store(status.frames, Relaxed);
        self.ready_a.store(status.ready_a, Relaxed);
        self.ready_b.store(status.ready_b, Relaxed);
        self.ready_c.store(status.ready_c, Relaxed);
        self.ready_d.store(status.ready_d, Relaxed);
    }

    pub fn status(&self) -> VideoSnapshot {
        VideoSnapshot {
            enabled: self.enabled.load(Relaxed),
            frames: self.frames.load(Relaxed),
            ready_a: self.ready_a.load(Relaxed),
            ready_b: self.ready_b.load(Relaxed),
            ready_c: self.ready_c.load(Relaxed),
            ready_d: self.ready_d.load(Relaxed),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn published_status_is_read_back() {
        let link = VideoLink::default();
        assert_eq!(link.status(), VideoSnapshot::default());
        let status = VideoSnapshot {
            enabled: true,
            frames: 7,
            ready_a: false,
            ready_b: true,
            ready_c: true,
            ready_d: false,
        };
        link.publish(status);
        assert_eq!(link.status(), status);
    }
}
