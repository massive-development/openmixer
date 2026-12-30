//! A lost output: noticed, reported and reopened from a control thread with the same engine. Every
//! step runs under the output's lock, so a retry, a choice in Settings and shutdown never overlap.

use super::{Current, OutputSettings, SharedOutput};
use crate::device_choices;
use om_audio::{OutputRequest, StreamHealth};
use std::io;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Time between attempts to reopen a lost device.
pub const RETRY_INTERVAL: Duration = Duration::from_secs(2);
/// How often the control thread looks at the open device.
const POLL: Duration = Duration::from_millis(250);

/// The device being waited for.
pub(super) struct Lost {
    pub(super) setup: Current,
    /// Other devices of its name that were there already; a retry never moves to one of them.
    others: Vec<String>,
    next_try: Instant,
}

impl OutputSettings {
    /// One step of the control thread: notices a lost device and retries it when one is due.
    pub fn tick(&mut self, now: Instant) {
        self.report_health();
        self.note_loss(now);
        self.retry(now);
    }

    /// Logs what the stream's error callback may only flag.
    fn report_health(&mut self) {
        let health = self.health();
        if health.errors > self.seen.errors {
            tracing::warn!(errors = health.errors, "audio stream errors");
        }
        if health.realtime_refused && !self.seen.realtime_refused {
            tracing::warn!("audio thread runs at normal priority");
        }
        self.seen = health;
    }

    pub(super) fn health(&self) -> StreamHealth {
        self.device.as_ref().map(|d| d.health()).unwrap_or_default()
    }

    /// Closes a lost device, keeping the engine, and starts waiting for it.
    pub(super) fn note_loss(&mut self, now: Instant) {
        if !self.health().lost {
            return;
        }
        let Some(setup) = self.current.clone() else {
            return;
        };
        self.close();
        self.wait_for(setup, now);
    }

    pub(super) fn wait_for(&mut self, setup: Current, now: Instant) {
        tracing::warn!(device = %setup.device, "audio device lost; reconnecting");
        let others = self
            .listing
            .iter()
            .filter(|d| d.name == setup.device && d.id != setup.device_id)
            .map(|d| d.id.clone())
            .collect();
        self.lost = Some(Lost {
            setup,
            others,
            next_try: now + RETRY_INTERVAL,
        });
    }

    fn retry(&mut self, now: Instant) {
        let Some(lost) = self.lost.as_mut().filter(|lost| now >= lost.next_try) else {
            return;
        };
        lost.next_try = now + RETRY_INTERVAL;
        let (setup, others) = (lost.setup.clone(), lost.others.clone());
        // Only twins need the list, which probes every device.
        if !others.is_empty() && !self.is_back(&setup, &others) {
            return;
        }
        let request = OutputRequest {
            channels: Some(setup.channels),
            ..setup.request()
        };
        if self.open(&request).is_ok() {
            tracing::info!(device = %setup.device, "audio device is back");
            self.lost = None;
        }
    }

    /// Whether the lost device itself is listed again, not merely another one of its name.
    fn is_back(&mut self, setup: &Current, others: &[String]) -> bool {
        self.list(setup.host.clone());
        let id = Some(&*setup.device_id).filter(|id| !id.is_empty());
        device_choices::find(&self.listing, id, &setup.device)
            .is_some_and(|d| !others.contains(&d.id))
    }
}

/// The control thread that keeps an output alive. Stops and joins when dropped.
pub struct OutputWatch {
    stop: Option<mpsc::Sender<()>>,
    handle: Option<JoinHandle<()>>,
}

impl OutputWatch {
    pub fn start(output: SharedOutput) -> io::Result<Self> {
        let (stop, stopped) = mpsc::channel();
        let handle = std::thread::Builder::new()
            .name("openmixer-audio-watch".to_owned())
            .spawn(move || {
                while stopped.recv_timeout(POLL) == Err(RecvTimeoutError::Timeout) {
                    output.lock().tick(Instant::now());
                }
            })?;
        Ok(Self {
            stop: Some(stop),
            handle: Some(handle),
        })
    }
}

impl Drop for OutputWatch {
    fn drop(&mut self) {
        self.stop = None;
        if let Some(handle) = self.handle.take() {
            // A panicked watcher has nothing left to clean up.
            let _ = handle.join();
        }
    }
}
