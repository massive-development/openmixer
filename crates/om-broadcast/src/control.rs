//! The control half: starts and stops the worker and reports on it. Control threads only.

use crate::cancel::Cancel;
use crate::status::Shared;
use crate::tap::BroadcastTap;
use crate::worker::{self, Job};
use crate::{
    BroadcastConfig, BroadcastError, BroadcastState, BroadcastStatus, BroadcastSummary, TrackTags,
};
use om_core::sync::LockExt;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Ring size in samples: two seconds of stereo at 96 kHz.
const RING_SAMPLES: usize = 2 * 96_000 * 2;
/// How long a stop lets a healthy stream send its tail before the socket is cut.
const TAIL_GRACE: Duration = Duration::from_millis(750);
/// Connecting and reconnecting have no tail, so they are not worth waiting for.
const IDLE_GRACE: Duration = Duration::from_millis(50);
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

    /// Sends the queued audio and ends the stream. Never waits for a network timeout: a worker
    /// that does not finish promptly has its socket cut and is left to exit. Harmless when idle.
    pub fn stop(&self) -> BroadcastSummary {
        let mut running = self.running.lock_unpoisoned();
        match running.take() {
            Some(worker) => {
                let grace = match self.shared.state() {
                    BroadcastState::Streaming => TAIL_GRACE,
                    _ => IDLE_GRACE,
                };
                worker.cancel.cancel();
                self.shared.enabled.store(false, Relaxed);
                self.finish(worker, grace);
                self.shared.take_summary()
            }
            None if self.shared.state() == BroadcastState::Error => self.shared.take_summary(),
            None => BroadcastSummary::default(),
        }
    }

    /// The track on air. Kept between broadcasts; cheap to call with the same value.
    pub fn set_track(&self, tags: TrackTags) {
        self.shared.set_tags(tags);
    }

    fn finish(&self, worker: Running, grace: Duration) {
        let deadline = Instant::now() + grace;
        while !worker.handle.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        if worker.handle.is_finished() {
            self.join(worker);
        } else {
            worker.cancel.abandon();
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::time::Instant;

    /// Answers one source with 200 and reads until it leaves.
    fn server() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut chunk = [0u8; 4096];
            let _ = socket.read(&mut chunk);
            let _ = socket.write_all(b"HTTP/1.0 200 OK\r\n\r\n");
            while matches!(socket.read(&mut chunk), Ok(n) if n > 0) {}
        });
        url
    }

    fn until(what: &str, done: impl Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < end, "{what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_worker_abandoned_while_connecting_does_not_mute_the_next_broadcast() {
        let (mut tap, control) = Broadcaster::create();
        tap.prepare(48_000.0);
        let config = BroadcastConfig::new(server(), "/live");
        control.start(&config).unwrap();
        until("on air", || control.state() == BroadcastState::Streaming);

        // The first broadcast's worker, still dialling when it was stopped and abandoned.
        let cancel = Arc::new(Cancel::default());
        cancel.cancel();
        cancel.abandon();
        worker::run(Job {
            shared: Arc::clone(&control.shared),
            endpoint: config.endpoint().unwrap(),
            config,
            rx: Arc::clone(&control.rx),
            cancel,
        });

        tap.process(&[0.5; 480], &[0.5; 480]);
        until("the audio to flow", || control.status().frames == 480);
    }
}
