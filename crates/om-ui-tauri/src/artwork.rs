//! Cover art shared by the deck cards and the library table. The control thread owns the
//! [`ArtworkLoader`] worker (off the UI and audio threads, with its own LRU cache); commands and the
//! control loop meet in [`ArtworkStore`], which queues track ids, keeps the latest views and
//! numbers each result so the front end can ignore late answers. Nothing here reads the library on
//! the caller's thread.

use crate::lock;
use om_ui::artwork_binding::{ArtworkLoader, ArtworkView};
use serde::Serialize;
use std::collections::{HashSet, VecDeque};
use std::sync::Mutex;

/// How many covers stay readable by the commands; enough for the visible table window, its
/// overscan and the decks, with a bound on memory.
pub const STORED_ARTWORK: usize = 64;
/// How many track ids may wait for the artwork worker at once. Over the cap the oldest queued
/// request is dropped, so fast scrolling keeps the newest rows and the queue cannot grow wild.
pub const QUEUED_ARTWORK: usize = 64;

/// Event the control thread emits when a track's cover art is loaded (or found absent).
pub const ARTWORK_CHANGED_EVENT: &str = "artwork-changed";

/// Bytes before the image in an `artwork` answer:
/// generation (u64 LE), kind (u8: 0 none, 1 PNG, 2 JPEG), width (u32 LE), height (u32 LE).
pub const ARTWORK_HEADER_LEN: usize = 17;

/// Payload of the `artwork-changed` event: a result was stored for `track_id`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtworkChanged {
    pub track_id: i64,
    pub generation: u64,
}

struct Entry {
    generation: u64,
    view: ArtworkView,
}

#[derive(Default)]
struct Inner {
    /// Least recently used first.
    entries: VecDeque<(i64, Entry)>,
    /// Oldest queued request first; bounded by [`QUEUED_ARTWORK`].
    queued: VecDeque<i64>,
    pending: HashSet<i64>,
    next_generation: u64,
}

/// The shared cover-art state. Commands ask for a track before the control thread forwards it to
/// the worker; results are published by the control thread and announced with `artwork-changed`.
#[derive(Default)]
pub struct ArtworkStore {
    inner: Mutex<Inner>,
}

impl ArtworkStore {
    /// The cached answer `(generation, view)` for `track_id`; generation 0 means it is not loaded
    /// yet and a request has been queued. Never blocks on the library.
    pub fn request(&self, track_id: i64) -> (u64, ArtworkView) {
        let mut inner = lock(&self.inner);
        if let Some(at) = inner.entries.iter().position(|(id, _)| *id == track_id) {
            if let Some(entry) = inner.entries.remove(at) {
                let answer = (entry.1.generation, entry.1.view.clone());
                inner.entries.push_back(entry);
                return answer;
            }
        }
        if inner.pending.insert(track_id) {
            if inner.queued.len() >= QUEUED_ARTWORK {
                if let Some(dropped) = inner.queued.pop_front() {
                    inner.pending.remove(&dropped);
                }
            }
            inner.queued.push_back(track_id);
        }
        (0, ArtworkView::None)
    }

    /// Track ids the control thread should hand to the worker now (at most [`QUEUED_ARTWORK`]).
    pub(crate) fn take_requests(&self) -> Vec<i64> {
        let mut inner = lock(&self.inner);
        std::mem::take(&mut inner.queued).into_iter().collect()
    }

    /// Stores a worker result and returns the change to announce.
    pub fn publish(&self, track_id: i64, view: ArtworkView) -> ArtworkChanged {
        let mut inner = lock(&self.inner);
        inner.pending.remove(&track_id);
        if let Some(at) = inner.entries.iter().position(|(id, _)| *id == track_id) {
            inner.entries.remove(at);
        }
        inner.next_generation = inner.next_generation.wrapping_add(1);
        let generation = inner.next_generation;
        inner
            .entries
            .push_back((track_id, Entry { generation, view }));
        while inner.entries.len() > STORED_ARTWORK {
            inner.entries.pop_front();
        }
        ArtworkChanged {
            track_id,
            generation,
        }
    }
}

/// One `artwork` command answer: the header described by [`ARTWORK_HEADER_LEN`], then the image
/// bytes unchanged (none for `ArtworkView::None`).
pub fn encode_artwork(generation: u64, view: &ArtworkView) -> Vec<u8> {
    let mut out = Vec::new();
    let (kind, width, height, data): (u8, u32, u32, &[u8]) = match view {
        ArtworkView::None => (0, 0, 0, &[]),
        ArtworkView::Image {
            data,
            width,
            height,
            ..
        } => (
            if view.is_png() { 1 } else { 2 },
            *width,
            *height,
            &data[..],
        ),
    };
    out.reserve(ARTWORK_HEADER_LEN + data.len());
    out.extend_from_slice(&generation.to_le_bytes());
    out.push(kind);
    out.extend_from_slice(&width.to_le_bytes());
    out.extend_from_slice(&height.to_le_bytes());
    out.extend_from_slice(data);
    out
}

/// Asks the worker for the `ArtworkStore`'s queued tracks and publishes what it finished.
pub struct ArtworkRuntime {
    loader: ArtworkLoader,
    store: std::sync::Arc<ArtworkStore>,
}

impl ArtworkRuntime {
    pub fn new(loader: ArtworkLoader, store: std::sync::Arc<ArtworkStore>) -> Self {
        Self { loader, store }
    }

    /// Runs on the control thread each tick; returns the results to announce.
    pub fn pump(&self) -> Vec<ArtworkChanged> {
        for track_id in self.store.take_requests() {
            self.loader.request(track_id);
        }
        self.loader
            .poll()
            .into_iter()
            .map(|(track_id, view)| self.store.publish(track_id, view))
            .collect()
    }
}

/// Starts the worker over the library file at `db_path` (no source for an in-memory library).
pub fn runtime_for_library(db_path: &str, store: std::sync::Arc<ArtworkStore>) -> ArtworkRuntime {
    ArtworkRuntime::new(ArtworkLoader::for_library_file(db_path), store)
}

/// Worker source seam used by tests to keep the loader deterministic.
#[cfg(test)]
pub fn runtime_with_source<S, F>(store: std::sync::Arc<ArtworkStore>, open: F) -> ArtworkRuntime
where
    S: om_ui::artwork_binding::ArtworkSource + 'static,
    F: FnOnce() -> Option<S> + Send + 'static,
{
    ArtworkRuntime::new(ArtworkLoader::spawn(open), store)
}

#[cfg(test)]
mod tests {
    use super::*;
    use om_library::{ArtworkRecord, LibraryError};
    use om_ui::artwork_binding::ArtworkSource;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    fn wait_for_changes(runtime: &ArtworkRuntime) -> Vec<ArtworkChanged> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let done = runtime.pump();
            if !done.is_empty() {
                return done;
            }
            assert!(Instant::now() < deadline, "the worker never answered");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn png(w: u32, h: u32) -> ArtworkView {
        let mut data = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13];
        data.extend_from_slice(b"IHDR");
        data.extend_from_slice(&w.to_be_bytes());
        data.extend_from_slice(&h.to_be_bytes());
        ArtworkView::Image {
            mime: "image/png".into(),
            data: data.into(),
            width: w,
            height: h,
        }
    }

    #[test]
    fn none_and_image_headers_say_which_and_how_big() {
        let empty = encode_artwork(7, &ArtworkView::None);
        assert_eq!(empty.len(), ARTWORK_HEADER_LEN);
        assert_eq!(u64::from_le_bytes(empty[..8].try_into().unwrap()), 7);
        assert_eq!(empty[8], 0);
        assert_eq!(u32::from_le_bytes(empty[9..13].try_into().unwrap()), 0);
        assert_eq!(u32::from_le_bytes(empty[13..17].try_into().unwrap()), 0);

        let view = png(300, 200);
        let bytes = encode_artwork(9, &view);
        assert_eq!(bytes[8], 1, "PNG");
        assert_eq!(u32::from_le_bytes(bytes[9..13].try_into().unwrap()), 300);
        assert_eq!(u32::from_le_bytes(bytes[13..17].try_into().unwrap()), 200);
        let ArtworkView::Image { data, .. } = view else {
            unreachable!()
        };
        assert_eq!(&bytes[ARTWORK_HEADER_LEN..], &data[..]);
    }

    #[test]
    fn requests_are_deduplicated_and_results_are_cached_with_a_new_generation() {
        let store = ArtworkStore::default();
        assert_eq!(store.request(5).0, 0);
        assert_eq!(store.request(5).0, 0);
        assert_eq!(
            store.take_requests(),
            vec![5],
            "one request reaches the worker"
        );
        assert!(store.take_requests().is_empty());

        let view = png(4, 4);
        let change = store.publish(5, view.clone());
        assert_eq!(
            change,
            ArtworkChanged {
                track_id: 5,
                generation: 1
            }
        );
        let (generation, cached) = store.request(5);
        assert_eq!((generation, cached), (1, view));
        assert!(
            store.take_requests().is_empty(),
            "a cached answer asks nothing"
        );
    }

    #[test]
    fn the_oldest_stored_cover_is_dropped_past_the_cap() {
        let store = ArtworkStore::default();
        for id in 0..=STORED_ARTWORK as i64 {
            store.publish(id, ArtworkView::None);
        }
        assert_eq!(store.request(0).0, 0, "evicted");
        assert_eq!(store.take_requests(), vec![0]);
        assert!(store.request(STORED_ARTWORK as i64).0 > 0, "still stored");
    }

    #[test]
    fn the_request_queue_is_bounded_and_keeps_the_newest_tracks() {
        let store = ArtworkStore::default();
        let total = (QUEUED_ARTWORK + 10) as i64;
        for track_id in 0..total {
            assert_eq!(store.request(track_id).0, 0);
        }
        let queued = store.take_requests();
        assert_eq!(queued.len(), QUEUED_ARTWORK);
        assert_eq!(queued, (10..total).collect::<Vec<_>>(), "newest win");
        assert!(store.take_requests().is_empty());

        assert_eq!(
            store.request(0).0,
            0,
            "a dropped request is no longer pending"
        );
        assert_eq!(store.take_requests(), vec![0]);
    }

    struct Stub(Option<ArtworkRecord>);

    impl ArtworkSource for Stub {
        fn artwork(&self, _: i64) -> Result<Option<ArtworkRecord>, LibraryError> {
            Ok(self.0.clone())
        }
    }

    #[test]
    fn the_runtime_loads_on_the_worker_and_publishes_the_cover() {
        let store = Arc::new(ArtworkStore::default());
        let mut data = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13];
        data.extend_from_slice(b"IHDR");
        data.extend_from_slice(&4u32.to_be_bytes());
        data.extend_from_slice(&6u32.to_be_bytes());
        let record = ArtworkRecord::new("image/png", data);
        // The gate holds the worker back, so the first pump cannot race its answer.
        let (open_gate, gate) = std::sync::mpsc::channel::<()>();
        let runtime = runtime_with_source(Arc::clone(&store), move || {
            gate.recv().ok()?;
            Some(Stub(Some(record)))
        });

        assert_eq!(store.request(11).0, 0);
        assert!(runtime.pump().is_empty(), "the request is on its way");
        open_gate.send(()).unwrap();
        let done = wait_for_changes(&runtime);
        assert_eq!(
            done,
            vec![ArtworkChanged {
                track_id: 11,
                generation: 1
            }]
        );
        match store.request(11) {
            (1, ArtworkView::Image { width, height, .. }) => assert_eq!((width, height), (4, 6)),
            other => panic!("expected the cover, got {other:?}"),
        }
    }

    #[test]
    fn a_missing_cover_still_settles_with_a_generation() {
        let store = Arc::new(ArtworkStore::default());
        let runtime = runtime_with_source(Arc::clone(&store), || Some(Stub(None)));
        assert_eq!(store.request(12), (0, ArtworkView::None));
        // The first pump of the wait sends the request and may already see the answer.
        let done = wait_for_changes(&runtime);
        assert_eq!(
            done,
            vec![ArtworkChanged {
                track_id: 12,
                generation: 1
            }]
        );
        assert_eq!(store.request(12), (1, ArtworkView::None));
    }

    #[test]
    fn the_loader_reads_artwork_from_a_library_file() {
        use om_library::{core_migrations, Library, OpenMode, TrackRecord};
        let dir = std::env::temp_dir().join(format!("om-ui-artwork-file-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("library.db");
        let db_path = path.to_string_lossy().into_owned();
        let bytes = {
            let mut data = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13];
            data.extend_from_slice(b"IHDR");
            data.extend_from_slice(&8u32.to_be_bytes());
            data.extend_from_slice(&8u32.to_be_bytes());
            data
        };
        let track_id = {
            let lib = Library::open(&db_path, OpenMode::ReadWrite, core_migrations()).unwrap();
            let track = TrackRecord {
                path: "/music/a.wav".into(),
                title: "A".into(),
                ..TrackRecord::default()
            };
            let id = lib.tracks().insert(&track).unwrap();
            lib.artwork()
                .set(id, &ArtworkRecord::new("image/png", bytes))
                .unwrap();
            id
        };

        let store = Arc::new(ArtworkStore::default());
        let runtime = runtime_for_library(&db_path, Arc::clone(&store));
        assert_eq!(store.request(track_id), (0, ArtworkView::None));
        let done = wait_for_changes(&runtime);
        assert_eq!(
            done,
            vec![ArtworkChanged {
                track_id,
                generation: 1
            }]
        );
        match store.request(track_id) {
            (1, ArtworkView::Image { width, height, .. }) => assert_eq!((width, height), (8, 8)),
            other => panic!("expected the stored cover, got {other:?}"),
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
