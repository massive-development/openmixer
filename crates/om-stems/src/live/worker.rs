//! The worker thread: builds the network, then loops: take new registrations, drop dead ones, pick
//! the job with the earliest deadline across decks, run it, write the result. It sleeps on the
//! shared [`StemWake`](om_engine::deck::StemWake) when nothing is due. A device change ends the
//! loop once the run in progress returns (the watcher stops it where the network allows); the
//! network is built again on the new device (CPU when that fails) and the same decks are served
//! on. After [`LiveStemConfig::sleep_after`](super::LiveStemConfig::sleep_after) with nothing to
//! separate the worker drops the network ([`LiveServiceState::Asleep`]) and builds it again for
//! the next segment a deck needs.
//!
//! Buffers (segment input, network scratch, bus planes) are allocated with the first segments and
//! reused after that.

use super::output::{Placement, SegmentOut};
use super::scheduler::{self, Plan};
use super::shared::{InFlight, NewDeck, Shared};
use super::{watch, LiveServiceState};
use crate::device::{open_on_device, Device};
use crate::pipeline::{RunStop, StemInference};
use crate::resample::StreamResampler;
use crate::segment::{RandomAccessSource, SegmentCore, SegmentInputReader, SegmentScratch};
use crate::separator::StemError;
use om_analysis::AnalysisContext;
use om_core::sync::LockExt;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Tries at a window slot before a finished segment is dropped (readers pin slots only while
/// they compose a chunk, so a free one turns up within microseconds).
/// Segments given up one after another before the network itself is taken to be broken.
const ABANDONS_IN_ROW: u32 = 3;
const WRITE_ATTEMPTS: usize = 50;
const WRITE_RETRY: Duration = Duration::from_millis(1);

/// Builds the network and serves until shutdown, building it again on the new device after each
/// device change and when a deck needs a segment after a sleep; registered decks carry over. Any
/// failure ends in [`LiveServiceState::Unavailable`], never in a panic leaving the thread.
pub(super) fn run<I, F>(shared: &Arc<Shared>, mut factory: F)
where
    I: StemInference + 'static,
    F: FnMut(Device) -> Result<I, StemError>,
{
    let mut decks = Vec::new();
    loop {
        let device = shared.take_device();
        let Some((core, stopper)) = build(shared, device, &mut factory) else {
            give_up(shared);
            break;
        };
        shared.set_state(LiveServiceState::Ready);
        match serve_network(shared, core, stopper, decks) {
            Some((kept, exit)) if !shared.shutdown.load(Acquire) => {
                decks = kept;
                match exit {
                    Exit::Sleep => {
                        shared.set_state(LiveServiceState::Asleep);
                        if !sleep(shared, &mut decks) {
                            break;
                        }
                    }
                    Exit::Failing(why) if shared.demote_to_cpu(&why) => {
                        decks.iter_mut().for_each(|d| d.failures.clear());
                    }
                    Exit::Failing(why) => {
                        shared.set_state(LiveServiceState::Unavailable(why));
                        give_up(shared);
                        break;
                    }
                    Exit::Ended => {}
                }
                shared.set_state(LiveServiceState::Starting);
            }
            _ => break,
        }
    }
    shared.flight.done.store(true, Release);
    shared.flight.cond.notify_all();
}

/// Why the worker stopped serving with its network.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Exit {
    /// Shutdown or a device change.
    Ended,
    /// Nothing to separate for `sleep_after`: the network is dropped until a deck needs a segment.
    Sleep,
    /// The network fails segment after segment; the text is its last error.
    Failing(String),
}

/// Without a network: waits until a deck needs a segment or the device changes (true) or the
/// service shuts down (false). Registrations are taken and dead decks dropped meanwhile.
fn sleep(shared: &Shared, decks: &mut Vec<DeckState>) -> bool {
    let mut clock = clock_of(decks);
    loop {
        if shared.shutdown.load(Acquire) {
            return false;
        }
        let seen = shared.wake.count();
        admit(shared, decks);
        retire(shared, decks);
        if shared.reload.load(Acquire) || next_job(shared, decks, &mut clock).is_some() {
            return true;
        }
        shared.wake.wait(seen, shared.config.idle_wait);
    }
}

/// Serves with one network until shutdown, a device change or sleep, with its own stop watcher.
/// Returns the decks to carry over and why it stopped, or `None` after a panic (the service is
/// then unavailable).
fn serve_network<I: StemInference>(
    shared: &Arc<Shared>,
    core: SegmentCore<I>,
    stopper: Option<Arc<dyn RunStop>>,
    decks: Vec<DeckState>,
) -> Option<(Vec<DeckState>, Exit)> {
    shared.flight.done.store(false, Release);
    let watcher = stopper.as_ref().and_then(|s| spawn_watcher(shared, s));
    // Without a watcher, stale runs still finish and are dropped.
    let stopper = watcher.as_ref().and(stopper);
    let mut worker = Worker::new(shared, core, stopper, decks);
    let served = catch_unwind(AssertUnwindSafe(|| worker.serve()));
    shared.flight.done.store(true, Release);
    shared.flight.cond.notify_all();
    if let Some(handle) = watcher {
        let _ = handle.join();
    }
    let Ok(exit) = served else {
        shared.set_state(LiveServiceState::Unavailable(
            "the live stem worker stopped after a panic".into(),
        ));
        give_up(shared);
        return None;
    };
    Some((worker.decks, exit))
}

/// The network around one segment, and its stop flag when it has one.
type Built<I> = (SegmentCore<I>, Option<Arc<dyn RunStop>>);

/// Builds the network on `device`, on CPU when that fails ([`open_on_device`]).
fn build<I, F>(shared: &Shared, device: Device, factory: &mut F) -> Option<Built<I>>
where
    I: StemInference,
    F: FnMut(Device) -> Result<I, StemError>,
{
    let unavailable = |why: String| {
        shared.note_error(why.clone());
        shared.set_state(LiveServiceState::Unavailable(why));
    };
    let opened = catch_unwind(AssertUnwindSafe(|| open_on_device(device, &mut *factory)));
    let (inference, outcome) = match opened {
        Ok(Ok(opened)) => opened,
        Ok(Err(e)) => {
            unavailable(format!("the model could not be loaded: {e}"));
            return None;
        }
        Err(_) => {
            unavailable("the model loader panicked".into());
            return None;
        }
    };
    let stopper = inference.stopper();
    match SegmentCore::new(inference, shared.contract.clone()) {
        Ok(core) => {
            shared.set_outcome(Some(outcome));
            Some((core, stopper))
        }
        Err(e) => {
            unavailable(format!("the model contract is unusable: {e}"));
            None
        }
    }
}

/// Forgets every registration: their decks keep playing the fallback.
fn give_up(shared: &Shared) {
    shared.inbox.lock_unpoisoned().clear();
    for link in shared.links.lock_unpoisoned().drain(..) {
        link.cancel();
    }
}

fn spawn_watcher(
    shared: &Arc<Shared>,
    stopper: &Arc<dyn RunStop>,
) -> Option<std::thread::JoinHandle<()>> {
    let (shared, stopper) = (Arc::clone(shared), Arc::clone(stopper));
    std::thread::Builder::new()
        .name("openmixer-live-stems-watch".into())
        .spawn(move || watch::run(&shared, &*stopper))
        .ok()
}

/// One registered deck on the worker's side.
struct DeckState {
    link: Arc<super::shared::DeckLink>,
    source: Box<dyn RandomAccessSource + Send>,
    input: SegmentInputReader,
    resampler: Option<StreamResampler>,
    file_frames: u64,
    /// The decoder's reposition count last seen.
    seen_seq: Option<u32>,
    /// When the deck last repositioned, in worker order: breaks deadline ties first come first
    /// served.
    order: u64,
    /// Failed runs per segment.
    failures: Vec<(u32, u32)>,
}

impl DeckState {
    fn new(deck: NewDeck) -> Self {
        Self {
            link: deck.link,
            source: deck.source,
            input: deck.input,
            resampler: deck.resampler,
            file_frames: deck.file_frames,
            seen_seq: None,
            order: 0,
            failures: Vec::new(),
        }
    }

    fn note_reposition(&mut self, seq: u32, clock: &mut u64) {
        if self.seen_seq != Some(seq) {
            self.seen_seq = Some(seq);
            *clock += 1;
            self.order = *clock;
        }
    }

    fn failures(&self, c: u32) -> u32 {
        self.failures
            .iter()
            .find(|&&(s, _)| s == c)
            .map_or(0, |&(_, n)| n)
    }

    /// Counts a failed run of `c`; returns the failures so far.
    fn fail(&mut self, c: u32) -> u32 {
        match self.failures.iter_mut().find(|(s, _)| *s == c) {
            Some((_, n)) => {
                *n += 1;
                *n
            }
            None => {
                self.failures.push((c, 1));
                1
            }
        }
    }

    /// The missing segment of `plan` with the earliest deadline (plan order on a tie).
    fn pick(&self, plan: &Plan, max_retries: u32) -> Option<(u32, f64)> {
        plan.needs()
            .iter()
            .filter_map(|n| Some((n.segment, n.deadline?)))
            .filter(|&(c, _)| !self.link.window.contains(c) && self.failures(c) <= max_retries)
            .min_by(|a, b| a.1.total_cmp(&b.1))
    }
}

/// Takes the registrations waiting in the inbox.
fn admit(shared: &Shared, decks: &mut Vec<DeckState>) {
    let new = std::mem::take(&mut *shared.inbox.lock_unpoisoned());
    decks.extend(new.into_iter().map(DeckState::new));
}

/// Drops decks that were unregistered or closed their window.
fn retire(shared: &Shared, decks: &mut Vec<DeckState>) {
    let before = decks.len();
    decks.retain(|d| d.link.alive());
    if decks.len() != before {
        shared.forget_dead();
    }
}

/// Seconds of playback a run started now covers before its segment is ready.
fn horizon(shared: &Shared) -> f64 {
    shared.estimate.load() + shared.config.predict_margin.as_secs_f64()
}

fn plan(shared: &Shared, deck: &DeckState) -> Plan {
    let view = deck.link.view();
    scheduler::plan(&view, scheduler::lead_frames(&view, horizon(shared)))
}

/// The latest reposition order the decks carry, so a new clock keeps their first come, first
/// served order.
fn clock_of(decks: &[DeckState]) -> u64 {
    decks.iter().map(|d| d.order).max().unwrap_or(0)
}

/// The most urgent job across decks: earliest deadline, then the deck that repositioned first.
fn next_job(shared: &Shared, decks: &mut [DeckState], clock: &mut u64) -> Option<Job> {
    let max_retries = shared.config.max_retries;
    let mut best: Option<Job> = None;
    for (i, deck) in decks.iter_mut().enumerate() {
        let seq = deck.link.window.want().seq;
        deck.note_reposition(seq, clock);
        let Some((segment, deadline)) = deck.pick(&plan(shared, deck), max_retries) else {
            continue;
        };
        let job = Job {
            deck: i,
            segment,
            key: (deadline, deck.order),
        };
        if best.as_ref().is_none_or(|b| job.before(b)) {
            best = Some(job);
        }
    }
    best
}

/// Tells the segment core to give up once the watcher stopped the run.
struct StopContext<'a>(&'a Shared);

impl AnalysisContext for StopContext<'_> {
    fn is_cancelled(&self) -> bool {
        self.0.flight.is_stopped()
    }

    fn set_progress(&self, _fraction: f32) {}
}

/// A job: one segment of one deck, and how urgent it is.
struct Job {
    deck: usize,
    segment: u32,
    key: (f64, u64),
}

impl Job {
    fn before(&self, other: &Job) -> bool {
        self.key
            .0
            .total_cmp(&other.key.0)
            .then(self.key.1.cmp(&other.key.1))
            .is_lt()
    }
}

/// Why a run failed: a track that cannot be read is that deck's problem, a failing network
/// everyone's.
enum RunError {
    Input(StemError),
    Network(StemError),
}

struct Worker<'a, I: StemInference> {
    shared: &'a Shared,
    core: SegmentCore<I>,
    stopper: Option<Arc<dyn RunStop>>,
    decks: Vec<DeckState>,
    scratch: SegmentScratch,
    out: SegmentOut,
    /// Reposition clock for [`DeckState::order`].
    clock: u64,
    runs: u64,
    measured: bool,
    /// Segments abandoned since the network last finished a run.
    abandoned_in_row: u32,
    /// When the worker last had nothing to separate, while it still has nothing.
    idle_since: Option<Instant>,
}

impl<'a, I: StemInference> Worker<'a, I> {
    fn new(
        shared: &'a Shared,
        core: SegmentCore<I>,
        stopper: Option<Arc<dyn RunStop>>,
        decks: Vec<DeckState>,
    ) -> Self {
        Self {
            shared,
            core,
            stopper,
            clock: clock_of(&decks),
            decks,
            scratch: SegmentScratch::default(),
            out: SegmentOut::default(),
            runs: 0,
            measured: false,
            abandoned_in_row: 0,
            idle_since: None,
        }
    }

    /// Runs jobs until shutdown or a device change (a run in progress returns first), until it
    /// has had nothing to do for `sleep_after`, or until the network proves broken.
    fn serve(&mut self) -> Exit {
        while !self.shared.shutdown.load(Acquire) && !self.shared.reload.load(Acquire) {
            let seen = self.shared.wake.count();
            admit(self.shared, &mut self.decks);
            retire(self.shared, &mut self.decks);
            match next_job(self.shared, &mut self.decks, &mut self.clock) {
                Some(job) => {
                    self.idle_since = None;
                    self.run_job(&job);
                    if self.abandoned_in_row >= ABANDONS_IN_ROW {
                        let last = self.shared.last_error.lock_unpoisoned().clone();
                        return Exit::Failing(last.unwrap_or_default());
                    }
                }
                None if self.sleepy() => return Exit::Sleep,
                None => {
                    self.shared.wake.wait(seen, self.shared.config.idle_wait);
                }
            }
        }
        Exit::Ended
    }

    /// True once the worker has had nothing to separate for `sleep_after` (never without it).
    fn sleepy(&mut self) -> bool {
        let Some(after) = self.shared.sleep_after else {
            return false;
        };
        self.idle_since.get_or_insert_with(Instant::now).elapsed() >= after
    }

    fn run_job(&mut self, job: &Job) {
        let started = Instant::now();
        let link = Arc::clone(&self.decks[job.deck].link);
        self.runs += 1;
        self.begin_flight(InFlight {
            run: self.runs,
            link: Arc::clone(&link),
            segment: job.segment,
            started,
        });
        let result = self.separate(job.deck, job.segment);
        let shared = self.shared;
        let counters = &shared.counters;
        if self.end_flight() {
            counters.stopped_runs.fetch_add(1, Relaxed);
        } else if let Err(failed) = result {
            self.failed(job.deck, job.segment, &failed);
            return;
        } else if !link.alive() || !scheduler::useful(&link.view(), 0, job.segment) {
            counters.dropped.fetch_add(1, Relaxed);
        } else if self.publish(job) {
            counters.separated.fetch_add(1, Relaxed);
            self.measure(started.elapsed());
        } else {
            counters.dropped.fetch_add(1, Relaxed);
        }
        self.abandoned_in_row = 0;
    }

    /// Decodes segment `c`, runs the network and resamples the buses into `self.out`.
    fn separate(&mut self, deck: usize, c: u32) -> Result<(), RunError> {
        let d = &mut self.decks[deck];
        let (left, right) = d
            .input
            .segment_input(&mut *d.source, u64::from(c))
            .map_err(RunError::Input)?;
        if left.is_empty() {
            let past = StemError::Invalid(format!("segment {c} is past the end"));
            return Err(RunError::Input(past));
        }
        let stems = self
            .core
            .run(left, right, &mut self.scratch, &StopContext(self.shared))
            .map_err(RunError::Network)?;
        let grid = *d.link.window.grid();
        let at = Placement {
            model_start: d.input.grid().start(u64::from(c)),
            file_from: grid.start(c) as u64,
            file_to: (grid.end(c) as u64).min(d.file_frames),
        };
        self.out.prepare(&stems, d.resampler.as_mut(), at);
        Ok(())
    }

    /// Writes the prepared segment without evicting anything the deck's plan keeps.
    fn publish(&mut self, job: &Job) -> bool {
        let deck = &self.decks[job.deck];
        let window = Arc::clone(&deck.link.window);
        let plan = plan(self.shared, deck);
        let mut keep = [0_u32; om_engine::deck::MAX_SLOTS];
        let kept = plan.keep().zip(&mut keep).map(|(c, k)| *k = c).count();
        for _ in 0..WRITE_ATTEMPTS {
            if let Some(mut writer) = window.begin_write_keeping(job.segment, &keep[..kept]) {
                self.out.write(&mut writer);
                writer.publish();
                return true;
            }
            std::thread::sleep(WRITE_RETRY);
        }
        false
    }

    fn failed(&mut self, deck: usize, c: u32, failed: &RunError) {
        let (RunError::Input(e) | RunError::Network(e)) = failed;
        let counters = &self.shared.counters;
        counters.failed_runs.fetch_add(1, Relaxed);
        self.shared.note_error(format!("segment {c}: {e}"));
        if self.decks[deck].fail(c) > self.shared.config.max_retries {
            counters.abandoned.fetch_add(1, Relaxed);
            if matches!(failed, RunError::Network(_)) {
                self.abandoned_in_row += 1;
            }
        }
    }

    /// Moving average of finished runs, unless the estimate is fixed.
    fn measure(&mut self, took: Duration) {
        if self.shared.config.fixed_estimate.is_some() {
            return;
        }
        let t = took.as_secs_f64();
        let next = if self.measured {
            0.5 * self.shared.estimate.load() + 0.5 * t
        } else {
            t
        };
        self.measured = true;
        self.shared.estimate.store(next);
    }

    fn begin_flight(&self, flight: InFlight) {
        let f = &self.shared.flight;
        let mut slot = f.slot.lock_unpoisoned();
        if let Some(stopper) = &self.stopper {
            stopper.reset();
        }
        f.set_stopped(false);
        *slot = Some(flight);
        f.cond.notify_all();
    }

    /// Ends the run; true when the watcher stopped it.
    fn end_flight(&self) -> bool {
        let f = &self.shared.flight;
        let stopped = {
            let mut slot = f.slot.lock_unpoisoned();
            *slot = None;
            f.is_stopped()
        };
        // The watcher stops watching the run that ended.
        self.shared.wake.notify();
        stopped
    }
}
