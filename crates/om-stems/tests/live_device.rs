//! The live service's compute device (metric M9 of the real-time stems design): a device whose
//! network cannot be built falls back to CPU and says why, a device change builds the network
//! again on the worker while registered decks keep being served, and a service started without a
//! device factory refuses a change. The networks are `ControlledInference` fakes.

use om_engine::deck::{Direction, StemWindow};
use om_stems::{
    ControlledInference, Device, DeviceOutcome, InferenceControl, Latency, LiveServiceState,
    LiveStemConfig, LiveStemError, LiveStemService, MemorySource, ModelContract, StemError,
};
use om_testing::wait::{wait_until, DEFAULT_POLL};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

const RATE: f64 = 44_100.0;
const WAIT: Duration = Duration::from_secs(10);
/// Window-level segments: 8,192 model frames every 6,144.
const SEG: usize = 8_192;
const HOP: usize = 6_144;
const SEGMENTS: u32 = 12;

fn contract() -> ModelContract {
    ModelContract {
        segment_samples: SEG,
        ..ModelContract::htdemucs()
    }
}

fn config() -> LiveStemConfig {
    LiveStemConfig {
        fixed_estimate: Some(Duration::ZERO),
        predict_margin: Duration::ZERO,
        ..LiveStemConfig::default()
    }
}

fn track() -> MemorySource {
    let frames = SEG + (SEGMENTS as usize - 1) * HOP;
    let tone = |n: usize| {
        let t = n as f64 / RATE;
        let a = 0.3 * (std::f64::consts::TAU * 1_000.0 * t).sin();
        [a as f32, (0.8 * a) as f32]
    };
    MemorySource::new((0..frames).map(tone).collect::<Vec<_>>(), RATE)
}

/// What the factory was asked for, and the control of every network it built.
#[derive(Clone, Default)]
struct Builds {
    calls: Arc<Mutex<Vec<Device>>>,
    controls: Arc<Mutex<Vec<InferenceControl>>>,
}

impl Builds {
    /// A factory that builds a gated network on CPU only, like a build with no GPU provider.
    fn cpu_only(&self) -> impl FnMut(Device) -> Result<ControlledInference, StemError> + Send {
        let builds = self.clone();
        move |d| {
            builds.lock_calls().push(d);
            if d != Device::Cpu {
                return Err(StemError::Inference(format!("no {d} session here")));
            }
            let (net, control) = ControlledInference::new(Latency::Gate);
            builds.lock_controls().push(control);
            Ok(net)
        }
    }

    fn lock_calls(&self) -> std::sync::MutexGuard<'_, Vec<Device>> {
        self.calls.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn lock_controls(&self) -> std::sync::MutexGuard<'_, Vec<InferenceControl>> {
        self.controls.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn calls(&self) -> Vec<Device> {
        self.lock_calls().clone()
    }

    /// The newest network's control.
    fn latest(&self) -> InferenceControl {
        self.lock_controls().last().cloned().expect("a network")
    }

    /// Opens every gate, so no worker stays stuck in a run.
    fn open_all(&self) {
        for control in self.lock_controls().iter() {
            control.open();
        }
    }
}

/// Opens every gate when dropped, even when an assertion failed.
struct OpenOnDrop(Builds);

impl Drop for OpenOnDrop {
    fn drop(&mut self) {
        self.0.open_all();
    }
}

fn wait_device(service: &LiveStemService, want: impl Fn(&DeviceOutcome) -> bool) -> DeviceOutcome {
    assert!(
        wait_until(WAIT, DEFAULT_POLL, || service
            .device()
            .is_some_and(|o| want(&o))
            && service.state() == LiveServiceState::Ready),
        "the network was never rebuilt: {:?}, {:?}",
        service.device(),
        service.state()
    );
    service.device().expect("an outcome")
}

fn wait_holding(window: &StemWindow, c: u32) {
    assert!(
        wait_until(WAIT, DEFAULT_POLL, || window.contains(c)),
        "the window never held segment {c}"
    );
}

#[test]
fn m9_a_device_that_cannot_build_starts_on_cpu_and_says_why() {
    let builds = Builds::default();
    let _open = OpenOnDrop(builds.clone());
    let service = LiveStemService::start_on(Device::Cuda, builds.cpu_only(), contract(), config());
    let outcome = wait_device(&service, |_| true);
    assert_eq!(builds.calls(), [Device::Cuda, Device::Cpu]);
    assert_eq!(
        (outcome.requested, outcome.used),
        (Device::Cuda, Device::Cpu)
    );
    let reason = outcome.fallback_reason.expect("a reason");
    assert!(reason.contains("no cuda session here"), "{reason}");
}

#[test]
fn a_device_change_rebuilds_the_network_and_keeps_serving_the_decks() {
    let builds = Builds::default();
    let _open = OpenOnDrop(builds.clone());
    let service = LiveStemService::start_on(Device::Cpu, builds.cpu_only(), contract(), config());
    let first = wait_device(&service, |_| true);
    assert_eq!(first, DeviceOutcome::direct(Device::Cpu));

    let deck = match service.register_source(Box::new(track())) {
        Ok(deck) => deck,
        Err(e) => panic!("register: {e}"),
    };
    builds.latest().release(3);
    assert!(wait_until(WAIT, DEFAULT_POLL, || service.stats().separated >= 3));
    assert_eq!(
        service.stats().separated,
        3,
        "the deck's first three segments"
    );

    // The worker is idle (the plan holds three segments), so the change takes effect at once.
    service.set_device(Device::Cuda).expect("rebuildable");
    let moved = wait_device(&service, |o| o.requested == Device::Cuda);
    assert_eq!(builds.calls(), [Device::Cpu, Device::Cuda, Device::Cpu]);
    assert_eq!(moved.used, Device::Cpu);
    assert!(moved.is_fallback());
    assert_eq!(builds.lock_controls().len(), 2, "a new network");

    // The same deck, served by the new network: a seek to segment 7 is separated.
    let grid = *deck.window.grid();
    deck.window
        .publish_reposition(grid.end(6) + 1_000, Direction::Forward);
    builds.latest().release(1);
    wait_holding(&deck.window, 7);
    assert_eq!(service.stats().decks, 1);

    // Asking for the device already set does nothing; another device rebuilds again, stopping
    // the run in progress (segment 8, held at the gate) rather than waiting for it.
    assert!(
        builds.latest().wait_started(2, WAIT),
        "the next run started"
    );
    service.set_device(Device::Cuda).expect("same device");
    service.set_device(Device::Auto).expect("rebuildable");
    let auto = wait_device(&service, |o| o.requested == Device::Auto);
    // This factory has no CUDA, so where `auto` tries it (an `ep-cuda` build) it ends on CPU.
    assert_eq!(auto.used, Device::Cpu);
    assert_eq!(auto.is_fallback(), Device::Cuda.is_wired());
    assert_eq!(service.stats().stopped_runs, 1);
    let mut want = vec![Device::Cpu, Device::Cuda, Device::Cpu];
    if Device::Cuda.is_wired() {
        want.push(Device::Cuda);
    }
    want.push(Device::Cpu);
    assert_eq!(builds.calls(), want, "auto builds once");
}

#[test]
fn a_rebuild_that_fails_everywhere_leaves_the_service_unavailable() {
    let builds = Builds::default();
    let _open = OpenOnDrop(builds.clone());
    let mut first = builds.cpu_only();
    let mut built = false;
    let factory = move |d: Device| {
        if built {
            return Err(StemError::Invalid(format!("model gone on {d}")));
        }
        built = true;
        first(d)
    };
    let service = LiveStemService::start_on(Device::Cpu, factory, contract(), config());
    wait_device(&service, |_| true);
    service.set_device(Device::Cuda).expect("rebuildable");
    assert!(
        wait_until(WAIT, DEFAULT_POLL, || matches!(
            service.state(),
            LiveServiceState::Unavailable(_)
        )),
        "{:?}",
        service.state()
    );
    let LiveServiceState::Unavailable(why) = service.state() else {
        unreachable!()
    };
    assert!(why.contains("model gone on cpu"), "{why}");
    assert_eq!(service.device(), None);
    assert!(matches!(
        service.set_device(Device::Cpu),
        Err(LiveStemError::Unavailable(_))
    ));
}

#[test]
fn a_service_started_without_a_device_factory_refuses_a_change() {
    let (net, control) = ControlledInference::new(Latency::Gate);
    let service = LiveStemService::start(move || Ok(net), contract(), config());
    let outcome = wait_device(&service, |_| true);
    assert_eq!(outcome, DeviceOutcome::direct(Device::Cpu));
    assert!(matches!(
        service.set_device(Device::Cuda),
        Err(LiveStemError::Unavailable(_))
    ));
    control.open();
}
