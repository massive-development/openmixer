//! The control half: starts and stops the worker and reports on it. Control threads only.

use crate::cancel::Cancel;
use crate::status::Shared;
use crate::tap::BroadcastTap;
use crate::worker::{self, Job};
use crate::{BroadcastConfig, BroadcastError, BroadcastState, BroadcastStatus, BroadcastSummary};
use om_core::sync::LockExt;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

/// Ring size in samples: two seconds of stereo at 96 kHz.
const RING_SAMPLES: usize = 2 * 96_000 * 2;
const RATES: std::ops::RangeInclusive<f64> = 8_000.0..=384_000.0;

struct Running {
    handle: JoinHandle<()>,
    cancel: Arc<Cancel>,
}

/// Control half of a broadcaster. Dropping it stops the broadcast.
pub struct BroadcastControl {
    shared: Arc<Shared>,
    rx: Arc<Mutex<rtrb::Consumer<f32>>>,
    running: Mutex<Option<Running>>,
}

/// Namespace for [`Broadcaster::create`].
pub struct Broadcaster;

impl Broadcaster {
    pub fn create() -> (BroadcastTap, BroadcastControl) {
        let shared = Arc::new(Shared::default());
        let (tx, rx) = rtrb::RingBuffer::new(RING_SAMPLES);
        let tap = BroadcastTap {
            shared: Arc::clone(&shared),
            tx,
        };
        let control = BroadcastControl {
            shared,
            rx: Arc::new(Mutex::new(rx)),
            running: Mutex::new(None),
        };
        (tap, control)
    }
}

impl BroadcastControl {
    /// Validates the settings and connects in the background; watch [`Self::state`] for the outcome.
    /// While a broadcast is running this returns [`BroadcastError::AlreadyActive`] and changes nothing.
    pub fn start(&self, config: &BroadcastConfig) -> Result<(), BroadcastError> {
        let mut running = self.running.lock_unpoisoned();
        self.reap_failed(&mut running);
        if running.is_some() {
            return Err(BroadcastError::AlreadyActive);
        }
        let endpoint = config.endpoint()?;
        if !RATES.contains(&self.shared.rate.load()) {
            return Err(BroadcastError::NotPrepared);
        }
        self.shared.reset(config.effective_bitrate_kbps());
        self.shared.set_state(BroadcastState::Connecting);
        let cancel = Arc::new(Cancel::default());
        let job = Job {
            shared: Arc::clone(&self.shared),
            config: config.clone(),
            endpoint,
            rx: Arc::clone(&self.rx),
            cancel: Arc::clone(&cancel),
        };
        let handle = std::thread::Builder::new()
            .name("om-broadcast".into())
            .spawn(move || worker::run(job))
            .inspect_err(|_| self.shared.set_state(BroadcastState::Idle))?;
        *running = Some(Running { handle, cancel });
        Ok(())
    }

    /// Sends the queued audio, ends the stream and joins the worker. Harmless when idle.
    pub fn stop(&self) -> BroadcastSummary {
        let mut running = self.running.lock_unpoisoned();
        match running.take() {
            Some(worker) => {
                self.shared.enabled.store(false, Relaxed);
                worker.cancel.cancel();
                self.join(worker);
                self.shared.take_summary()
            }
            None if self.shared.state() == BroadcastState::Error => self.shared.take_summary(),
            None => BroadcastSummary::default(),
        }
    }

    /// Lock-free.
    pub fn state(&self) -> BroadcastState {
        self.shared.state()
    }

    /// Lock-free.
    pub fn status(&self) -> BroadcastStatus {
        self.shared.status()
    }

    /// The message behind [`BroadcastState::Error`], without credentials.
    pub fn error_message(&self) -> Option<String> {
        self.shared.error()
    }

    /// A worker in the Error state is only exiting, so a new start may replace it.
    fn reap_failed(&self, running: &mut Option<Running>) {
        let failed = self.shared.state() == BroadcastState::Error;
        if running
            .as_ref()
            .is_some_and(|r| failed || r.handle.is_finished())
        {
            if let Some(worker) = running.take() {
                self.join(worker);
            }
        }
    }

    fn join(&self, worker: Running) {
        if worker.handle.join().is_err() {
            self.shared.fail("the broadcast worker panicked".into());
        }
    }
}

impl Drop for BroadcastControl {
    fn drop(&mut self) {
        self.stop();
    }
}
