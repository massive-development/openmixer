//! Live stems in the app (Todo 58): the states and their reasons, the benchmark cache and a device
//! change, the runtime step down, the offline hold, and the host's mock. Every network is a
//! `ControlledInference` (no model, no ONNX Runtime, nothing downloaded).

use om_stems::{
    ControlledInference, Device, Latency, LiveTier, LiveTierCatalog, ModelContract, ModelManifest,
    StemError, TierModel, TierPolicy, TierPreference,
};
use om_testing::wait::{wait_until, DEFAULT_POLL};
use om_ui::stems::{LiveStemProvider, LiveStemsState, LiveUnavailable, StemHost};
use openmixer::library_smoke::write_wav;
use openmixer::live_setup::{mock_setup, BoxedNet, LiveSettings, LiveSetup, NetworkFactory};
use openmixer::live_stems::LiveStems;
use openmixer::stems_host::StemsHost;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(20);
const GIB: u64 = 1024 * 1024 * 1024;

/// A short segment, so each run is quick.
fn manifest(id: &str) -> ModelManifest {
    ModelManifest {
        id: id.into(),
        url: String::new(),
        sha256: format!("sha-{id}"),
        size_bytes: 0,
        license_name: "MIT".into(),
        license_text: String::new(),
        contract: Some(ModelContract {
            segment_samples: 8_192,
            ..ModelContract::htdemucs()
        }),
    }
}

fn tier(id: &str, rank: u32) -> LiveTier {
    LiveTier {
        id: id.into(),
        rank,
        model: TierModel::Hosted(Box::new(manifest(id))),
    }
}

/// Every network build, by device; a network on anything but CPU fails when `cpu_only`.
#[derive(Default)]
struct Builds {
    devices: Mutex<Vec<Device>>,
    count: AtomicUsize,
}

impl Builds {
    fn devices(&self) -> Vec<Device> {
        self.devices.lock().unwrap().clone()
    }
}

fn network(builds: &Arc<Builds>, cpu_only: bool, fail: bool) -> NetworkFactory {
    let builds = Arc::clone(builds);
    Arc::new(move |_, _, device| {
        builds.devices.lock().unwrap().push(device);
        builds.count.fetch_add(1, Ordering::SeqCst);
        if fail {
            return Err(StemError::Inference("no model session here".into()));
        }
        if cpu_only && device != Device::Cpu {
            return Err(StemError::Inference(format!("no {device} provider")));
        }
        let (net, _) = ControlledInference::new(Latency::Delay(Duration::from_millis(2)));
        Ok(BoxedNet(Box::new(net)))
    })
}

fn setup(catalog: LiveTierCatalog, net: NetworkFactory) -> LiveSetup {
    let mut setup = mock_setup();
    setup.catalog = catalog;
    setup.network = net;
    setup.check_every = Duration::from_secs(3_600);
    setup
}

fn one_tier() -> LiveTierCatalog {
    LiveTierCatalog::new(vec![tier("full", 3)]).unwrap()
}

fn settings(device: Device) -> LiveSettings {
    LiveSettings {
        on: true,
        device,
        tier: TierPreference::Automatic,
    }
}

/// Waits until the state is no longer starting, and returns it.
fn settled(live: &LiveStems) -> LiveStemsState {
    assert!(
        wait_until(WAIT, DEFAULT_POLL, || live.state()
            != LiveStemsState::Starting),
        "live stems never left starting"
    );
    live.state()
}

fn unavailable(state: LiveStemsState) -> LiveUnavailable {
    match state {
        LiveStemsState::Unavailable(why) => why,
        other => panic!("expected unavailable, got {other:?}"),
    }
}

fn track(dir: &Path) -> PathBuf {
    let path = dir.join("track.wav");
    write_wav(&path, 220.0).unwrap();
    path
}

#[test]
fn off_by_setting_starts_nothing_and_on_becomes_ready() {
    let builds = Arc::new(Builds::default());
    let live = LiveStems::new(setup(one_tier(), network(&builds, true, false)));
    assert_eq!(live.state(), LiveStemsState::Off);
    live.apply(LiveSettings {
        on: false,
        ..settings(Device::Cpu)
    });
    assert_eq!(live.state(), LiveStemsState::Off);
    assert_eq!(
        builds.count.load(Ordering::SeqCst),
        0,
        "no benchmark when off"
    );
    live.apply(settings(Device::Cpu));
    let LiveStemsState::Ready(ready) = settled(&live) else {
        panic!("not ready: {:?}", live.state());
    };
    assert_eq!(
        (ready.tier.as_str(), ready.device.as_str()),
        ("full", "cpu")
    );
    assert!(ready.notes.is_empty(), "{:?}", ready.notes);
    live.apply(LiveSettings {
        on: false,
        ..settings(Device::Cpu)
    });
    assert_eq!(live.state(), LiveStemsState::Off);
}

#[test]
fn a_refused_gate_is_unavailable_with_its_reason_and_starts_once_it_clears() {
    let builds = Arc::new(Builds::default());
    let answer = Arc::new(Mutex::new(Err(LiveUnavailable::LicenceNotAccepted)));
    let mut s = setup(one_tier(), network(&builds, true, false));
    let gate = Arc::clone(&answer);
    s.gate = Arc::new(move || gate.lock().unwrap().clone());
    let live = LiveStems::new(s);
    live.apply(settings(Device::Cpu));
    assert_eq!(
        unavailable(settled(&live)),
        LiveUnavailable::LicenceNotAccepted
    );
    assert_eq!(
        builds.count.load(Ordering::SeqCst),
        0,
        "nothing measured, nothing downloaded"
    );
    *answer.lock().unwrap() = Ok(());
    assert!(
        wait_until(WAIT, Duration::from_millis(50), || live.state().is_ready()),
        "an accepted licence and an install start live stems: {:?}",
        live.state()
    );
}

#[test]
fn below_sixteen_gigabytes_with_only_the_full_tier_hosted_is_below_minimum_memory() {
    let builds = Arc::new(Builds::default());
    let mut s = setup(one_tier(), network(&builds, true, false));
    s.total_memory = Some(8 * GIB);
    let live = LiveStems::new(s);
    live.apply(settings(Device::Cpu));
    assert!(matches!(
        unavailable(settled(&live)),
        LiveUnavailable::BelowMinimumMemory { .. }
    ));
    assert_eq!(
        builds.count.load(Ordering::SeqCst),
        0,
        "the full model is never loaded"
    );
}

#[test]
fn below_sixteen_gigabytes_the_half_tier_runs_when_hosted() {
    let builds = Arc::new(Builds::default());
    let catalog = LiveTierCatalog::new(vec![tier("full", 3), tier("short-segment", 2)]).unwrap();
    let mut s = setup(catalog, network(&builds, true, false));
    s.total_memory = Some(8 * GIB);
    let live = LiveStems::new(s);
    live.apply(settings(Device::Cpu));
    let LiveStemsState::Ready(ready) = settled(&live) else {
        panic!("not ready: {:?}", live.state());
    };
    assert_eq!(ready.tier, "short-segment");
    assert_eq!(live.offered_tiers(), ["short-segment"]);
}

#[test]
fn too_slow_and_a_broken_network_are_unavailable_with_reasons() {
    let builds = Arc::new(Builds::default());
    let mut s = setup(one_tier(), network(&builds, true, false));
    s.policy = TierPolicy {
        utilisation: 1e-6,
        ..TierPolicy::default()
    };
    let slow = LiveStems::new(s);
    slow.apply(settings(Device::Cpu));
    match unavailable(settled(&slow)) {
        LiveUnavailable::TooSlow(why) => assert!(why.contains("too slowly"), "{why}"),
        other => panic!("expected too slow, got {other:?}"),
    }
    let broken = LiveStems::new(setup(one_tier(), network(&builds, true, true)));
    broken.apply(settings(Device::Cpu));
    match unavailable(settled(&broken)) {
        LiveUnavailable::Failed(why) => assert!(why.contains("no model session"), "{why}"),
        other => panic!("expected a failure, got {other:?}"),
    }
}

#[test]
fn a_device_that_fails_falls_back_to_cpu_with_a_note() {
    let builds = Arc::new(Builds::default());
    let live = LiveStems::new(setup(one_tier(), network(&builds, true, false)));
    live.apply(settings(Device::Cuda));
    let LiveStemsState::Ready(ready) = settled(&live) else {
        panic!("not ready: {:?}", live.state());
    };
    assert_eq!(ready.device, "cpu");
    assert!(
        ready
            .notes
            .iter()
            .any(|n| n.starts_with("cuda unavailable")),
        "{:?}",
        ready.notes
    );
    let devices = builds.devices();
    assert_eq!(devices.first(), Some(&Device::Cuda), "{devices:?}");
    assert!(devices.contains(&Device::Cpu));
}

#[test]
fn the_benchmark_is_cached_and_measured_again_on_a_device_change() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join(om_stems::LIVE_BENCH_FILE);
    let builds = Arc::new(Builds::default());
    let mut s = setup(one_tier(), network(&builds, true, false));
    s.bench_file = Some(file.clone());
    let first = LiveStems::new(s.clone());
    first.apply(settings(Device::Cpu));
    assert!(settled(&first).is_ready());
    first.stop();
    assert!(file.is_file(), "live-bench.json written");
    let measured = builds.count.load(Ordering::SeqCst);
    assert!(
        measured >= 2,
        "benchmark and service each build: {measured}"
    );

    let second = LiveStems::new(s);
    second.apply(settings(Device::Cpu));
    assert!(settled(&second).is_ready());
    assert!(
        wait_until(WAIT, DEFAULT_POLL, || builds.count.load(Ordering::SeqCst)
            > measured),
        "the service builds its network"
    );
    assert_eq!(
        builds.count.load(Ordering::SeqCst),
        measured + 1,
        "a cached result builds only the service's network"
    );
    second.apply(settings(Device::Cuda));
    assert!(settled(&second).is_ready());
    assert!(
        builds
            .devices()
            .iter()
            .filter(|d| **d == Device::Cuda)
            .count()
            >= 1,
        "a device change measures again on the new device"
    );
}

#[test]
fn testing_the_speed_again_measures_past_the_stored_result() {
    let dir = tempfile::tempdir().unwrap();
    let builds = Arc::new(Builds::default());
    let mut s = setup(one_tier(), network(&builds, true, false));
    s.bench_file = Some(dir.path().join(om_stems::LIVE_BENCH_FILE));
    let live = LiveStems::new(s);
    live.apply(settings(Device::Cpu));
    assert!(settled(&live).is_ready());
    assert!(wait_until(WAIT, DEFAULT_POLL, || builds
        .count
        .load(Ordering::SeqCst)
        >= 2));
    let before = builds.count.load(Ordering::SeqCst);
    live.remeasure();
    assert!(settled(&live).is_ready());
    // A cached start builds only the service's network; a fresh one benchmarks first.
    assert!(
        wait_until(WAIT, DEFAULT_POLL, || builds.count.load(Ordering::SeqCst)
            >= before + 2),
        "measured again: {} builds after {before}",
        builds.count.load(Ordering::SeqCst)
    );
    live.apply(LiveSettings {
        on: false,
        ..settings(Device::Cpu)
    });
    let off = builds.count.load(Ordering::SeqCst);
    live.remeasure();
    assert_eq!(live.state(), LiveStemsState::Off, "off stays off");
    assert_eq!(builds.count.load(Ordering::SeqCst), off);
}

#[test]
fn registered_decks_hold_offline_jobs_and_unregister_releases_them() {
    let dir = tempfile::tempdir().unwrap();
    let builds = Arc::new(Builds::default());
    let live = LiveStems::new(setup(one_tier(), network(&builds, true, false)));
    live.apply(settings(Device::Cpu));
    assert!(settled(&live).is_ready());
    assert!(!live.holds_offline(), "no deck, no hold");
    let registration = live.register(&track(dir.path())).expect("registers");
    assert!(
        wait_until(WAIT, DEFAULT_POLL, || live.holds_offline()),
        "a live deck holds offline jobs"
    );
    live.unregister(registration.id);
    assert!(
        wait_until(WAIT, DEFAULT_POLL, || !live.holds_offline()),
        "unregistered: offline jobs run again"
    );
}

#[test]
fn a_registration_stops_being_live_when_live_stems_restart_or_stop() {
    let dir = tempfile::tempdir().unwrap();
    let path = track(dir.path());
    let builds = Arc::new(Builds::default());
    let live = LiveStems::new(setup(one_tier(), network(&builds, true, false)));
    live.apply(settings(Device::Cpu));
    assert!(settled(&live).is_ready());
    let first = live.register(&path).expect("registers");
    assert!(live.is_live(first.id));

    live.remeasure();
    assert!(!live.is_live(first.id), "a restart drops it");
    assert!(settled(&live).is_ready());
    assert!(!live.is_live(first.id), "and it stays dropped");

    let second = live.register(&path).expect("registers");
    live.apply(LiveSettings {
        on: false,
        ..settings(Device::Cpu)
    });
    assert!(!live.is_live(second.id), "switched off");
}

#[test]
fn a_tier_that_cannot_keep_up_steps_down_at_the_next_load_then_stops() {
    let dir = tempfile::tempdir().unwrap();
    let path = track(dir.path());
    let builds = Arc::new(Builds::default());
    let catalog = LiveTierCatalog::new(vec![tier("full", 3), tier("short-segment", 2)]).unwrap();
    let mut s = setup(catalog, network(&builds, true, false));
    // The worker predicts with 10 s per segment: far too slow for its 0.14 s hop.
    s.service.fixed_estimate = Some(Duration::from_secs(10));
    let live = LiveStems::new(s);
    live.apply(settings(Device::Cpu));
    assert!(settled(&live).is_ready());
    let deck = live.register(&path).expect("registers");
    assert!(wait_until(WAIT, DEFAULT_POLL, || live.holds_offline()));
    for _ in 0..3 {
        live.check_load();
    }
    let LiveStemsState::Ready(ready) = live.state() else {
        panic!("still ready on the old tier: {:?}", live.state());
    };
    assert_eq!(ready.tier, "full");
    assert!(
        ready
            .notes
            .iter()
            .any(|n| n.contains("tier short-segment from the next load")),
        "{:?}",
        ready.notes
    );
    // A deck stays loaded: the waiting step is not judged again, so nothing stops.
    for _ in 0..12 {
        live.check_load();
    }
    assert!(live.state().is_ready(), "{:?}", live.state());
    live.unregister(deck.id);
    assert!(wait_until(WAIT, DEFAULT_POLL, || !live.holds_offline()));
    let deck = live.register(&path).expect("registers on the lower tier");
    let LiveStemsState::Ready(ready) = live.state() else {
        panic!("not ready: {:?}", live.state());
    };
    assert_eq!(ready.tier, "short-segment");
    assert!(wait_until(WAIT, DEFAULT_POLL, || live.holds_offline()));
    for _ in 0..6 {
        live.check_load();
    }
    match live.state() {
        LiveStemsState::Unavailable(LiveUnavailable::TooSlow(why)) => {
            assert!(why.contains("cannot keep up"), "{why}");
        }
        other => panic!("no tier left should stop live stems: {other:?}"),
    }
    assert!(!live.is_live(deck.id), "the deck is handed back");
    assert!(live.register(&path).is_err());
    live.unregister(deck.id);
}

fn library_in(dir: &Path) -> String {
    dir.join("db")
        .join("library.db")
        .to_string_lossy()
        .into_owned()
}

#[test]
fn the_hosts_mock_becomes_ready_and_follows_the_settings_page() {
    let dir = tempfile::tempdir().unwrap();
    let mut host = StemsHost::new(true, library_in(dir.path()), None, false);
    assert_eq!(
        host.live_state(),
        LiveStemsState::Off,
        "nothing before start"
    );
    host.start_live(settings(Device::Auto), None);
    assert!(
        wait_until(WAIT, DEFAULT_POLL, || host.live_state().is_ready()),
        "{:?}",
        host.live_state()
    );
    assert_eq!(host.live_tiers(), ["full"]);
    host.set_live(false);
    assert_eq!(host.live_state(), LiveStemsState::Off);
    host.set_live(true);
    assert!(wait_until(WAIT, DEFAULT_POLL, || host
        .live_state()
        .is_ready()));
    let registration = host
        .live_provider()
        .register(&track(dir.path()))
        .expect("the mock separates");
    host.live_provider().unregister(registration.id);
}

#[test]
fn without_a_model_the_host_says_why_live_stems_are_unavailable() {
    let dir = tempfile::tempdir().unwrap();
    let mut host = StemsHost::new(false, library_in(dir.path()), None, false);
    host.start_live(settings(Device::Auto), None);
    assert!(wait_until(WAIT, DEFAULT_POLL, || host.live_state()
        != LiveStemsState::Starting));
    match host.live_state() {
        // A build without ONNX says that first; with it, the missing manifest.
        LiveStemsState::Unavailable(LiveUnavailable::NoOnnxBuild) if !cfg!(feature = "onnx") => {}
        LiveStemsState::Unavailable(LiveUnavailable::ModelNotInstalled(why)) => {
            assert!(why.contains("manifest"), "{why}");
        }
        other => panic!("unexpected {other:?}"),
    }
    assert!(host.live_provider().register(&track(dir.path())).is_err());
}
