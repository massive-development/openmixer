//! Shared state of one submitted analysis job. The service runs it on a worker thread through
//! `om_core::jobs::WorkerPool`, which owns status, progress and cancellation; this type adds the
//! analysis results. Any thread may read it, cancel it or wait for it.

use crate::partial_waveform::{PartialWaveform, PartialWaveformSlot};
pub use om_core::jobs::JobStatus;

use om_core::jobs::JobHandle;
use om_core::sync::LockExt;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

/// Process-wide attempt id, so a newer analysis always outranks an older one in progress snapshots.
static NEXT_ATTEMPT: AtomicU64 = AtomicU64::new(1);

/// What a run writes for its job: results, which of them came from the cache, the content hash and
/// the latest in-progress waveform (kept out of the cache until the job does that itself).
#[derive(Debug)]
pub struct JobOutput {
    state: Mutex<OutputState>,
    attempt: u64,
    partial: PartialWaveformSlot,
}

#[derive(Debug, Default)]
struct OutputState {
    results: BTreeMap<String, String>,
    /// Ids whose results came from the cache.
    cached_ids: Vec<String>,
    content_hash: String,
}

impl Default for JobOutput {
    fn default() -> Self {
        Self {
            state: Mutex::new(OutputState::default()),
            attempt: NEXT_ATTEMPT.fetch_add(1, Ordering::Relaxed),
            partial: PartialWaveformSlot::default(),
        }
    }
}

impl JobOutput {
    fn lock(&self) -> MutexGuard<'_, OutputState> {
        self.state.lock_unpoisoned()
    }

    pub(crate) fn attempt(&self) -> u64 {
        self.attempt
    }

    pub(crate) fn set_content_hash(&self, hash: String) {
        self.lock().content_hash = hash;
    }

    pub(crate) fn add_result(&self, analyzer_id: &str, payload: String, from_cache: bool) {
        let mut state = self.lock();
        state.results.insert(analyzer_id.to_owned(), payload);
        if from_cache {
            state.cached_ids.push(analyzer_id.to_owned());
        }
    }

    pub(crate) fn publish_partial(&self, partial: PartialWaveform) {
        self.partial.publish(partial);
    }

    pub(crate) fn clear_partial(&self) {
        self.partial.clear();
    }

    pub(crate) fn partial(&self) -> Option<Arc<PartialWaveform>> {
        self.partial.get()
    }
}

#[derive(Debug)]
pub struct AnalysisJob {
    handle: JobHandle,
    name: String,
    output: Arc<JobOutput>,
}

impl AnalysisJob {
    pub(crate) fn new(handle: JobHandle, source_name: String, output: Arc<JobOutput>) -> Self {
        Self {
            handle,
            name: source_name,
            output,
        }
    }

    pub fn id(&self) -> i64 {
        self.handle.id() as i64
    }

    pub fn source_name(&self) -> &str {
        &self.name
    }

    pub fn status(&self) -> JobStatus {
        self.handle.status()
    }

    pub fn is_finished(&self) -> bool {
        self.handle.is_finished()
    }

    /// Progress 0..1.
    pub fn progress(&self) -> f32 {
        self.handle.progress()
    }

    pub fn cancel(&self) {
        self.handle.cancel();
    }

    pub fn is_cancelled(&self) -> bool {
        self.handle.is_cancelled()
    }

    /// Analyser id -> JSON payload.
    pub fn results(&self) -> BTreeMap<String, String> {
        self.output.lock().results.clone()
    }

    /// Results that came from the cache.
    pub fn cached_ids(&self) -> Vec<String> {
        self.output.lock().cached_ids.clone()
    }

    /// Hex SHA-256 of the source bytes; empty until hashed.
    pub fn content_hash(&self) -> String {
        self.output.lock().content_hash.clone()
    }

    pub fn error(&self) -> String {
        self.handle.error()
    }

    /// The attempt id shared by this job's progress snapshots; higher is newer.
    pub fn attempt(&self) -> u64 {
        self.output.attempt()
    }

    /// The latest in-progress waveform while the job runs; `None` before the waveform analyser
    /// publishes one and once the job ends.
    pub fn partial_waveform(&self) -> Option<Arc<PartialWaveform>> {
        self.output.partial()
    }

    /// Blocks until the job reaches a final status or `timeout` passes. True when finished.
    pub fn wait_until_finished(&self, timeout: Duration) -> bool {
        self.handle.wait(timeout)
    }
}
