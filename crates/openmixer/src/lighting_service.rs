//! WLED lighting in the app: what the output is asked to do, its lifecycle and its status. The
//! protocols are `om_lighting`, the audio comes from the engine's lighting tap, and `worker` sends
//! the frames.
//!
//! Nothing is bound or sent until the output is turned on. Stopping joins a thread that first tells
//! the device to let go, so a short-lived helper thread does the work and follows the latest request.
//! The device's config is written only on request: [`LightingService::setup_audio_sync`] or
//! [`LightingService::start_setup_audio_sync`].

mod control;
mod demo;
mod device;
mod discovery;
mod output;
mod setup;
#[cfg(test)]
mod tests;
mod worker;

pub use discovery::{DiscoveryState, LightingDiscovery};

use control::Overrides;
use discovery::Finder;
use om_core::sync::LockExt;
use om_lighting::{LightingFeed, BAND_COUNT, NOTIFIER_PORT};
use om_ui::preferences::LightingPrefs;
use om_ui::settings::LightingHost;
use setup::Setup;
use std::sync::atomic::AtomicU64;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

/// Longest wait for the output to stop when the app exits.
const SHUTDOWN_WAIT: Duration = Duration::from_secs(5);

/// Where the output is in its life.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LightingPhase {
    #[default]
    Stopped,
    /// On, and nothing sent yet.
    Starting,
    Streaming,
    /// On, but nothing can be sent; `last_error` says why.
    Failed,
}

/// What is being sent; `Auto` has resolved to one of these.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EffectiveLightingMode {
    #[default]
    Off,
    /// Sound sync for WLED's own effects.
    WledEffects,
    /// Pixels drawn here, over DDP.
    Pixels,
}

/// How the last request to set up audio sync went.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LightingSetupState {
    /// None since the host or port last changed, or a failure the device has since outgrown.
    #[default]
    Idle,
    Running,
    /// The device saved the settings and answered afterwards; `audio_sync_ready` says whether it
    /// is listening yet.
    Succeeded,
    /// `last_error` says why.
    Failed,
}

/// One look at the output, for the settings page.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct LightingStatus {
    pub phase: LightingPhase,
    pub effective_mode: EffectiveLightingMode,
    pub device_name: String,
    pub firmware: String,
    /// 0 = unknown.
    pub device_leds: u16,
    /// The last look at the device over HTTP answered.
    pub reachable: bool,
    pub audio_sync_ready: bool,
    pub setup: LightingSetupState,
    /// The device says someone is streaming to it.
    pub live: bool,
    pub live_mode: String,
    pub live_source: String,
    pub frames_sent: u64,
    pub last_error: Option<String>,
    pub band_levels: [u8; BAND_COUNT],
    pub level: u8,
    pub discovery: LightingDiscovery,
}

/// What the service and its threads share.
struct Shared {
    feed: LightingFeed,
    prefs: Mutex<LightingPrefs>,
    status: Mutex<LightingStatus>,
    control: Mutex<Control>,
    /// Signalled when the helper thread has nothing left to do.
    settled: Condvar,
    /// Bumped to have the device looked at again at once.
    refresh: AtomicU64,
    setup: Mutex<Setup>,
    /// Where the packet that ends realtime mode goes.
    notifier_port: u16,
    overrides: Mutex<Overrides>,
    discovery: Mutex<LightingDiscovery>,
    finder: Mutex<Finder>,
}

#[derive(Default)]
struct Control {
    /// The output should be running.
    wanted: bool,
    /// A helper thread is bringing the worker in line.
    busy: bool,
    worker: Option<Worker>,
}

struct Worker {
    /// Dropping it stops the worker.
    stop: Sender<()>,
    thread: JoinHandle<()>,
}

/// The lighting output plus its live settings.
pub struct LightingService {
    shared: Arc<Shared>,
}

impl LightingService {
    /// Nothing runs until [`Self::start_if_enabled`] or [`Self::set_enabled`].
    pub fn new(feed: LightingFeed, prefs: &LightingPrefs) -> Arc<Self> {
        Self::with_notifier_port(feed, prefs, NOTIFIER_PORT)
    }

    fn with_notifier_port(
        feed: LightingFeed,
        prefs: &LightingPrefs,
        notifier_port: u16,
    ) -> Arc<Self> {
        let shared = Shared {
            feed,
            prefs: Mutex::new(prefs.clone()),
            status: Mutex::default(),
            control: Mutex::default(),
            settled: Condvar::new(),
            refresh: AtomicU64::new(0),
            setup: Mutex::default(),
            notifier_port,
            overrides: Mutex::default(),
            discovery: Mutex::default(),
            finder: Mutex::new(discovery::mdns_finder()),
        };
        Arc::new(Self {
            shared: Arc::new(shared),
        })
    }

    /// Call once at start-up.
    pub fn start_if_enabled(&self) {
        if self.shared.prefs.lock_unpoisoned().enabled {
            self.set_enabled(true);
        }
    }

    /// Turns the output on or off for this session; the stored setting is not changed.
    pub fn set_enabled(&self, on: bool) {
        let mut control = self.shared.control.lock_unpoisoned();
        control.wanted = on;
        if control.busy || control.wanted == control.worker.is_some() {
            return;
        }
        control.busy = true;
        drop(control);
        let shared = Arc::clone(&self.shared);
        let spawned = std::thread::Builder::new()
            .name("om-lighting-control".into())
            .spawn(move || shared.follow_requests());
        if let Err(error) = spawned {
            self.shared.control.lock_unpoisoned().busy = false;
            self.shared.fail(error.to_string());
        }
    }

    /// Settings edits reach a running output on its next frame. A changed `enabled` also starts or
    /// stops it.
    pub fn set_prefs(&self, prefs: &LightingPrefs) {
        let was = {
            let mut current = self.shared.prefs.lock_unpoisoned();
            std::mem::replace(&mut *current, prefs.clone())
        };
        self.shared
            .overrides
            .lock_unpoisoned()
            .settled_by(&was, prefs);
        let moved = was.host.trim() != prefs.host.trim();
        if moved || was.sync_port != prefs.sync_port {
            // What the last setup and the last error said was about another device or port.
            self.shared.forget_setup();
            let mut status = self.shared.status.lock_unpoisoned();
            status.last_error = None;
            if moved {
                device::forget_device(&mut status);
            }
        }
        if was.enabled != prefs.enabled {
            self.set_enabled(prefs.enabled);
        }
    }

    /// The output was asked to run (it may still be starting, or have failed to).
    pub fn is_enabled(&self) -> bool {
        self.shared.control.lock_unpoisoned().wanted
    }

    pub fn status(&self) -> LightingStatus {
        let (setup, setup_error) = {
            let setup = self.shared.setup.lock_unpoisoned();
            (setup.state, setup.error.clone())
        };
        let mut status = self.shared.status.lock_unpoisoned().clone();
        status.setup = setup;
        status.discovery = self.shared.discovery.lock_unpoisoned().clone();
        status.last_error = setup_error.or(status.last_error);
        status
    }

    /// Writes the device's config so that it listens for sound sync, then reads it back. Only for
    /// an explicit user action. Blocks for the HTTP requests, two seconds each at most.
    pub fn setup_audio_sync(&self) -> Result<LightingStatus, String> {
        let request = self.shared.new_setup()?;
        self.shared.run_setup(&request)?;
        Ok(self.status())
    }

    /// [`Self::setup_audio_sync`] on its own thread, for callers that must not block. `Ok` means
    /// the request was started, not that the device accepted it; [`Self::status`] tells.
    pub fn start_setup_audio_sync(&self) -> Result<(), String> {
        let request = self.shared.new_setup()?;
        let shared = Arc::clone(&self.shared);
        let ticket = request.ticket;
        std::thread::Builder::new()
            .name("om-lighting-setup".into())
            .spawn(move || {
                if let Err(error) = shared.run_setup(&request) {
                    tracing::warn!(%error, "lighting audio sync setup");
                }
            })
            .map(drop)
            .map_err(|error| {
                let error = error.to_string();
                self.shared.finish_setup(ticket, Err(&error));
                error
            })
    }

    /// Waits for starts and stops to finish; false when `timeout` passed first.
    pub fn wait_settled(&self, timeout: Duration) -> bool {
        let control = self.shared.control.lock_unpoisoned();
        let waited = self
            .shared
            .settled
            .wait_timeout_while(control, timeout, |c| c.busy);
        !waited.unwrap_or_else(|p| p.into_inner()).1.timed_out()
    }

    /// Stops the output and waits for it, so the device is released before the app exits.
    pub fn shutdown(&self) {
        self.set_enabled(false);
        if !self.wait_settled(SHUTDOWN_WAIT) {
            tracing::warn!("the lighting output did not stop in time");
        }
    }
}

impl Drop for LightingService {
    fn drop(&mut self) {
        self.set_enabled(false);
    }
}

impl Shared {
    fn follow_requests(self: Arc<Self>) {
        loop {
            let stopping = {
                let mut control = self.control.lock_unpoisoned();
                if control.wanted == control.worker.is_some() {
                    control.busy = false;
                    break;
                }
                control.worker.take()
            };
            match stopping {
                Some(worker) => self.stop(worker),
                None => self.start(),
            }
        }
        self.settled.notify_all();
    }

    fn start(self: &Arc<Self>) {
        *self.status.lock_unpoisoned() = LightingStatus {
            phase: LightingPhase::Starting,
            ..LightingStatus::default()
        };
        let (stop, stopped) = mpsc::channel();
        let shared = Arc::clone(self);
        let spawned = std::thread::Builder::new()
            .name("om-lighting".into())
            .spawn(move || worker::run(&shared, &stopped));
        let mut control = self.control.lock_unpoisoned();
        match spawned {
            Ok(thread) => control.worker = Some(Worker { stop, thread }),
            Err(error) => {
                control.wanted = false;
                drop(control);
                self.fail(error.to_string());
            }
        }
    }

    fn stop(&self, worker: Worker) {
        drop(worker.stop);
        if worker.thread.join().is_err() {
            tracing::warn!("the lighting worker panicked");
            self.feed.set_enabled(false);
        }
        let mut status = self.status.lock_unpoisoned();
        status.phase = LightingPhase::Stopped;
        status.effective_mode = EffectiveLightingMode::Off;
        status.band_levels = [0; BAND_COUNT];
        status.level = 0;
        status.live = false;
        status.last_error = None;
    }

    fn fail(&self, error: String) {
        tracing::warn!(%error, "lighting");
        let mut status = self.status.lock_unpoisoned();
        status.phase = LightingPhase::Failed;
        status.last_error = Some(error);
    }
}

/// Lets the Lighting page push edits into the service.
pub struct AppLightingHost(pub Arc<LightingService>);

impl LightingHost for AppLightingHost {
    fn apply(&mut self, prefs: &LightingPrefs) {
        self.0.set_prefs(prefs);
    }

    fn set_enabled(&mut self, on: bool) {
        self.0.set_enabled(on);
    }
}
