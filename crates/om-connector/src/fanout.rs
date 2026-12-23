//! Bounded per-client queues shared by the audio and video hubs. A full queue loses the new item.

use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TrySendError};
use std::sync::Arc;

/// One warning per this many lost items, so a stalled client cannot flood the log.
const WARN_EVERY: u64 = 250;

/// One encoded Ogg page or video frame, shared between clients.
pub(crate) type Page = Arc<[u8]>;

struct Listener {
    id: u64,
    tx: SyncSender<Page>,
    drops: u64,
}

#[derive(Default)]
pub(crate) struct Listeners {
    list: Vec<Listener>,
    next_id: u64,
    drops: u64,
}

impl Listeners {
    /// `first` is queued ahead of anything sent later. When `open` is false the receiver is
    /// already disconnected.
    pub fn add(
        &mut self,
        capacity: usize,
        first: Option<&Page>,
        open: bool,
    ) -> (u64, Receiver<Page>) {
        let (tx, rx) = sync_channel(capacity);
        let id = self.next_id;
        self.next_id += 1;
        if open {
            if let Some(first) = first {
                // The queue is new, so this cannot be full.
                let _ = tx.try_send(Arc::clone(first));
            }
            self.list.push(Listener { id, tx, drops: 0 });
        }
        (id, rx)
    }

    pub fn remove(&mut self, id: u64) {
        self.list.retain(|l| l.id != id);
    }

    /// `kind` names the stream in the slow-client warning.
    pub fn send(&mut self, page: &Page, kind: &str) {
        for listener in &mut self.list {
            if let Err(TrySendError::Full(_)) = listener.tx.try_send(Arc::clone(page)) {
                listener.drops += 1;
                self.drops += 1;
                if listener.drops % WARN_EVERY == 1 {
                    let (listener, lost) = (listener.id, listener.drops);
                    tracing::warn!(listener, lost, kind, "slow connector client, data dropped");
                }
            }
        }
    }

    /// Ends every listener's stream.
    pub fn clear(&mut self) {
        self.list.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// Items lost since the start, departed listeners included.
    pub fn drops(&self) -> u64 {
        self.drops
    }

    /// Items lost by each current listener.
    pub fn drops_each(&self) -> Vec<u64> {
        self.list.iter().map(|l| l.drops).collect()
    }
}
