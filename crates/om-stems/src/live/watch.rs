//! The stop watcher: while the worker is inside a run, it wakes with the decoders' wake-ups and
//! stops the run once its segment is no longer worth finishing (the deck sought elsewhere, moved
//! past it or went away, or a device change drops the network), so the worker can start on the
//! segment that is.

use super::scheduler::{lead_frames, useful};
use super::shared::{InFlight, Shared};
use crate::pipeline::RunStop;
use om_core::sync::LockExt;
use std::sync::atomic::Ordering::Acquire;

/// Watches every run until the worker exits or the service shuts down.
pub(super) fn run(shared: &Shared, stopper: &dyn RunStop) {
    let mut last = 0;
    while let Some(flight) = next_run(shared, last) {
        last = flight.run;
        watch(shared, stopper, &flight);
    }
}

/// Waits for a run other than `last` to start.
fn next_run(shared: &Shared, last: u64) -> Option<InFlight> {
    let flight = &shared.flight;
    let mut slot = flight.slot.lock_unpoisoned();
    loop {
        if shared.shutdown.load(Acquire) || flight.done.load(Acquire) {
            return None;
        }
        if let Some(current) = slot.as_ref().filter(|f| f.run != last) {
            return Some(current.clone());
        }
        slot = match flight.cond.wait_timeout(slot, shared.config.idle_wait) {
            Ok((guard, _)) => guard,
            Err(poisoned) => poisoned.into_inner().0,
        };
    }
}

fn watch(shared: &Shared, stopper: &dyn RunStop, flight: &InFlight) {
    loop {
        let seen = shared.wake.count();
        // A device change drops this network, so its run is of no use either.
        let ending = shared.shutdown.load(Acquire) || shared.reload.load(Acquire);
        if ending || stale(shared, flight) {
            stop_if_running(shared, stopper, flight.run);
            return;
        }
        if !running(shared, flight.run) {
            return;
        }
        shared.wake.wait(seen, shared.config.idle_wait);
    }
}

fn running(shared: &Shared, run: u64) -> bool {
    let slot = shared.flight.slot.lock_unpoisoned();
    slot.as_ref().is_some_and(|f| f.run == run)
}

/// Stops `run` if it is still the one in progress; under the worker's lock, so a stop never
/// lands on the next run.
fn stop_if_running(shared: &Shared, stopper: &dyn RunStop, run: u64) {
    let slot = shared.flight.slot.lock_unpoisoned();
    if slot.as_ref().is_some_and(|f| f.run == run) {
        stopper.stop();
        shared.flight.set_stopped(true);
    }
}

/// True once the run's segment will be of no use when it is ready.
fn stale(shared: &Shared, flight: &InFlight) -> bool {
    if !flight.link.alive() {
        return true;
    }
    let view = flight.link.view();
    let left = shared.estimate.load() - flight.started.elapsed().as_secs_f64();
    !useful(&view, lead_frames(&view, left), flight.segment)
}
