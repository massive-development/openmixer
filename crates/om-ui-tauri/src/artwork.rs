//! Cover art shared by the deck cards and the library table. The control thread owns the
//! [`ArtworkLoader`] worker (off the UI and audio threads, with its own LRU cache); commands and the
//! control loop meet in [`ArtworkStore`], which queues track ids, keeps the latest views and
//! numbers each result so the front end can ignore late answers. Nothing here reads the library on
//! the caller's thread.

use crate::lock;
use om_ui::artwork_binding::{ArtworkLoader, ArtworkView};
use serde::Serialize;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Mutex;

/// How many covers stay readable by the commands; enough for the visible table window, its
/// overscan and the decks, with a bound on memory.
pub const STORED_ARTWORK: usize = 64;
/// How many track ids may wait for the artwork worker at once. Over the cap the oldest queued
/// request is dropped, so fast scrolling keeps the newest rows and the queue cannot grow wild.
pub const QUEUED_ARTWORK: usize = 64;

/// Event the control thread emits when a track's cover art is loaded (or found absent).
pub const ARTWORK_CHANGED_EVENT: &str = "artwork-changed";
/// `track_id` used by an `artwork-changed` event that asks the front end to reload every cover it
/// shows (a coalesced rescan invalidation). Real library track ids are positive.
pub const ARTWORK_RESYNC_TRACK_ID: i64 = 0;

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
    /// Oldest queued request first; bounded by [`QUEUED_ARTWORK`]. Each carries the token its
    /// answer must echo to be accepted.
    queued: VecDeque<(i64, u64)>,
    /// The latest outstanding request token per track.
    pending: HashMap<i64, u64>,
    /// Requests evicted by the queue cap; announced so their callers retry instead of waiting.
    dropped: VecDeque<i64>,
    next_generation: u64,
    next_token: u64,
}

impl Inner {
    fn remove_entry(&mut self, track_id: i64) -> bool {
        let Some(at) = self.entries.iter().position(|(id, _)| *id == track_id) else {
            return false;
        };
        self.entries.remove(at);
        true
    }

    fn drop_queued(&mut self, track_id: i64) {
        self.queued.retain(|(id, _)| *id != track_id);
    }

    fn next_generation(&mut self) -> u64 {
        self.next_generation = self.next_generation.wrapping_add(1);
        self.next_generation
    }

    /// Queues a fresh load for `track_id`, keeping the newest [`QUEUED_ARTWORK`] requests. A
    /// request dropped to make room is recorded in `dropped` so the control loop can announce it.
    fn enqueue(&mut self, track_id: i64) {
        if self.queued.len() >= QUEUED_ARTWORK {
            if let Some((dropped, _)) = self.queued.pop_front() {
                self.pending.remove(&dropped);
                self.dropped.push_back(dropped);
            }
        }
        self.next_token = self.next_token.wrapping_add(1);
        self.pending.insert(track_id, self.next_token);
        self.queued.push_back((track_id, self.next_token));
    }

    fn store(&mut self, track_id: i64, view: ArtworkView) -> ArtworkChanged {
        self.pending.remove(&track_id);
        self.remove_entry(track_id);
        self.next_generation = self.next_generation.wrapping_add(1);
        let generation = self.next_generation;
        self.entries
            .push_back((track_id, Entry { generation, view }));
        while self.entries.len() > STORED_ARTWORK {
            self.entries.pop_front();
        }
        ArtworkChanged {
            track_id,
            generation,
        }
    }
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
        if !inner.pending.contains_key(&track_id) {
            inner.enqueue(track_id);
        }
        (0, ArtworkView::None)
    }

    /// Track ids (with their request tokens) the control thread should hand to the worker now.
    pub(crate) fn take_requests(&self) -> Vec<(i64, u64)> {
        let mut inner = lock(&self.inner);
        std::mem::take(&mut inner.queued).into_iter().collect()
    }

    /// Notices for requests evicted by the queue cap; emitting them lets those callers retry.
    pub(crate) fn drain_dropped_notices(&self) -> Vec<ArtworkChanged> {
        let mut inner = lock(&self.inner);
        let dropped = std::mem::take(&mut inner.dropped);
        let mut seen = HashSet::new();
        dropped
            .into_iter()
            .filter(|track_id| seen.insert(*track_id))
            .map(|track_id| {
                let generation = inner.next_generation();
                ArtworkChanged {
                    track_id,
                    generation,
                }
            })
            .collect()
    }

    /// Stores a worker result and returns the change to announce. A result whose token was
    /// overtaken by an invalidation is ignored (returns `None`).
    pub fn publish_tagged(
        &self,
        track_id: i64,
        token: u64,
        view: ArtworkView,
    ) -> Option<ArtworkChanged> {
        let mut inner = lock(&self.inner);
        if inner.pending.get(&track_id) != Some(&token) {
            return None;
        }
        inner.drop_queued(track_id);
        Some(inner.store(track_id, view))
    }

    /// Stores a worker result without a token check, for callers that do not tag requests.
    pub fn publish(&self, track_id: i64, view: ArtworkView) -> ArtworkChanged {
        let mut inner = lock(&self.inner);
        inner.drop_queued(track_id);
        inner.store(track_id, view)
    }

    /// Drops all cached and pending covers in `track_ids`. Returns a single coalesced resync notice
    /// for the front end when there is at least one positive track id; the front end reloads its
    /// subscribed covers (which queues fresh requests) and old in-flight answers are ignored.
    pub fn invalidate<I>(&self, track_ids: I) -> Vec<ArtworkChanged>
    where
        I: IntoIterator<Item = i64>,
    {
        let mut inner = lock(&self.inner);
        let mut seen = HashSet::new();
        let mut changed = false;
        for track_id in track_ids {
            if track_id <= 0 || !seen.insert(track_id) {
                continue;
            }
            changed = true;
            inner.remove_entry(track_id);
            inner.pending.remove(&track_id);
        }
        if !changed {
            return Vec::new();
        }
        inner.queued.retain(|(id, _)| !seen.contains(id));
        let generation = inner.next_generation();
        vec![ArtworkChanged {
            track_id: ARTWORK_RESYNC_TRACK_ID,
            generation,
        }]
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

    /// Runs on the control thread each tick; returns the results and notices to announce.
    pub fn pump(&self) -> Vec<ArtworkChanged> {
        let mut changes = self.store.drain_dropped_notices();
        for (track_id, token) in self.store.take_requests() {
            self.loader.request_tagged(track_id, token);
        }
        changes.extend(self.loader.poll_loaded().into_iter().filter_map(|loaded| {
            self.store
                .publish_tagged(loaded.track_id, loaded.tag, loaded.view)
        }));
        changes
    }

    /// Drops cached and pending covers for `track_ids` and clears the worker cache so the next
    /// load reads the library again. The immediate notice is a coalesced resync; old in-flight
    /// answers are ignored by their tokens.
    pub fn invalidate<I>(&self, track_ids: I) -> Vec<ArtworkChanged>
    where
        I: IntoIterator<Item = i64>,
    {
        let mut iter = track_ids.into_iter().peekable();
        if iter.peek().is_none() {
            return Vec::new();
        }
        self.loader.clear_cache();
        self.store.invalidate(iter)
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
        let queued: Vec<i64> = store
            .take_requests()
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        assert_eq!(queued, vec![5], "one request reaches the worker");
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
        let queued: Vec<i64> = store
            .take_requests()
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        assert_eq!(queued, vec![0]);
        assert!(store.request(STORED_ARTWORK as i64).0 > 0, "still stored");
    }

    #[test]
    fn the_request_queue_is_bounded_and_keeps_the_newest_tracks() {
        let store = ArtworkStore::default();
        let total = (QUEUED_ARTWORK + 10) as i64;
        for track_id in 0..total {
            assert_eq!(store.request(track_id).0, 0);
        }
        let queued: Vec<i64> = store
            .take_requests()
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        assert_eq!(queued.len(), QUEUED_ARTWORK);
        assert_eq!(queued, (10..total).collect::<Vec<_>>(), "newest win");
        assert!(store.take_requests().is_empty());
        let dropped: Vec<i64> = store
            .drain_dropped_notices()
            .into_iter()
            .map(|notice| notice.track_id)
            .collect();
        assert_eq!(dropped, (0..10).collect::<Vec<_>>());
        assert!(store.drain_dropped_notices().is_empty());

        assert_eq!(
            store.request(0).0,
            0,
            "a dropped request is no longer pending"
        );
        let queued: Vec<i64> = store
            .take_requests()
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        assert_eq!(queued, vec![0]);
    }

    #[test]
    fn invalidation_coalesces_to_one_resync_and_clears_cached_and_pending() {
        let store = ArtworkStore::default();
        store.publish(7, png(4, 4));
        assert_eq!(store.request(8).0, 0);
        assert_eq!(store.request(9).0, 0);
        let notices = store.invalidate([7, 8, 9, 9, 0]);
        assert_eq!(notices.len(), 1, "one coalesced resync notice");
        assert_eq!(notices[0].track_id, ARTWORK_RESYNC_TRACK_ID);
        assert!(notices[0].generation > 0);
        assert!(
            store.take_requests().is_empty(),
            "old pending requests were dropped"
        );

        assert_eq!(store.request(7).0, 0, "the old cover was dropped");
        assert_eq!(store.request(8).0, 0, "the in-flight request was dropped");
        let queued: Vec<i64> = store
            .take_requests()
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        assert_eq!(queued, vec![7, 8]);
        assert!(
            store.drain_dropped_notices().is_empty(),
            "invalidation does not overflow the request queue"
        );
    }

    #[test]
    fn invalidating_an_evicted_cover_still_notifies_a_front_end_viewer() {
        let store = ArtworkStore::default();
        store.publish(7, png(4, 4));
        let shown = store.request(7).0;
        for id in 100..100 + STORED_ARTWORK as i64 {
            store.publish(id, ArtworkView::None);
        }
        let notices = store.invalidate([7]);
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].track_id, ARTWORK_RESYNC_TRACK_ID);
        assert!(notices[0].generation > shown);

        store.request(7);
        let (_, token) = store.take_requests()[0];
        let changed = store
            .publish_tagged(7, token, png(5, 5))
            .expect("fresh answer accepted");
        assert!(changed.generation > notices[0].generation);
        assert_eq!(store.request(7), (changed.generation, png(5, 5)));
    }

    #[test]
    fn a_stale_worker_answer_is_ignored_after_invalidation() {
        let store = ArtworkStore::default();
        assert_eq!(store.request(5).0, 0);
        let old = store.take_requests()[0].1;
        let notices = store.invalidate([5]);
        assert_eq!(notices[0].track_id, ARTWORK_RESYNC_TRACK_ID);
        assert!(store.take_requests().is_empty(), "nothing requeued eagerly");

        assert_eq!(store.publish_tagged(5, old, png(1, 1)), None);
        assert_eq!(store.request(5).0, 0, "the old answer did not settle");
        let fresh = store.take_requests()[0].1;
        let change = store
            .publish_tagged(5, fresh, png(2, 2))
            .expect("fresh answer accepted");
        assert!(change.generation > notices[0].generation);
        assert_eq!(store.request(5), (change.generation, png(2, 2)));
    }

    #[test]
    fn a_large_invalidation_is_coalesced_and_never_drops_requests() {
        let store = ArtworkStore::default();
        for id in 1..=STORED_ARTWORK as i64 {
            store.publish(id, png(2, 2));
        }
        for id in 1_000..1_000 + QUEUED_ARTWORK as i64 {
            store.request(id);
        }
        let notices = store.invalidate(0..10_000);
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].track_id, ARTWORK_RESYNC_TRACK_ID);
        assert!(store.take_requests().is_empty());
        assert!(store.drain_dropped_notices().is_empty());

        for id in 1..=STORED_ARTWORK as i64 {
            assert_eq!(store.request(id).0, 0, "cached entry was cleared");
        }
        assert_eq!(store.take_requests().len(), QUEUED_ARTWORK);
        assert!(store.drain_dropped_notices().is_empty());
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

    struct Mutable(Arc<std::sync::Mutex<Option<ArtworkRecord>>>);

    impl ArtworkSource for Mutable {
        fn artwork(&self, _: i64) -> Result<Option<ArtworkRecord>, LibraryError> {
            Ok(self.0.lock().unwrap().clone())
        }
    }

    #[test]
    fn invalidating_a_cached_cover_reloads_the_new_one_and_deleted_art_becomes_none() {
        let store = Arc::new(ArtworkStore::default());
        let current = Arc::new(std::sync::Mutex::new(Some(ArtworkRecord::new(
            "image/png",
            png_bytes(4, 4),
        ))));
        let source = Arc::clone(&current);
        let runtime = runtime_with_source(Arc::clone(&store), move || Some(Mutable(source)));

        store.request(21);
        runtime.pump();
        wait_for_changes(&runtime);
        assert!(matches!(
            store.request(21),
            (1, ArtworkView::Image { width: 4, .. })
        ));

        *current.lock().unwrap() = Some(ArtworkRecord::new("image/png", png_bytes(7, 5)));
        let resync = runtime.invalidate([21]);
        assert_eq!(resync.len(), 1);
        assert_eq!(resync[0].track_id, ARTWORK_RESYNC_TRACK_ID);
        assert_eq!(store.request(21).0, 0, "the stale cover was cleared");
        let done = wait_for_changes(&runtime);
        assert_eq!(done.len(), 1);
        assert_eq!(done[0].track_id, 21);
        assert!(done[0].generation > resync[0].generation);
        match store.request(21) {
            (_, ArtworkView::Image { width, height, .. }) => {
                assert_eq!((width, height), (7, 5))
            }
            other => panic!("expected the replacement cover, got {other:?}"),
        }

        *current.lock().unwrap() = None;
        let resync = runtime.invalidate([21]);
        assert_eq!(resync[0].track_id, ARTWORK_RESYNC_TRACK_ID);
        assert_eq!(store.request(21).0, 0);
        let done = wait_for_changes(&runtime);
        assert!(done[0].generation > resync[0].generation);
        assert_eq!(store.request(21).1, ArtworkView::None);
    }

    fn png_bytes(w: u32, h: u32) -> Vec<u8> {
        let mut data = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13];
        data.extend_from_slice(b"IHDR");
        data.extend_from_slice(&w.to_be_bytes());
        data.extend_from_slice(&h.to_be_bytes());
        data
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
