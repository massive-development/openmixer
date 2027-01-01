//! Track prep queue: feeds the persisted queue (`PrepQueueDao`) to the shared `AnalysisService`
//! and writes BPM and key results back into the library. Other analysers (waveform, structure,
//! vocal activity) are cached by the analysis service.
//!
//! Threading: owned by the thread that owns the read-write `Library` (the owner thread). Every
//! method, every library access and every observer call happens on that thread. Analysis worker
//! threads only push finished jobs into a mutex-guarded inbox, so a SQLite connection is never
//! shared. The owner calls `pump()` regularly (a UI timer, or `pump_until_idle()` in tests):
//! `pump()` applies finished results, then tops up the service. Only `max_in_flight` jobs are
//! ever submitted at once, so the order of the rest stays editable (move, prioritise, cancel).

use crate::error::Result;
use crate::library::Library;
use crate::prep_queue_dao::{PrepEntry, PrepStatus};
use crate::prep_results::{apply_prep_results, PrepOutcome};
use crate::track_record::TrackRecord;
use om_analysis::{
    AnalysisJob, AnalysisService, ClipSource, FileClipSource, JobStatus, PartialGate,
};
use om_core::sync::LockExt;
use std::borrow::Borrow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// Builds the clip source for a track. Default: the track's file.
pub type SourceFactory = Box<dyn Fn(&TrackRecord) -> Box<dyn ClipSource>>;
/// Owner thread, from `pump()` or a mutating call: an item changed status or progress.
pub type Observer = Box<dyn FnMut(&PrepEntry)>;
/// Database or write-back failures.
pub type ErrorHandler = Box<dyn Fn(&str)>;

/// Queue configuration.
pub struct PrepOptions {
    pub analyzer_ids: Vec<String>,
    /// Jobs handed to the service at once (at least 1).
    pub max_in_flight: usize,
    pub source_factory: Option<SourceFactory>,
    pub observer: Option<Observer>,
    pub on_error: Option<ErrorHandler>,
}

impl Default for PrepOptions {
    fn default() -> Self {
        Self {
            analyzer_ids: [
                "bpm",
                "key",
                "waveform",
                "structure",
                "vocal-activity",
                "loudness",
            ]
            .map(str::to_owned)
            .to_vec(),
            max_in_flight: 2,
            source_factory: None,
            observer: None,
            on_error: None,
        }
    }
}

/// A finished job, snapshotted on the worker thread; the owner thread applies it.
struct Finished {
    track_id: i64,
    generation: i64,
    status: JobStatus,
    results: BTreeMap<String, String>,
    error: String,
    /// Empty when the job stopped before hashing the file.
    content_hash: String,
}

#[derive(Default)]
struct Inbox {
    done: Mutex<Vec<Finished>>,
    wake: Condvar,
}

struct InFlight {
    job: Arc<AnalysisJob>,
    generation: i64,
    reported: f32,
}

type PrepListener = Box<dyn FnOnce(&AnalysisJob) + Send>;

/// Per-track partial-waveform gates shared with running jobs, so a track loaded onto a deck while
/// background analysis is in flight starts publishing prefixes immediately.
#[derive(Default)]
struct WatchedTracks {
    gates: Mutex<HashMap<i64, PartialGate>>,
}

impl WatchedTracks {
    fn gate(&self, track_id: i64) -> PartialGate {
        self.gates
            .lock_unpoisoned()
            .entry(track_id)
            .or_default()
            .clone()
    }

    fn is_watched(&self, track_id: i64) -> bool {
        self.gates
            .lock_unpoisoned()
            .get(&track_id)
            .is_some_and(PartialGate::is_enabled)
    }

    fn set(&self, ids: impl IntoIterator<Item = i64>) {
        let watched: HashSet<i64> = ids.into_iter().collect();
        let mut gates = self.gates.lock_unpoisoned();
        for gate in gates.values() {
            gate.set(false);
        }
        for id in watched {
            gates.entry(id).or_default().set(true);
        }
    }

    fn watch(&self, track_id: i64) {
        self.gate(track_id).set(true);
    }
}

pub struct PrepQueue<L: Borrow<Library>, S: Borrow<AnalysisService>> {
    lib: L,
    service: S,
    opts: PrepOptions,
    /// Shared with listeners that may outlive the queue.
    inbox: Arc<Inbox>,
    /// Owner thread only.
    in_flight: BTreeMap<i64, InFlight>,
    /// Cancelled jobs still unwinding; their results are ignored.
    draining: Vec<InFlight>,
    next_generation: i64,
    /// Track ids currently shown on a deck; only their jobs publish partial waveforms.
    watched: Arc<WatchedTracks>,
    /// Analyzer subset for a focused refresh queued by a stem completion, keyed by track id. A
    /// running job finishes first, then the subset runs. Owner thread only.
    focused: HashMap<i64, Vec<String>>,
}

impl<L: Borrow<Library>, S: Borrow<AnalysisService>> PrepQueue<L, S> {
    /// Library and service must outlive the queue. Entries left Running by a crash go back to
    /// Queued.
    pub fn new(library: L, service: S, mut options: PrepOptions) -> Self {
        options.max_in_flight = options.max_in_flight.max(1);
        let reset = library.borrow().prep_queue().reset_running().err();
        let queue = Self {
            lib: library,
            service,
            opts: options,
            inbox: Arc::new(Inbox::default()),
            in_flight: BTreeMap::new(),
            draining: Vec::new(),
            next_generation: 1,
            watched: Arc::new(WatchedTracks::default()),
            focused: HashMap::new(),
        };
        if let Some(e) = reset {
            queue.error(&e.to_string());
        }
        queue
    }

    /// Replaces the set of tracks a deck is showing. Only jobs for one of these tracks publish
    /// partial waveform snapshots; gates of running jobs are flipped in place.
    pub fn set_watched_tracks(&self, ids: impl IntoIterator<Item = i64>) {
        self.watched.set(ids);
    }

    /// Marks one track as shown on a deck.
    pub fn watch_track(&self, track_id: i64) {
        self.watched.watch(track_id);
    }

    /// Whether a deck is currently showing `track_id`.
    pub fn is_watched(&self, track_id: i64) -> bool {
        self.watched.is_watched(track_id)
    }

    /// Queues a track. `urgent` runs it before everything queued. A full run replaces any
    /// pending vocal-only refresh.
    pub fn enqueue(&mut self, track_id: i64, urgent: bool) -> Result<()> {
        self.focused.remove(&track_id);
        let dao = self.lib.borrow().prep_queue();
        dao.enqueue(track_id)?;
        if urgent {
            dao.prioritise(track_id)?;
        }
        self.notify(track_id);
        Ok(())
    }

    /// Queues `track_id` to run only `analyzer_ids` on its next run (a stale vocal-activity refresh
    /// after a stem job). A job already running finishes first, then the focused run follows.
    /// When the row is already queued for a full run, or the track has never run, the focused list
    /// is skipped so the full analysis still includes every analyser; a full `enqueue` clears any
    /// pending focused list.
    pub fn enqueue_analyzers(
        &mut self,
        track_id: i64,
        analyzer_ids: Vec<String>,
        urgent: bool,
    ) -> Result<()> {
        if analyzer_ids.is_empty() {
            return Ok(());
        }
        if self.in_flight.contains_key(&track_id) {
            self.focused.insert(track_id, analyzer_ids);
            return Ok(());
        }
        let existing = self.lib.borrow().prep_queue().find(track_id)?;
        let queued_full = existing
            .as_ref()
            .is_some_and(|e| e.status == PrepStatus::Queued)
            && !self.focused.contains_key(&track_id);
        if queued_full {
            return Ok(());
        }
        let never_ran = existing
            .as_ref()
            .is_none_or(|e| matches!(e.status, PrepStatus::Failed | PrepStatus::Cancelled));
        if never_ran {
            self.focused.remove(&track_id);
            let result = {
                let dao = self.lib.borrow().prep_queue();
                dao.enqueue(track_id).and_then(|()| {
                    if urgent {
                        dao.prioritise(track_id)
                    } else {
                        Ok(())
                    }
                })
            };
            result?;
            self.notify(track_id);
            return Ok(());
        }
        self.focused.insert(track_id, analyzer_ids);
        let result = {
            let dao = self.lib.borrow().prep_queue();
            dao.enqueue(track_id).and_then(|()| {
                if urgent {
                    dao.prioritise(track_id)
                } else {
                    Ok(())
                }
            })
        };
        if let Err(error) = result {
            self.focused.remove(&track_id);
            return Err(error);
        }
        self.notify(track_id);
        Ok(())
    }

    /// Queues every track that has no BPM and was never queued, behind what is waiting. Returns
    /// how many were added.
    pub fn enqueue_unanalysed(&mut self) -> Result<usize> {
        self.lib.borrow().prep_queue().enqueue_unanalysed()
    }

    pub fn prioritise(&mut self, track_id: i64) -> Result<()> {
        let result = self.lib.borrow().prep_queue().prioritise(track_id);
        self.notify(track_id);
        result
    }

    /// Moves within the user order.
    pub fn move_to(&mut self, track_id: i64, index: i32) -> Result<()> {
        self.lib.borrow().prep_queue().move_to(track_id, index)
    }

    /// Cancels the track first when it is running, then removes its row.
    pub fn remove(&mut self, track_id: i64) -> Result<()> {
        self.cancel(track_id);
        self.lib.borrow().prep_queue().remove(track_id)
    }

    /// Queued or Running -> Cancelled.
    pub fn cancel(&mut self, track_id: i64) {
        if self.in_flight.contains_key(&track_id) {
            return self.cancel_running(track_id);
        }
        match self.lib.borrow().prep_queue().find(track_id) {
            Err(e) => self.error(&e.to_string()),
            Ok(Some(entry)) if entry.status == PrepStatus::Queued => {
                if let Err(e) =
                    self.lib
                        .borrow()
                        .prep_queue()
                        .set_status(track_id, PrepStatus::Cancelled, "")
                {
                    self.error(&e.to_string());
                }
                self.notify(track_id);
            }
            Ok(_) => {}
        }
    }

    pub fn cancel_all(&mut self) {
        match self.lib.borrow().prep_queue().all() {
            Err(e) => self.error(&e.to_string()),
            Ok(entries) => {
                for e in entries {
                    if matches!(e.status, PrepStatus::Queued | PrepStatus::Running) {
                        self.cancel(e.track_id);
                    }
                }
            }
        }
    }

    pub fn clear_finished(&self) -> Result<()> {
        self.lib.borrow().prep_queue().clear_finished()
    }

    /// Applies finished jobs and submits the next ones. Returns true while work remains.
    pub fn pump(&mut self) -> bool {
        self.drain();
        self.fill();
        self.report_progress();
        if !self.in_flight.is_empty() || !self.draining.is_empty() {
            return true;
        }
        match self.lib.borrow().prep_queue().next_queued() {
            // An unreadable queue is not known to be idle.
            Err(e) => {
                self.error(&e.to_string());
                true
            }
            Ok(next) => next.is_some(),
        }
    }

    /// Pumps until the queue is idle (true) or the timeout hits (false). Sleeps on the inbox
    /// between rounds.
    pub fn pump_until_idle(&mut self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while self.pump() {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            self.wait_for_inbox(left.min(Duration::from_millis(50)));
        }
        true
    }

    /// The queue in user order, with live progress for running items.
    pub fn list(&self) -> Result<Vec<PrepEntry>> {
        let mut entries = self.lib.borrow().prep_queue().all()?;
        for e in &mut entries {
            if let Some(f) = self.in_flight.get(&e.track_id) {
                e.progress = f.job.progress();
            }
        }
        Ok(entries)
    }

    /// The active analysis job for `track_id`, when it is running (or queued in flight). The
    /// caller can read its live progress snapshots without waiting for the job to finish.
    pub fn running_job(&self, track_id: i64) -> Option<Arc<AnalysisJob>> {
        self.in_flight
            .get(&track_id)
            .map(|in_flight| Arc::clone(&in_flight.job))
    }

    fn cancel_running(&mut self, track_id: i64) {
        if let Some(job) = self.in_flight.remove(&track_id) {
            job.job.cancel();
            // So a re-enqueue can start a fresh job at once.
            self.draining.push(job);
        }
        if let Err(e) =
            self.lib
                .borrow()
                .prep_queue()
                .set_status(track_id, PrepStatus::Cancelled, "")
        {
            self.error(&e.to_string());
        }
        self.notify(track_id);
    }

    fn drain(&mut self) {
        let finished = {
            let mut done = self.inbox.done.lock_unpoisoned();
            std::mem::take(&mut *done)
        };
        for f in finished {
            self.complete(f);
        }
    }

    fn complete(&mut self, finished: Finished) {
        if let Some(pos) = self
            .draining
            .iter()
            .position(|f| f.generation == finished.generation)
        {
            // Cancelled earlier: the row was already settled.
            self.draining.remove(pos);
            return;
        }
        match self.in_flight.get(&finished.track_id) {
            Some(f) if f.generation == finished.generation => {}
            _ => return,
        }
        self.in_flight.remove(&finished.track_id);
        let pending_focused = self.focused.remove(&finished.track_id);
        // why: a replaced file must not inherit the old file's BPM or key; queue the new content
        let stored_hash = self
            .lib
            .borrow()
            .tracks()
            .find_by_id(finished.track_id)
            .ok()
            .flatten()
            .map(|track| track.content_hash)
            .unwrap_or_default();
        let stale = !finished.content_hash.is_empty()
            && !stored_hash.is_empty()
            && stored_hash != finished.content_hash;
        // why: an imported row has no hash, and hashing it again when it is shown would stall
        if !stale && !finished.content_hash.is_empty() {
            let stored = self
                .lib
                .borrow()
                .tracks()
                .fill_content_hash(finished.track_id, &finished.content_hash);
            if let Err(error) = stored {
                self.error(&error.to_string());
            }
        }
        let status_error;
        match finished.status {
            JobStatus::Done => {
                if stale {
                    self.requeue_stale(finished.track_id);
                    return;
                }
                match apply_prep_results(
                    &self.lib.borrow().tracks(),
                    finished.track_id,
                    &finished.content_hash,
                    &finished.results,
                ) {
                    Ok(PrepOutcome::Applied) => {
                        status_error = self
                            .lib
                            .borrow()
                            .prep_queue()
                            .set_status(finished.track_id, PrepStatus::Done, "")
                            .err()
                            .map(|e| e.to_string());
                    }
                    Ok(PrepOutcome::Stale) => {
                        self.requeue_stale(finished.track_id);
                        return;
                    }
                    Err(e) => {
                        let message = e.to_string();
                        self.fail(finished.track_id, &message);
                        self.requeue_focused(finished.track_id, pending_focused);
                        return;
                    }
                }
            }
            JobStatus::Cancelled => {
                let dao = self.lib.borrow().prep_queue();
                status_error = dao
                    .set_status(finished.track_id, PrepStatus::Cancelled, "")
                    .err()
                    .map(|e| e.to_string());
            }
            _ => {
                let message = finished.error;
                self.fail(finished.track_id, &message);
                self.requeue_focused(finished.track_id, pending_focused);
                return;
            }
        }
        if let Some(message) = status_error {
            self.error(&message);
        }
        self.notify(finished.track_id);
        self.requeue_focused(finished.track_id, pending_focused);
    }

    /// Drops stale results and puts the track back at the front of the queue, so the new content
    /// is analysed. The row is still Running from the finished job, so reset it to Queued first.
    fn requeue_stale(&mut self, track_id: i64) {
        let result = {
            let dao = self.lib.borrow().prep_queue();
            dao.set_status(track_id, PrepStatus::Queued, "")
                .and_then(|()| dao.prioritise(track_id))
        };
        if let Err(error) = result {
            self.error(&error.to_string());
        }
        self.notify(track_id);
    }

    /// Puts a focused refresh back in the queue after the track's previous job finished.
    fn requeue_focused(&mut self, track_id: i64, analyzer_ids: Option<Vec<String>>) {
        let Some(analyzer_ids) = analyzer_ids else {
            return;
        };
        self.focused.insert(track_id, analyzer_ids);
        let result = {
            let dao = self.lib.borrow().prep_queue();
            dao.enqueue(track_id)
                .and_then(|()| dao.prioritise(track_id))
        };
        if let Err(error) = result {
            self.focused.remove(&track_id);
            self.error(&error.to_string());
            return;
        }
        self.notify(track_id);
    }

    fn fail(&mut self, track_id: i64, message: &str) {
        if let Err(e) =
            self.lib
                .borrow()
                .prep_queue()
                .set_status(track_id, PrepStatus::Failed, message)
        {
            self.error(&e.to_string());
        }
        self.notify(track_id);
    }

    fn fill(&mut self) {
        loop {
            let active = self.in_flight.len() + self.draining.len();
            // One extra slot is reserved for a track a deck is showing, so a load never waits
            // behind background jobs; the service has a matching extra worker.
            let next = if active < self.opts.max_in_flight {
                match self.lib.borrow().prep_queue().next_queued() {
                    Ok(Some(next)) => Some(next),
                    Ok(None) => None,
                    Err(e) => {
                        self.error(&e.to_string());
                        None
                    }
                }
            } else if active == self.opts.max_in_flight {
                match self.next_queued_watched() {
                    Ok(next) => next,
                    Err(e) => {
                        self.error(&e.to_string());
                        None
                    }
                }
            } else {
                None
            };
            let Some(next) = next else { break };
            if !self.submit_entry(next) {
                break;
            }
        }
    }

    fn next_queued_watched(&self) -> Result<Option<PrepEntry>> {
        let entries = self.lib.borrow().prep_queue().all()?;
        let mut queued: Vec<PrepEntry> = entries
            .into_iter()
            .filter(|e| e.status == PrepStatus::Queued && self.watched.is_watched(e.track_id))
            .collect();
        queued.sort_by(|a, b| {
            b.priority
                .cmp(&a.priority)
                .then(a.position.cmp(&b.position))
                .then(a.track_id.cmp(&b.track_id))
        });
        Ok(queued.into_iter().next())
    }

    /// Submits one queued entry. False when it could not be started (the queue is unreadable or
    /// the status write failed, which is retried on the next pump).
    fn submit_entry(&mut self, next: PrepEntry) -> bool {
        let id = next.track_id;
        match self.lib.borrow().tracks().find_by_id(id) {
            Err(e) => self.fail(id, &e.to_string()),
            Ok(None) => self.fail(id, "track no longer exists"),
            Ok(Some(track)) => {
                if let Err(e) =
                    self.lib
                        .borrow()
                        .prep_queue()
                        .set_status(id, PrepStatus::Running, "")
                {
                    self.error(&e.to_string());
                    return false;
                }
                let generation = self.next_generation;
                self.next_generation += 1;
                let source = self.make_source(&track);
                let inbox = Arc::clone(&self.inbox);
                let gate = self.watched.gate(id);
                let listener: Option<PrepListener> = Some(Box::new(move |job: &AnalysisJob| {
                    post(&inbox, id, generation, job)
                }));
                let analyzer_ids = self
                    .focused
                    .remove(&id)
                    .unwrap_or_else(|| self.opts.analyzer_ids.clone());
                let job = self.service.borrow().submit_with_gate(
                    Some(source),
                    analyzer_ids,
                    listener,
                    gate,
                );
                self.in_flight.insert(
                    id,
                    InFlight {
                        job,
                        generation,
                        reported: 0.0,
                    },
                );
            }
        }
        true
    }

    fn make_source(&self, track: &TrackRecord) -> Box<dyn ClipSource> {
        match &self.opts.source_factory {
            Some(factory) => factory(track),
            None => Box::new(FileClipSource::new(track.path.clone())),
        }
    }

    fn report_progress(&mut self) {
        let changed: Vec<i64> = self
            .in_flight
            .iter_mut()
            .filter_map(|(&id, f)| {
                let progress = f.job.progress();
                (progress != f.reported).then(|| {
                    f.reported = progress;
                    id
                })
            })
            .collect();
        for id in changed {
            self.notify(id);
        }
    }

    fn notify(&mut self, track_id: i64) {
        if self.opts.observer.is_none() {
            return;
        }
        match self.lib.borrow().prep_queue().find(track_id) {
            Err(e) => self.error(&e.to_string()),
            Ok(Some(mut entry)) => {
                if let Some(f) = self.in_flight.get(&track_id) {
                    entry.progress = f.job.progress();
                }
                if let Some(observer) = self.opts.observer.as_mut() {
                    observer(&entry);
                }
            }
            Ok(None) => {}
        }
    }

    fn error(&self, message: &str) {
        if let Some(handler) = &self.opts.on_error {
            handler(message);
        }
    }

    fn wait_for_inbox(&self, timeout: Duration) {
        let done = self.inbox.done.lock_unpoisoned();
        let _ = self
            .inbox
            .wake
            .wait_timeout_while(done, timeout, |d| d.is_empty())
            .unwrap_or_else(PoisonError::into_inner);
    }
}

impl<L: Borrow<Library>, S: Borrow<AnalysisService>> Drop for PrepQueue<L, S> {
    /// Cancels in-flight jobs. Their rows stay Running until the next start resets them.
    fn drop(&mut self) {
        for f in self.in_flight.values().chain(self.draining.iter()) {
            f.job.cancel();
        }
    }
}

/// Listener body, run on a worker thread: snapshot the finished job into the inbox.
fn post(inbox: &Inbox, track_id: i64, generation: i64, job: &AnalysisJob) {
    let finished = Finished {
        track_id,
        generation,
        status: job.status(),
        results: job.results(),
        error: job.error(),
        content_hash: job.content_hash(),
    };
    inbox.done.lock_unpoisoned().push(finished);
    inbox.wake.notify_all();
}
