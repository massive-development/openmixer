//! The live service drops its network after `LiveStemConfig::sleep_after` with nothing to separate
//! (the session's memory goes with it) and builds it again for the next segment a deck needs. The
//! networks are `ControlledInference` fakes that finish at once.

use om_engine::deck::Direction;
use om_stems::{
    ControlledInference, Device, DeviceOutcome, Latency, LiveServiceState, LiveStemConfig,
    LiveStemDeck, LiveStemService, MemorySource, ModelContract, RunStop, SegmentInput,
    SegmentOutput, StemError, StemInference,
};
use om_testing::wait::{wait_until, DEFAULT_POLL};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::Arc;
use std::time::Duration;

const RATE: f64 = 44_100.0;
const WAIT: Duration = Duration::from_secs(10);
/// Window-level segments: 8,192 model frames every 6,144.
const SEG: usize = 8_192;
const HOP: usize = 6_144;
const SEGMENTS: u32 = 12;
const SLEEP_AFTER: Duration = Duration::from_millis(50);

fn contract() -> ModelContract {
    ModelContract {
        segment_samples: SEG,
        ..ModelContract::htdemucs()
    }
}

fn config(sleep_after: Option<Duration>) -> LiveStemConfig {
    LiveStemConfig {
        fixed_estimate: Some(Duration::ZERO),
        predict_margin: Duration::ZERO,
        sleep_after,
        ..LiveStemConfig::default()
    }
}

fn track() -> MemorySource {
    let frames = SEG + (SEGMENTS as usize - 1) * HOP;
    let tone = |n: usize| {
        let a = 0.3 * (std::f64::consts::TAU * 1_000.0 * n as f64 / RATE).sin();
        [a as f32, (0.8 * a) as f32]
    };
    MemorySource::new((0..frames).map(tone).collect::<Vec<_>>(), RATE)
}

/// Networks built and dropped so far.
#[derive(Clone, Default)]
struct Counts {
    built: Arc<AtomicUsize>,
    dropped: Arc<AtomicUsize>,
}

impl Counts {
    fn factory(&self) -> impl FnMut(Device) -> Result<Counted, StemError> + Send + 'static {
        let counts = self.clone();
        move |_| {
            counts.built.fetch_add(1, SeqCst);
            Ok(Counted {
                net: ControlledInference::new(Latency::Delay(Duration::ZERO)).0,
                dropped: Arc::clone(&counts.dropped),
            })
        }
    }

    fn built(&self) -> usize {
        self.built.load(SeqCst)
    }

    fn dropped(&self) -> usize {
        self.dropped.load(SeqCst)
    }
}

/// A fake network that counts its drops, standing in for a session's memory being freed.
struct Counted {
    net: ControlledInference,
    dropped: Arc<AtomicUsize>,
}

impl StemInference for Counted {
    fn run(
        &mut self,
        input: &SegmentInput<'_>,
        output: &mut SegmentOutput,
    ) -> Result<(), StemError> {
        self.net.run(input, output)
    }

    fn stopper(&self) -> Option<Arc<dyn RunStop>> {
        self.net.stopper()
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        self.dropped.fetch_add(1, SeqCst);
    }
}

fn wait_state(service: &LiveStemService, want: &LiveServiceState) {
    assert!(
        wait_until(WAIT, DEFAULT_POLL, || service.state() == *want),
        "never {want:?}: {:?}",
        service.state()
    );
}

fn register(service: &LiveStemService) -> LiveStemDeck {
    match service.register_source(Box::new(track())) {
        Ok(deck) => deck,
        Err(e) => panic!("register: {e}"),
    }
}

/// Waits until the window holds segments `from..to` (the plan after a reposition).
fn wait_holding(deck: &LiveStemDeck, from: u32, to: u32) {
    assert!(
        wait_until(WAIT, DEFAULT_POLL, || (from..to)
            .all(|c| deck.window.contains(c))),
        "the window never held segments {from}..{to}"
    );
}

#[test]
fn a_service_without_decks_drops_its_network_and_a_registration_builds_it_again() {
    let counts = Counts::default();
    let service = LiveStemService::start_on(
        Device::Cpu,
        counts.factory(),
        contract(),
        config(Some(SLEEP_AFTER)),
    );
    wait_state(&service, &LiveServiceState::Asleep);
    assert_eq!((counts.built(), counts.dropped()), (1, 1));
    assert_eq!(
        service.device(),
        Some(DeviceOutcome::direct(Device::Cpu)),
        "where it will run again"
    );

    let deck = register(&service);
    wait_holding(&deck, 0, 3);
    assert_eq!(counts.built(), 2, "woken by the registration");
    // Every window holds what its deck needs, so it falls asleep again.
    wait_state(&service, &LiveServiceState::Asleep);
    assert_eq!(counts.dropped(), 2);
    assert_eq!(service.stats().decks, 1, "the deck stays registered");
}

#[test]
fn a_deck_that_seeks_while_the_service_sleeps_wakes_it() {
    let counts = Counts::default();
    let service = LiveStemService::start_on(
        Device::Cpu,
        counts.factory(),
        contract(),
        config(Some(SLEEP_AFTER)),
    );
    wait_state(&service, &LiveServiceState::Ready);
    let deck = register(&service);
    wait_holding(&deck, 0, 3);
    wait_state(&service, &LiveServiceState::Asleep);
    let (built, separated) = (counts.built(), service.stats().separated);
    assert_eq!(counts.dropped(), built);

    let grid = *deck.window.grid();
    deck.window
        .publish_reposition(grid.end(6) + 1_000, Direction::Forward);
    wait_holding(&deck, 7, 10);
    assert_eq!(counts.built(), built + 1, "woken by the seek");
    assert_eq!(service.stats().separated, separated + 3);
    wait_state(&service, &LiveServiceState::Asleep);
}

#[test]
fn a_one_shot_network_or_no_sleep_time_keeps_the_network() {
    let (net, control) = ControlledInference::new(Latency::Gate);
    control.open();
    let one_shot = LiveStemService::start(
        move || Ok(net),
        contract(),
        config(Some(Duration::from_millis(1))),
    );
    let counts = Counts::default();
    let never = LiveStemService::start_on(Device::Cpu, counts.factory(), contract(), config(None));
    for service in [&one_shot, &never] {
        wait_state(service, &LiveServiceState::Ready);
        let deck = register(service);
        wait_holding(&deck, 0, 3);
    }
    // Far longer than one sleep time: neither falls asleep.
    let asleep = wait_until(Duration::from_millis(200), DEFAULT_POLL, || {
        one_shot.state() == LiveServiceState::Asleep || never.state() == LiveServiceState::Asleep
    });
    assert!(!asleep);
    assert_eq!((counts.built(), counts.dropped()), (1, 0));
}
