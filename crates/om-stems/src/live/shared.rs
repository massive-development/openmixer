//! State the service handle, the worker and the stop watcher share. The decoder threads never see
//! any of it: they only talk to their [`StemWindow`].

use super::scheduler::DeckView;
use super::{LiveServiceState, LiveServiceStats, LiveStemConfig};
use crate::contract::ModelContract;
use crate::device::{log_fallback, Device, DeviceOutcome};
use crate::resample::StreamResampler;
use crate::segment::{RandomAccessSource, SegmentInputReader};
use om_core::atomic::AtomicF64;
use om_core::sync::LockExt;
use om_engine::deck::{StemWake, StemWindow};
use std::sync::atomic::Ordering::{Acquire, Relaxed, Release, SeqCst};
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// A registered deck as every thread sees it.
pub(super) struct DeckLink {
    pub id: u64,
    pub window: Arc<StemWindow>,
    /// Segments the track has.
    pub segments: u32,
    cancelled: AtomicBool,
}

impl DeckLink {
    pub fn new(id: u64, window: Arc<StemWindow>, segments: u32) -> Self {
        Self {
            id,
            window,
            segments,
            cancelled: AtomicBool::new(false),
        }
    }

    /// False once unregistered or once the deck closed the window (it moved on).
    pub fn alive(&self) -> bool {
        !self.cancelled.load(Acquire) && !self.window.is_closed()
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Release);
    }

    pub fn view(&self) -> DeckView {
        DeckView {
            grid: *self.window.grid(),
            segments: self.segments,
            want: self.window.want(),
            hold: self.window.hold(),
            slots: self.window.slot_count(),
        }
    }
}

/// A registration on its way to the worker, with everything the control thread prepared.
pub(super) struct NewDeck {
    pub link: Arc<DeckLink>,
    pub source: Box<dyn RandomAccessSource + Send>,
    pub input: SegmentInputReader,
    /// Model to file rate; `None` when they match.
    pub resampler: Option<StreamResampler>,
    pub file_frames: u64,
}

/// The run in progress, for the stop watcher.
#[derive(Clone)]
pub(super) struct InFlight {
    pub run: u64,
    pub link: Arc<DeckLink>,
    pub segment: u32,
    pub started: Instant,
}

/// The run in progress and whether it was asked to stop. The worker sets and clears it; the
/// watcher stops it only while it is still the same run, under the same lock.
#[derive(Default)]
pub(super) struct Flight {
    pub slot: Mutex<Option<InFlight>>,
    pub cond: Condvar,
    stopped: AtomicBool,
    /// The worker exited; the watcher follows.
    pub done: AtomicBool,
}

impl Flight {
    pub fn is_stopped(&self) -> bool {
        self.stopped.load(SeqCst)
    }

    pub fn set_stopped(&self, stopped: bool) {
        self.stopped.store(stopped, SeqCst);
    }
}

#[derive(Default)]
pub(super) struct Counters {
    pub separated: AtomicU64,
    pub failed_runs: AtomicU64,
    pub abandoned: AtomicU64,
    pub stopped_runs: AtomicU64,
    pub dropped: AtomicU64,
}

pub(super) struct Shared {
    pub wake: Arc<StemWake>,
    pub contract: ModelContract,
    pub config: LiveStemConfig,
    pub shutdown: AtomicBool,
    pub state: Mutex<LiveServiceState>,
    pub inbox: Mutex<Vec<NewDeck>>,
    /// Every live registration, for `unregister` and the stats.
    pub links: Mutex<Vec<Arc<DeckLink>>>,
    pub next_id: AtomicU64,
    pub counters: Counters,
    pub last_error: Mutex<Option<String>>,
    /// Seconds one segment takes, as the worker predicts with it.
    pub estimate: AtomicF64,
    pub flight: Flight,
    /// The device the network is built on, and where the current one runs.
    pub device: Mutex<DeviceSlot>,
    /// A device change asked the worker to build its network again.
    pub reload: AtomicBool,
    /// False when the network was built by a one-shot factory.
    pub rebuildable: bool,
    /// [`LiveStemConfig::sleep_after`] when the network can be built again, else `None`.
    pub sleep_after: Option<Duration>,
}

pub(super) struct DeviceSlot {
    pub wanted: Device,
    /// `None` while the network is being built or after it failed.
    pub outcome: Option<DeviceOutcome>,
    /// Set once a failing device was given up for CPU, and reported in place of the outcome.
    pub demoted: Option<DeviceOutcome>,
}

impl Shared {
    pub fn new(
        contract: ModelContract,
        config: LiveStemConfig,
        device: Device,
        rebuildable: bool,
    ) -> Self {
        let estimate = config.fixed_estimate.unwrap_or(config.initial_estimate);
        let sleep_after = config.sleep_after.filter(|_| rebuildable);
        Self {
            wake: Arc::new(StemWake::new()),
            contract,
            config,
            shutdown: AtomicBool::new(false),
            state: Mutex::new(LiveServiceState::Starting),
            inbox: Mutex::new(Vec::new()),
            links: Mutex::new(Vec::new()),
            next_id: AtomicU64::new(1),
            counters: Counters::default(),
            last_error: Mutex::new(None),
            estimate: AtomicF64::new(estimate.as_secs_f64()),
            flight: Flight::default(),
            device: Mutex::new(DeviceSlot {
                wanted: device,
                outcome: None,
                demoted: None,
            }),
            rebuildable,
            reload: AtomicBool::new(false),
            sleep_after,
        }
    }

    /// Takes a pending device change; returns the device to build on.
    pub fn take_device(&self) -> Device {
        let mut slot = self.device.lock_unpoisoned();
        self.reload.store(false, SeqCst);
        slot.outcome = None;
        slot.wanted
    }

    pub fn set_outcome(&self, outcome: Option<DeviceOutcome>) {
        let mut slot = self.device.lock_unpoisoned();
        slot.outcome = slot.demoted.clone().or(outcome);
    }

    /// After a network on a graphics device kept failing: the next build is on CPU. False when
    /// it already ran on CPU or cannot be built again.
    pub fn demote_to_cpu(&self, why: &str) -> bool {
        let mut slot = self.device.lock_unpoisoned();
        let requested = match &slot.outcome {
            Some(o) if o.used != Device::Cpu && self.rebuildable => o.requested,
            _ => return false,
        };
        log_fallback(requested, why);
        slot.demoted = Some(DeviceOutcome::fell_back(requested, why.to_owned()));
        slot.wanted = Device::Cpu;
        true
    }

    pub fn state(&self) -> LiveServiceState {
        self.state.lock_unpoisoned().clone()
    }

    pub fn set_state(&self, state: LiveServiceState) {
        *self.state.lock_unpoisoned() = state;
    }

    pub fn note_error(&self, message: String) {
        *self.last_error.lock_unpoisoned() = Some(message);
    }

    pub fn stats(&self) -> LiveServiceStats {
        let c = &self.counters;
        LiveServiceStats {
            decks: self.links.lock_unpoisoned().len(),
            separated: c.separated.load(Relaxed),
            failed_runs: c.failed_runs.load(Relaxed),
            abandoned: c.abandoned.load(Relaxed),
            stopped_runs: c.stopped_runs.load(Relaxed),
            dropped: c.dropped.load(Relaxed),
            estimate_ms: self.estimate.load() * 1000.0,
            last_error: self.last_error.lock_unpoisoned().clone(),
        }
    }

    /// Drops registrations that are no longer alive from the shared list.
    pub fn forget_dead(&self) {
        self.links.lock_unpoisoned().retain(|l| l.alive());
    }
}
