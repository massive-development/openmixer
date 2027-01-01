//! Laser output in the app: arming, the streaming thread and its status. The protocols, patterns
//! and safety gate are `om_laser`.
//!
//! Nothing is connected or lit until the feature is enabled and [`LaserService::arm`] is called,
//! and arming is never stored. Any error, a changed destination, disabling or app exit disarms;
//! only the operator arms again. This is not a safety system: see `docs/features/laser.md`.

use crate::laser_level::{LaserLevel, Watch};
use om_core::param_id::LaserParam;
use om_core::sync::LockExt;
use om_core::{ParamId, ParamTarget};
use om_laser::{Dac, Gate, LaserError, Limits, Protocol};
use om_ui::preferences::LaserPrefs;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Instant;

pub type LaserConnect =
    Arc<dyn Fn(Protocol, &str) -> Result<Box<dyn Dac>, LaserError> + Send + Sync>;
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LaserPhase {
    #[default]
    Disarmed,
    Connecting,
    Armed,
    /// Disarmed by an error, which `error` names.
    Fault,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct LaserStatus {
    pub phase: LaserPhase,
    pub error: Option<String>,
}

#[derive(Default)]
struct State {
    status: LaserStatus,
    /// Only the stream of this generation may write the status.
    generation: u64,
    /// Whether this generation's device is open, so it may have lit something.
    connected: bool,
}

#[derive(Default)]
struct Shared {
    prefs: Mutex<LaserPrefs>,
    state: Mutex<State>,
}

impl Shared {
    fn set(&self, phase: LaserPhase, error: Option<String>) {
        self.state.lock_unpoisoned().status = LaserStatus { phase, error };
    }

    /// Writes for the stream of `generation`; a stream that was given up on is ignored.
    fn report(&self, generation: u64, phase: LaserPhase, error: Option<String>) {
        let mut state = self.state.lock_unpoisoned();
        if state.generation == generation {
            state.status = LaserStatus { phase, error };
        }
    }

    fn begin(&self) -> u64 {
        let mut state = self.state.lock_unpoisoned();
        state.generation += 1;
        state.connected = false;
        state.status = LaserStatus {
            phase: LaserPhase::Connecting,
            error: None,
        };
        state.generation
    }

    /// False when the stream was given up on while it connected.
    fn connected(&self, generation: u64) -> bool {
        let mut state = self.state.lock_unpoisoned();
        let current = state.generation == generation;
        state.connected |= current;
        current
    }

    /// Gives up on a stream that is still connecting: disarmed at once, nothing to wait for.
    /// False when its device is already open, or it has failed.
    fn abandon(&self) -> bool {
        let mut state = self.state.lock_unpoisoned();
        if state.connected || state.status.phase == LaserPhase::Fault {
            return false;
        }
        state.generation += 1;
        state.status = LaserStatus::default();
        true
    }
}

struct Stream {
    quit: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

#[derive(Default)]
struct Worker {
    stream: Option<Stream>,
    /// A given-up connection attempt that has not returned yet.
    retired: Option<JoinHandle<()>>,
}

pub struct LaserService {
    shared: Arc<Shared>,
    level: LaserLevel,
    connect: Mutex<LaserConnect>,
    worker: Mutex<Worker>,
    closed: AtomicBool,
}

impl LaserService {
    pub fn new(level: LaserLevel, prefs: &LaserPrefs) -> Arc<Self> {
        let shared = Shared::default();
        *shared.prefs.lock_unpoisoned() = prefs.clone();
        Arc::new(Self {
            shared: Arc::new(shared),
            level,
            connect: Mutex::new(Arc::new(om_laser::connect)),
            worker: Mutex::default(),
            closed: AtomicBool::new(false),
        })
    }

    /// Replaces how devices are reached (mock runs and tests).
    pub fn set_connector(&self, connect: LaserConnect) {
        *self.connect.lock_unpoisoned() = connect;
    }

    /// Edits of the figure and tighter limits reach a running stream on its next frame. A new
    /// destination or a looser limit disarms: the operator checked the beam path for the old ones.
    pub fn set_prefs(&self, prefs: &LaserPrefs) {
        let (moved, loosened, disabled) = {
            let current = self.shared.prefs.lock_unpoisoned();
            let moved =
                current.protocol != prefs.protocol || current.host.trim() != prefs.host.trim();
            let disabled = current.enabled && !prefs.enabled;
            (moved, loosens(&current, prefs), disabled)
        };
        // Stopped before the new values are stored, so no frame is drawn with them.
        if moved || disabled {
            self.disarm();
        } else if loosened && self.disarm() {
            self.shared
                .set(LaserPhase::Disarmed, Some(LOOSENED.to_owned()));
        }
        *self.shared.prefs.lock_unpoisoned() = prefs.clone();
    }

    /// Starts output. `confirmed` is the operator's statement that the beam path is clear and a
    /// hardware stop is at hand.
    pub fn arm(&self, confirmed: bool) -> Result<(), String> {
        if !confirmed {
            return Err("Confirm the operator checks before arming.".into());
        }
        let (enabled, protocol, host) = {
            let prefs = self.shared.prefs.lock_unpoisoned();
            (prefs.enabled, prefs.protocol, prefs.host.trim().to_owned())
        };
        if !enabled {
            return Err("Enable laser output first.".into());
        }
        if host.is_empty() {
            return Err("Enter the laser DAC's address first.".into());
        }
        let mut worker = self.worker.lock_unpoisoned();
        // Read under the worker lock, so an arm racing the quit is refused or stopped by it.
        if self.closed.load(Ordering::Acquire) {
            return Err("The app is closing.".into());
        }
        if worker
            .stream
            .as_ref()
            .is_some_and(|s| !s.thread.is_finished() && !s.quit.load(Ordering::Acquire))
        {
            return Ok(());
        }
        // One connection to the device at a time: the new stream waits for the old one.
        let previous = worker
            .retired
            .take()
            .or_else(|| worker.stream.take().map(|s| s.thread));
        let quit = Arc::new(AtomicBool::new(false));
        let (shared, flag) = (Arc::clone(&self.shared), Arc::clone(&quit));
        let level = Arc::clone(&self.level);
        let connect = Arc::clone(&self.connect.lock_unpoisoned());
        let generation = self.shared.begin();
        let thread = std::thread::Builder::new()
            .name("om-laser".into())
            .spawn(move || {
                if let Some(previous) = previous {
                    // Its failure was already given up on.
                    let _ = previous.join();
                }
                if flag.load(Ordering::Acquire) {
                    return;
                }
                let run = connect(protocol, &host)
                    .map_err(|error| error.to_string())
                    .and_then(|mut dac| {
                        if shared.connected(generation) {
                            stream(&shared, generation, &level, dac, &flag)
                        } else {
                            dac.close();
                            Ok(())
                        }
                    });
                match run {
                    Ok(()) => shared.report(generation, LaserPhase::Disarmed, None),
                    Err(error) => {
                        tracing::warn!(%error, "laser disarmed");
                        shared.report(generation, LaserPhase::Fault, Some(error));
                    }
                }
            })
            .map_err(|error| {
                self.shared.set(LaserPhase::Disarmed, None);
                error.to_string()
            })?;
        worker.stream = Some(Stream { quit, thread });
        Ok(())
    }

    /// Tells the output to stop without waiting for it, for control paths that must not block.
    pub fn request_disarm(&self) {
        if let Some(stream) = self.worker.lock_unpoisoned().stream.as_ref() {
            stream.quit.store(true, Ordering::Release);
            if !stream.thread.is_finished() {
                self.shared.abandon();
            }
        }
    }

    /// Disarms: an open device is blanked, stopped and disconnected before this returns. A
    /// connection still being made is not waited for (it closes unlit when it returns). True when
    /// an output was running or connecting until now.
    pub fn disarm(&self) -> bool {
        let mut worker = self.worker.lock_unpoisoned();
        let Some(Stream { quit, thread }) = worker.stream.take() else {
            return false;
        };
        let running = !thread.is_finished();
        quit.store(true, Ordering::Release);
        if running && self.shared.abandon() {
            worker.retired = Some(thread);
        } else if thread.join().is_err() {
            // The device connection closed itself while the thread unwound.
            self.shared
                .set(LaserPhase::Fault, Some("the laser thread failed".into()));
            return false;
        }
        running
    }

    /// Disarms for good: the window is going, so nothing may arm again. Waits for a connection
    /// attempt too, so no thread outlives the app.
    pub fn shutdown(&self) {
        self.closed.store(true, Ordering::Release);
        self.disarm();
        let retired = self.worker.lock_unpoisoned().retired.take();
        if retired.is_some_and(|thread| thread.join().is_err()) {
            tracing::warn!("the laser thread failed");
        }
    }

    pub fn status(&self) -> LaserStatus {
        self.shared.state.lock_unpoisoned().status.clone()
    }
}

/// The `laser.*` target. It can stop the laser and nothing else.
impl ParamTarget for LaserService {
    fn set_param(&self, id: &ParamId, value: f64) -> bool {
        let ParamId::Laser(LaserParam::Disarm) = id else {
            return false;
        };
        if value >= 0.5 {
            self.request_disarm();
        }
        true
    }
}

const STALLED: &str = "the audio engine stopped";

const LOOSENED: &str = "Disarmed: a limit was loosened. Check the beam path and arm again.";

/// Whether `next` lets the beam be brighter or reach further than `now`.
fn loosens(now: &LaserPrefs, next: &LaserPrefs) -> bool {
    next.brightness > now.brightness || next.size > now.size || next.min_height < now.min_height
}

impl Drop for LaserService {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn stream(
    shared: &Shared,
    generation: u64,
    level: &LaserLevel,
    mut dac: Box<dyn Dac>,
    quit: &AtomicBool,
) -> Result<(), String> {
    let started = Instant::now();
    let mut watch = Watch::new(level(), started);
    let mut gate = Gate::default();
    let mut points = Vec::with_capacity(om_laser::FRAME_POINTS);
    let result = loop {
        // Read before the flag: a disarm that precedes new settings is then always seen, so no
        // frame is drawn with them.
        let prefs = shared.prefs.lock_unpoisoned().clone();
        if quit.load(Ordering::Acquire) {
            break Ok(());
        }
        let Some(peak) = watch.level(level(), Instant::now()) else {
            break Err(STALLED.to_owned());
        };
        let limits = Limits {
            brightness: f32::from(prefs.brightness) / 100.0,
            size: f32::from(prefs.size) / 100.0,
            min_height: f32::from(prefs.min_height) / 100.0,
        };
        om_laser::frame(
            prefs.pattern,
            prefs.color,
            started.elapsed().as_secs_f32(),
            peak,
            limits.size,
            limits.min_height,
            &mut points,
        );
        // The pattern's colour is full scale; the gate caps it at the brightness setting.
        gate.apply(&mut points, limits);
        if let Err(error) = dac.send(&points) {
            break Err(error.to_string());
        }
        shared.report(generation, LaserPhase::Armed, None);
    };
    dac.close();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::laser_level::Metered;
    use om_laser::Point;
    use std::sync::atomic::AtomicU64;
    use std::sync::mpsc::{channel, Sender};
    use std::time::Duration;

    #[derive(Default)]
    struct Seen {
        frames: usize,
        brightest: u8,
        /// The brightest channel of the latest frame.
        now: u8,
        closed: bool,
    }

    struct Fake(Arc<Mutex<Seen>>, usize);

    impl Dac for Fake {
        fn send(&mut self, frame: &[Point]) -> Result<(), LaserError> {
            std::thread::sleep(Duration::from_millis(1));
            let mut seen = self.0.lock_unpoisoned();
            seen.frames += 1;
            let brightest = frame.iter().flat_map(|p| p.rgb).max().unwrap_or(0);
            seen.brightest = seen.brightest.max(brightest);
            seen.now = brightest;
            if seen.frames > self.1 {
                return Err(LaserError::Lost);
            }
            Ok(())
        }

        fn close(&mut self) {
            self.0.lock_unpoisoned().closed = true;
        }
    }

    /// A loud meter whose audio blocks advance until `stopped`.
    fn meter(stopped: Arc<AtomicBool>) -> LaserLevel {
        let blocks = AtomicU64::new(0);
        Arc::new(move || {
            let step = u64::from(!stopped.load(Ordering::Acquire));
            Metered {
                peak: 0.8,
                blocks: blocks.fetch_add(step, Ordering::AcqRel),
            }
        })
    }

    fn service(fail_after: usize) -> (Arc<LaserService>, Arc<Mutex<Seen>>) {
        service_with(fail_after, meter(Arc::default()))
    }

    fn service_with(fail_after: usize, level: LaserLevel) -> (Arc<LaserService>, Arc<Mutex<Seen>>) {
        let prefs = LaserPrefs {
            enabled: true,
            host: "dac".into(),
            ..LaserPrefs::default()
        };
        let service = LaserService::new(level, &prefs);
        let seen = Arc::new(Mutex::new(Seen::default()));
        let shared = Arc::clone(&seen);
        service.set_connector(Arc::new(move |_, _| {
            Ok(Box::new(Fake(Arc::clone(&shared), fail_after)) as Box<dyn Dac>)
        }));
        (service, seen)
    }

    fn wait(done: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !done() {
            assert!(Instant::now() < deadline, "timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn nothing_connects_until_armed_with_confirmation() {
        let (service, seen) = service(usize::MAX);
        service.set_prefs(&LaserPrefs {
            enabled: true,
            host: "dac".into(),
            ..LaserPrefs::default()
        });
        assert!(service.arm(false).is_err());
        assert_eq!(seen.lock_unpoisoned().frames, 0);
        assert_eq!(service.status().phase, LaserPhase::Disarmed);
    }

    #[test]
    fn a_disabled_laser_refuses_to_arm() {
        let (service, seen) = service(usize::MAX);
        service.set_prefs(&LaserPrefs {
            host: "dac".into(),
            ..LaserPrefs::default()
        });
        assert!(service.arm(true).is_err());
        assert_eq!(service.status().phase, LaserPhase::Disarmed);
        service.set_prefs(&LaserPrefs {
            enabled: true,
            host: "dac".into(),
            ..LaserPrefs::default()
        });
        assert_eq!(service.status().phase, LaserPhase::Disarmed);
        assert_eq!(seen.lock_unpoisoned().frames, 0);
    }

    #[test]
    fn disabling_while_armed_stops_the_output() {
        let (service, seen) = service(usize::MAX);
        service.arm(true).unwrap();
        wait(|| seen.lock_unpoisoned().frames > 3);
        service.set_prefs(&LaserPrefs {
            host: "dac".into(),
            ..LaserPrefs::default()
        });
        assert_eq!(service.status().phase, LaserPhase::Disarmed);
        assert!(seen.lock_unpoisoned().closed);
        assert!(service.arm(true).is_err());
    }

    #[test]
    fn disarm_and_a_new_destination_close_the_output() {
        let (service, seen) = service(usize::MAX);
        service.arm(true).unwrap();
        wait(|| seen.lock_unpoisoned().brightest > 0);
        service.set_prefs(&LaserPrefs {
            enabled: true,
            host: "other".into(),
            ..LaserPrefs::default()
        });
        assert_eq!(service.status().phase, LaserPhase::Disarmed);
        let seen = seen.lock_unpoisoned();
        assert!(seen.closed);
        assert!(seen.brightest > 0 && seen.brightest <= 25);
    }

    #[test]
    fn shutting_down_closes_the_output_and_refuses_to_arm_again() {
        let (service, seen) = service(usize::MAX);
        service.arm(true).unwrap();
        wait(|| seen.lock_unpoisoned().frames > 3);
        service.shutdown();
        assert_eq!(service.status().phase, LaserPhase::Disarmed);
        assert!(seen.lock_unpoisoned().closed);
        assert!(service.arm(true).is_err());
        assert_eq!(service.status().phase, LaserPhase::Disarmed);
    }

    #[test]
    fn a_stopped_engine_darkens_the_beam_and_then_disarms() {
        let stopped = Arc::new(AtomicBool::new(false));
        let (service, seen) = service_with(usize::MAX, meter(Arc::clone(&stopped)));
        service.arm(true).unwrap();
        wait(|| seen.lock_unpoisoned().now > 0);
        stopped.store(true, Ordering::Release);
        wait(|| seen.lock_unpoisoned().now == 0);
        assert_eq!(
            service.status().phase,
            LaserPhase::Armed,
            "dark, not yet off"
        );
        wait(|| service.status().phase == LaserPhase::Fault);
        assert_eq!(service.status().error.as_deref(), Some(STALLED));
        assert!(seen.lock_unpoisoned().closed);
    }

    #[test]
    fn a_meter_that_never_moves_lights_nothing() {
        let stopped = Arc::new(AtomicBool::new(true));
        let (service, seen) = service_with(usize::MAX, meter(stopped));
        service.arm(true).unwrap();
        wait(|| seen.lock_unpoisoned().frames > 20);
        assert_eq!(seen.lock_unpoisoned().brightest, 0);
    }

    #[test]
    fn the_control_id_disarms_and_no_value_or_id_arms() {
        use om_core::{Namespace, ParameterRouter, ParameterTarget};
        let (service, seen) = service(usize::MAX);
        let router = ParameterRouter::new();
        router.register_typed(Namespace::Laser, service.clone());
        for value in [1.0, 0.0] {
            let _ = router.set_parameter("laser.disarm", value);
            let _ = router.set_parameter("laser.arm", value);
        }
        assert_eq!(service.status().phase, LaserPhase::Disarmed);
        assert_eq!(seen.lock_unpoisoned().frames, 0);
        service.arm(true).unwrap();
        wait(|| seen.lock_unpoisoned().frames > 3);
        let _ = router.set_parameter("laser.disarm", 0.0);
        let _ = router.set_parameter("laser.disarm", f64::NAN);
        let frames = seen.lock_unpoisoned().frames;
        wait(|| seen.lock_unpoisoned().frames > frames + 2);
        assert_eq!(service.status().phase, LaserPhase::Armed);
        let _ = router.set_parameter("laser.disarm", 1.0);
        wait(|| service.status().phase == LaserPhase::Disarmed);
        assert!(seen.lock_unpoisoned().closed);
    }

    fn limits(brightness: u8, size: u8, min_height: i8) -> LaserPrefs {
        LaserPrefs {
            enabled: true,
            host: "dac".into(),
            brightness,
            size,
            min_height,
            ..LaserPrefs::default()
        }
    }

    #[test]
    fn tightening_a_limit_stays_armed() {
        let (service, seen) = service(usize::MAX);
        service.arm(true).unwrap();
        for tighter in [limits(5, 50, 0), limits(5, 30, 0), limits(5, 30, 20)] {
            service.set_prefs(&tighter);
            let frames = seen.lock_unpoisoned().frames;
            wait(|| seen.lock_unpoisoned().frames > frames + 2);
            assert_eq!(service.status().phase, LaserPhase::Armed);
        }
        assert!(!seen.lock_unpoisoned().closed);
    }

    #[test]
    fn loosening_any_limit_disarms() {
        for looser in [limits(11, 50, 0), limits(10, 51, 0), limits(10, 50, -1)] {
            let (service, seen) = service(usize::MAX);
            service.arm(true).unwrap();
            wait(|| seen.lock_unpoisoned().frames > 3);
            service.set_prefs(&looser);
            assert_eq!(service.status().phase, LaserPhase::Disarmed, "{looser:?}");
            assert_eq!(service.status().error.as_deref(), Some(LOOSENED));
            assert!(seen.lock_unpoisoned().closed);
        }
    }

    #[test]
    fn a_looser_limit_while_disarmed_says_nothing() {
        let (service, _) = service(usize::MAX);
        service.set_prefs(&limits(100, 100, -100));
        assert_eq!(service.status(), LaserStatus::default());
    }

    /// A service whose connection attempt lasts until the returned sender is used.
    fn connecting() -> (
        Arc<LaserService>,
        Arc<Mutex<Seen>>,
        Sender<()>,
        Arc<AtomicU64>,
    ) {
        let (service, seen) = service(usize::MAX);
        let (release, wait_for_release) = channel();
        let wait_for_release = Mutex::new(wait_for_release);
        let attempts = Arc::new(AtomicU64::new(0));
        let (shared, started) = (Arc::clone(&seen), Arc::clone(&attempts));
        service.set_connector(Arc::new(move |_, _| {
            if started.fetch_add(1, Ordering::AcqRel) == 0 {
                // Bounded, so a regression fails instead of hanging.
                let _ = wait_for_release
                    .lock_unpoisoned()
                    .recv_timeout(Duration::from_secs(5));
            }
            Ok(Box::new(Fake(Arc::clone(&shared), usize::MAX)) as Box<dyn Dac>)
        }));
        (service, seen, release, attempts)
    }

    #[test]
    fn disarming_while_connecting_does_not_wait_and_never_streams() {
        let (service, seen, release, attempts) = connecting();
        service.arm(true).unwrap();
        wait(|| attempts.load(Ordering::Acquire) == 1);
        let asked = Instant::now();
        assert!(service.disarm());
        assert!(asked.elapsed() < Duration::from_secs(1));
        assert_eq!(service.status(), LaserStatus::default());
        release.send(()).unwrap();
        wait(|| seen.lock_unpoisoned().closed);
        assert_eq!(seen.lock_unpoisoned().frames, 0);
        assert_eq!(service.status(), LaserStatus::default());
    }

    #[test]
    fn the_control_id_shows_disarmed_at_once_while_connecting() {
        let (service, seen, release, attempts) = connecting();
        service.arm(true).unwrap();
        wait(|| attempts.load(Ordering::Acquire) == 1);
        service.request_disarm();
        assert_eq!(service.status(), LaserStatus::default());
        release.send(()).unwrap();
        wait(|| seen.lock_unpoisoned().closed);
        assert_eq!(seen.lock_unpoisoned().frames, 0);
    }

    #[test]
    fn arming_again_waits_for_the_given_up_connection() {
        let (service, seen, release, attempts) = connecting();
        service.arm(true).unwrap();
        wait(|| attempts.load(Ordering::Acquire) == 1);
        service.disarm();
        service.arm(true).unwrap();
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(attempts.load(Ordering::Acquire), 1);
        assert_eq!(service.status().phase, LaserPhase::Connecting);
        release.send(()).unwrap();
        wait(|| service.status().phase == LaserPhase::Armed);
        assert_eq!(attempts.load(Ordering::Acquire), 2);
        assert!(seen.lock_unpoisoned().closed, "the first one");
    }

    #[test]
    fn shutting_down_waits_for_a_connection_attempt() {
        let (service, seen, release, attempts) = connecting();
        service.arm(true).unwrap();
        wait(|| attempts.load(Ordering::Acquire) == 1);
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            release.send(()).unwrap();
        });
        service.shutdown();
        assert!(seen.lock_unpoisoned().closed);
        assert_eq!(seen.lock_unpoisoned().frames, 0);
        releaser.join().unwrap();
    }

    #[test]
    fn a_lost_device_disarms_and_stays_disarmed() {
        let (service, seen) = service(2);
        service.arm(true).unwrap();
        wait(|| service.status().phase == LaserPhase::Fault);
        assert!(seen.lock_unpoisoned().closed);
        let frames = seen.lock_unpoisoned().frames;
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(seen.lock_unpoisoned().frames, frames);
    }
}
