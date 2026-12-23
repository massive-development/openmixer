//! The latest encoded frame and its fan-out to the video stream clients.

use crate::fanout::{Listeners, Page};
use om_core::sync::LockExt;
use std::sync::mpsc::Receiver;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Short, so a slow client sees a recent picture rather than a backlog.
const QUEUE_FRAMES: usize = 2;
/// A one-shot request keeps the pump at full rate this long.
const DEMAND_LASTS: Duration = Duration::from_secs(2);

#[derive(Default)]
struct Inner {
    listeners: Listeners,
    latest: Option<Page>,
    asked: Option<Instant>,
    closed: bool,
}

#[derive(Default)]
pub(crate) struct VideoHub {
    inner: Mutex<Inner>,
}

impl VideoHub {
    /// Starts with the latest frame. After [`Self::close`] the receiver is already disconnected.
    pub fn subscribe(&self) -> (u64, Receiver<Page>) {
        let inner = &mut *self.inner.lock_unpoisoned();
        let open = !inner.closed;
        inner
            .listeners
            .add(QUEUE_FRAMES, inner.latest.as_ref(), open)
    }

    pub fn unsubscribe(&self, id: u64) {
        self.inner.lock_unpoisoned().listeners.remove(id);
    }

    pub fn publish(&self, frame: Page) {
        let mut inner = self.inner.lock_unpoisoned();
        inner.listeners.send(&frame, "video");
        inner.latest = Some(frame);
    }

    pub fn latest(&self) -> Option<Page> {
        self.inner.lock_unpoisoned().latest.clone()
    }

    /// As [`Self::latest`], and notes that somebody is polling.
    pub fn request(&self) -> Option<Page> {
        let mut inner = self.inner.lock_unpoisoned();
        inner.asked = Some(Instant::now());
        inner.latest.clone()
    }

    pub fn watched(&self) -> bool {
        let inner = self.inner.lock_unpoisoned();
        !inner.listeners.is_empty() || inner.asked.is_some_and(|at| at.elapsed() < DEMAND_LASTS)
    }

    /// Video went away: the old picture must not be served again.
    pub fn forget(&self) {
        self.inner.lock_unpoisoned().latest = None;
    }

    /// Ends every stream for good (the server is stopping).
    pub fn close(&self) {
        let mut inner = self.inner.lock_unpoisoned();
        inner.closed = true;
        inner.listeners.clear();
        inner.latest = None;
    }

    pub fn drops(&self) -> u64 {
        self.inner.lock_unpoisoned().listeners.drops()
    }

    /// Frames lost by each current client.
    pub fn listener_drops(&self) -> Vec<u64> {
        self.inner.lock_unpoisoned().listeners.drops_each()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn frame(n: u8) -> Page {
        Arc::from([n].as_slice())
    }

    #[test]
    fn a_full_queue_skips_frames_and_counts_them() {
        let hub = VideoHub::default();
        let (_, stalled) = hub.subscribe();
        for n in 0..5 {
            hub.publish(frame(n));
        }
        assert_eq!((hub.drops(), hub.listener_drops()), (3, vec![3]));
        assert_eq!(stalled.try_iter().map(|f| f[0]).collect::<Vec<_>>(), [0, 1]);
        assert_eq!(hub.latest().map(|f| f[0]), Some(4));
    }

    #[test]
    fn a_joiner_starts_with_the_latest_frame_until_it_is_forgotten() {
        let hub = VideoHub::default();
        assert!(!hub.watched());
        hub.publish(frame(1));
        let (id, rx) = hub.subscribe();
        assert!(hub.watched());
        assert_eq!(rx.try_recv().map(|f| f[0]).ok(), Some(1));
        hub.unsubscribe(id);
        assert!(!hub.watched());
        hub.forget();
        assert_eq!(hub.request(), None);
        assert!(hub.watched(), "a poll counts as demand");
        hub.close();
        assert!(hub.subscribe().1.recv().is_err());
    }
}
