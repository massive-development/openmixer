//! Timed replay of a recorded trace into a [`MockBackend`] input, standing in for the hardware.

use crate::midi::mock::MockBackend;
use crate::midi::trace::MidiTrace;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

/// How long a long gap sleeps before it looks at `stop` again.
const STOP_POLL: Duration = Duration::from_millis(10);

/// Injects each event into the input `device` at its `time` (seconds from the start), blocking the
/// caller until the last one or until `stop` is set. A time already passed is not waited for.
/// Returns how many events an open input received.
pub fn replay_trace_to_mock(
    trace: &MidiTrace,
    backend: &MockBackend,
    device: &str,
    stop: &AtomicBool,
) -> usize {
    let started = Instant::now();
    let mut injected = 0;
    for event in &trace.events {
        if !wait_until(started, offset(event.time), stop) {
            break;
        }
        injected += usize::from(backend.inject(device, &event.bytes));
    }
    injected
}

/// A trace file is user input: negative and unrepresentable times mean no delay, not a panic.
fn offset(seconds: f64) -> Duration {
    Duration::try_from_secs_f64(seconds.max(0.0)).unwrap_or_default()
}

/// Sleeps until `offset` after `started`; false when `stop` was set first.
fn wait_until(started: Instant, offset: Duration, stop: &AtomicBool) -> bool {
    loop {
        if stop.load(Ordering::Relaxed) {
            return false;
        }
        match offset.checked_sub(started.elapsed()) {
            Some(left) if !left.is_zero() => thread::sleep(left.min(STOP_POLL)),
            _ => return true,
        }
    }
}
