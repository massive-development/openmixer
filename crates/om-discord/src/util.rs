//! Waiting that a stop request can interrupt.

use crate::DiscordError;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(5);

pub(crate) fn check_stop(stop: &AtomicBool) -> Result<(), DiscordError> {
    if stop.load(Ordering::Relaxed) {
        return Err(DiscordError::Stopped);
    }
    Ok(())
}

/// Sleeps for `length` in short steps; `Stopped` as soon as a stop is asked for.
pub(crate) fn pause(stop: &AtomicBool, length: Duration) -> Result<(), DiscordError> {
    let end = Instant::now() + length;
    loop {
        check_stop(stop)?;
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(());
        }
        thread::sleep(left.min(Duration::from_millis(50)));
    }
}

/// Calls `step` until it yields a value, the limit passes or a stop is asked for.
pub(crate) fn wait_for<T>(
    stop: &AtomicBool,
    limit: Duration,
    what: &'static str,
    mut step: impl FnMut() -> Result<Option<T>, DiscordError>,
) -> Result<T, DiscordError> {
    let end = Instant::now() + limit;
    loop {
        check_stop(stop)?;
        if let Some(value) = step()? {
            return Ok(value);
        }
        if Instant::now() >= end {
            return Err(DiscordError::Timeout(what));
        }
        thread::sleep(POLL);
    }
}

/// Runs a blocking call (DNS, connect, HTTP) on its own thread. A stop abandons it; the thread ends
/// by itself when the call's own timeout passes.
pub(crate) fn cancellable<T: Send + 'static>(
    stop: &AtomicBool,
    call: impl FnOnce() -> Result<T, DiscordError> + Send + 'static,
) -> Result<T, DiscordError> {
    let (sender, receiver) = mpsc::channel();
    thread::Builder::new()
        .name("discord-io".into())
        .spawn(move || sender.send(call()))
        .map_err(|e| DiscordError::Network(e.to_string()))?;
    loop {
        check_stop(stop)?;
        match receiver.recv_timeout(Duration::from_millis(50)) {
            Ok(result) => return result,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                return Err(DiscordError::Network("a network thread failed".into()))
            }
        }
    }
}
