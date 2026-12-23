//! Fan-out of encoded Ogg pages to the audio listeners, each with its own bounded queue.

use crate::fanout::{Listeners, Page};
use om_core::sync::LockExt;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};

/// About five seconds of 20 ms pages.
const QUEUE_PAGES: usize = 256;

#[derive(Default)]
struct Inner {
    listeners: Listeners,
    /// The OpusHead and OpusTags pages of the running stream; a late joiner needs them first.
    headers: Option<Page>,
    /// Number of the stream whose pages are accepted.
    epoch: u64,
    closed: bool,
}

impl Inner {
    fn forget_stream(&mut self) {
        self.headers = None;
        self.epoch += 1;
    }
}

#[derive(Default)]
pub(crate) struct Hub {
    inner: Mutex<Inner>,
}

impl Hub {
    /// After [`Self::close`] the receiver is already disconnected.
    pub fn subscribe(&self) -> (u64, Receiver<Page>) {
        let inner = &mut *self.inner.lock_unpoisoned();
        let open = !inner.closed;
        inner
            .listeners
            .add(QUEUE_PAGES, inner.headers.as_ref(), open)
    }

    pub fn unsubscribe(&self, id: u64) {
        self.inner.lock_unpoisoned().listeners.remove(id);
    }

    /// The stream number a new encoder publishes under.
    pub fn epoch(&self) -> u64 {
        self.inner.lock_unpoisoned().epoch
    }

    /// The first page of a stream is the headers. A full queue loses the new page.
    pub fn publish(&self, epoch: u64, page: Page) {
        let mut inner = self.inner.lock_unpoisoned();
        // A retired writer still writes its last page when dropped.
        if epoch != inner.epoch {
            return;
        }
        if inner.headers.is_none() {
            inner.headers = Some(Arc::clone(&page));
        }
        inner.listeners.send(&page, "audio");
    }

    /// Forgets the stream when nobody listens; returns whether it did.
    pub fn retire_if_idle(&self) -> bool {
        let mut inner = self.inner.lock_unpoisoned();
        let idle = inner.listeners.is_empty();
        if idle {
            inner.forget_stream();
        }
        idle
    }

    /// Ends every listener's stream (the encoder failed).
    pub fn evict(&self) {
        let mut inner = self.inner.lock_unpoisoned();
        inner.listeners.clear();
        inner.forget_stream();
    }

    /// Ends every stream for good (the server is stopping).
    pub fn close(&self) {
        self.inner.lock_unpoisoned().closed = true;
        self.evict();
    }

    pub fn drops(&self) -> u64 {
        self.inner.lock_unpoisoned().listeners.drops()
    }

    /// Pages lost by each current listener.
    pub fn listener_drops(&self) -> Vec<u64> {
        self.inner.lock_unpoisoned().listeners.drops_each()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(n: u8) -> Page {
        Arc::from([n].as_slice())
    }

    #[test]
    fn a_late_listener_gets_the_headers_first() {
        let hub = Hub::default();
        let (_, first) = hub.subscribe();
        hub.publish(hub.epoch(), page(0));
        hub.publish(hub.epoch(), page(1));
        let (_, late) = hub.subscribe();
        hub.publish(hub.epoch(), page(2));
        let got = |rx: &Receiver<Page>| rx.try_iter().map(|p| p[0]).collect::<Vec<_>>();
        assert_eq!(got(&first), [0, 1, 2]);
        assert_eq!(got(&late), [0, 2]);
    }

    #[test]
    fn a_full_queue_drops_and_counts_per_listener() {
        let hub = Hub::default();
        let (_, _stalled) = hub.subscribe();
        for _ in 0..QUEUE_PAGES + 3 {
            hub.publish(hub.epoch(), page(0));
        }
        assert_eq!(hub.drops(), 3);
        assert_eq!(hub.listener_drops(), [3]);
    }

    #[test]
    fn a_retired_stream_cannot_reach_the_next_one() {
        let hub = Hub::default();
        let old = hub.epoch();
        assert!(hub.retire_if_idle());
        hub.publish(old, page(9));
        let (_, rx) = hub.subscribe();
        hub.publish(hub.epoch(), page(0));
        assert_eq!(rx.try_iter().map(|p| p[0]).collect::<Vec<_>>(), [0]);
    }

    #[test]
    fn retiring_and_closing() {
        let hub = Hub::default();
        let (id, rx) = hub.subscribe();
        assert!(!hub.retire_if_idle());
        hub.unsubscribe(id);
        assert!(hub.retire_if_idle());
        assert!(rx.recv().is_err());
        hub.close();
        assert!(hub.subscribe().1.recv().is_err());
    }
}
