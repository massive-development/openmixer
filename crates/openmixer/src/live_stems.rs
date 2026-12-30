//! Live stems in the app (ADR 0010): owns the [`LiveStemService`], runs the start-up benchmark on
//! its own setup thread (never the UI or audio thread), feeds the runtime check from the service's
//! stats, and says where live stems stand ([`LiveStemsState`]) and why they are unavailable. The
//! track loader reaches it as a [`LiveStemProvider`].
//!
//! - **Start.** On: gate (ONNX build, manifest, licence, installed), memory, benchmark (cached in
//!   `live-bench.json`), tier choice, then the service with [`LiveStemService::start_on`], which
//!   drops its session after a quiet spell. Each step that fails leaves a reason, logged once.
//! - **Settings.** A change of the switch, the device or the tier preference starts over (the
//!   device change measures again); decks already separating fall back to the plain mix until
//!   their next load.
//! - **Runtime check.** Every few seconds the worker's run-time estimate goes into a
//!   [`DowngradeMonitor`]: a step down takes effect at the next load with no live deck; with no
//!   tier left live stems become unavailable for the session.
//! - **Offline jobs** wait while [`LiveStems::holds_offline`] (see `crate::offline_hold`).

use crate::live_setup::{LiveSettings, LiveSetup, Measured, RateSource};
use om_core::sync::LockExt;
use om_stems::{
    select_tier, BenchCancel, BenchError, DeviceOutcome, DowngradeDecision, DowngradeMonitor,
    LiveDeckId, LiveServiceState, LiveStemService, LiveTierCatalog, LoadCheck, ModelManifest,
    PickSource, TierModel, TierPick, TierSelection, TierUnavailable,
};
use om_ui::stems::{
    LiveRegistration, LiveStemProvider, LiveStemsReady, LiveStemsState, LiveUnavailable,
};
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant};

/// How often an unavailable reason that can clear by itself (install, licence) is checked again.
const GATE_RECHECK: Duration = Duration::from_secs(2);

/// Live stems for the app. Cloneable; any control thread.
#[derive(Clone)]
pub struct LiveStems {
    inner: Arc<Inner>,
}

struct Inner {
    setup: LiveSetup,
    settings: Mutex<LiveSettings>,
    run: Mutex<Run>,
    /// Wakes the setup thread's runtime check when the run changes.
    changed: Condvar,
    /// Bumped by every start and stop; a setup thread whose generation is old gives up.
    generation: AtomicU64,
    ids: Mutex<HashMap<u64, LiveDeckId>>,
    next_id: AtomicU64,
    /// The fastest live deck's rate, for the runtime check.
    rates: Mutex<RateSource>,
    /// The next start measures again instead of reading `live-bench.json` ('Test speed again').
    fresh: AtomicBool,
}

#[derive(Default)]
struct Run {
    phase: Phase,
    cancel: Option<BenchCancel>,
    gate_checked: Option<Instant>,
}

#[derive(Default)]
enum Phase {
    #[default]
    Off,
    Measuring,
    /// `recheck`: the gate said no, which an install or a licence answer can change.
    Unavailable {
        why: LiveUnavailable,
        recheck: bool,
    },
    Running(Box<Running>),
}

struct Running {
    service: Arc<LiveStemService>,
    catalog: LiveTierCatalog,
    pick: TierPick,
    measured_on: DeviceOutcome,
    monitor: DowngradeMonitor,
    /// A lower tier the runtime check chose, started at the next load with no live deck.
    step_down: Option<(String, String)>,
    /// The service has been ready once (later `Starting` is a wake from sleep).
    was_ready: bool,
}

impl LiveStems {
    /// Off until [`Self::apply`] turns it on.
    pub fn new(setup: LiveSetup) -> Self {
        Self {
            inner: Arc::new(Inner {
                rates: Mutex::new(Arc::clone(&setup.max_rate)),
                setup,
                settings: Mutex::new(LiveSettings {
                    on: false,
                    device: om_stems::Device::Auto,
                    tier: om_stems::TierPreference::Automatic,
                }),
                run: Mutex::new(Run::default()),
                changed: Condvar::new(),
                generation: AtomicU64::new(0),
                ids: Mutex::new(HashMap::new()),
                next_id: AtomicU64::new(1),
                fresh: AtomicBool::new(false),
            }),
        }
    }

    /// Takes new settings. `OPENMIXER_STEMS_DEVICE` overrides the device. Starts over when
    /// anything changed (or nothing runs yet and live stems are on).
    pub fn apply(&self, mut settings: LiveSettings) {
        settings.device = om_stems::effective_device(settings.device);
        let idle = matches!(self.inner.run.lock_unpoisoned().phase, Phase::Off);
        let changed = {
            let mut current = self.inner.settings.lock_unpoisoned();
            let changed = *current != settings;
            *current = settings;
            changed
        };
        if changed || idle {
            self.restart();
        }
    }

    /// Measures this computer again, ignoring stored results, and starts over (decks already
    /// separating play the plain mix until their next load). Nothing happens while off.
    pub fn remeasure(&self) {
        if !self.inner.settings.lock_unpoisoned().on {
            return;
        }
        self.inner.fresh.store(true, Ordering::Release);
        self.restart();
    }

    /// Where the runtime check reads the fastest live deck's rate.
    pub fn set_rate_source(&self, rates: RateSource) {
        *self.inner.rates.lock_unpoisoned() = rates;
    }

    /// Drops the service and cancels a benchmark; nothing runs until the next [`Self::apply`].
    pub fn stop(&self) {
        self.inner.generation.fetch_add(1, Ordering::AcqRel);
        let old = {
            let mut run = self.inner.run.lock_unpoisoned();
            if let Some(cancel) = run.cancel.take() {
                cancel.cancel();
            }
            std::mem::take(&mut run.phase)
        };
        self.inner.changed.notify_all();
        self.inner.ids.lock_unpoisoned().clear();
        // Dropping the service joins its worker, outside the lock.
        drop(old);
    }

    fn restart(&self) {
        self.stop();
        if !self.inner.settings.lock_unpoisoned().on {
            return;
        }
        let generation = self.inner.generation.load(Ordering::Acquire);
        let cancel = BenchCancel::new();
        {
            let mut run = self.inner.run.lock_unpoisoned();
            run.phase = Phase::Measuring;
            run.cancel = Some(cancel.clone());
        }
        let inner = Arc::clone(&self.inner);
        let spawned = std::thread::Builder::new()
            .name("openmixer-live-setup".into())
            .spawn(move || setup_thread(inner, generation, &cancel));
        if let Err(error) = spawned {
            self.inner.set_unavailable(
                generation,
                LiveUnavailable::Failed(format!("cannot start the live stems setup: {error}")),
                false,
            );
        }
    }

    /// True while live separation may need the CPU and memory an offline job would take: the
    /// benchmark is running, or a deck is registered and the service is not asleep.
    pub fn holds_offline(&self) -> bool {
        match &self.inner.run.lock_unpoisoned().phase {
            Phase::Measuring => true,
            Phase::Running(r) => {
                r.service.stats().decks > 0
                    && matches!(
                        r.service.state(),
                        LiveServiceState::Starting | LiveServiceState::Ready
                    )
            }
            Phase::Off | Phase::Unavailable { .. } => false,
        }
    }

    /// Hosted tiers a user may pick here, best first.
    pub fn offered_tiers(&self) -> Vec<String> {
        let catalog = match &self.inner.run.lock_unpoisoned().phase {
            Phase::Running(r) => r.catalog.clone(),
            _ => self.inner.setup.catalog.clone(),
        };
        catalog.hosted().map(|(t, _)| t.id.clone()).collect()
    }

    /// Runs one runtime check now (the setup thread does this every few seconds).
    pub fn check_load(&self) {
        let rates = Arc::clone(&self.inner.rates.lock_unpoisoned());
        let max_rate = rates();
        let mut run = self.inner.run.lock_unpoisoned();
        let Phase::Running(r) = &mut run.phase else {
            return;
        };
        // While a lower tier waits to start, the load measured is still the old tier's: judging
        // it again would step past the tier never tried, or stop live stems.
        if r.step_down.is_some() {
            return;
        }
        let check = LoadCheck::from_stats(&r.service.stats(), max_rate);
        match r.monitor.observe(check) {
            DowngradeDecision::Keep => {}
            DowngradeDecision::StepDown { from, to, reason } => {
                tracing::warn!(%from, %to, %reason, "live stems: stepping down a tier from the next load");
                r.step_down = Some((to, reason.to_string()));
            }
            DowngradeDecision::Exhausted { from, reason } => {
                tracing::warn!(%from, %reason, "live stems: no lower tier, live stems stop");
                run.phase = Phase::Unavailable {
                    why: LiveUnavailable::TooSlow(reason.to_string()),
                    recheck: false,
                };
            }
        }
    }
}

impl Inner {
    fn current(&self, generation: u64) -> bool {
        self.generation.load(Ordering::Acquire) == generation
    }

    fn set_unavailable(&self, generation: u64, why: LiveUnavailable, recheck: bool) {
        let mut run = self.run.lock_unpoisoned();
        if !self.current(generation) {
            return;
        }
        if recheck {
            tracing::info!(reason = %why.line(), "live stems: not started");
        } else {
            tracing::warn!(reason = %why.line(), "live stems: unavailable");
        }
        run.phase = Phase::Unavailable { why, recheck };
        run.cancel = None;
        run.gate_checked = Some(Instant::now());
    }
}

/// The setup thread: start-up steps, then the runtime check until the run changes.
fn setup_thread(inner: Arc<Inner>, generation: u64, cancel: &BenchCancel) {
    let settings = inner.settings.lock_unpoisoned().clone();
    let fresh = inner.fresh.swap(false, Ordering::AcqRel);
    match prepare(&inner.setup, &settings, cancel, fresh) {
        Ok(Some(running)) => {
            let mut run = inner.run.lock_unpoisoned();
            if !inner.current(generation) {
                return;
            }
            log_ready(&running);
            run.phase = Phase::Running(Box::new(running));
            run.cancel = None;
        }
        Ok(None) => return,
        Err((why, recheck)) => {
            inner.set_unavailable(generation, why, recheck);
            return;
        }
    }
    let weak = Arc::downgrade(&inner);
    drop(inner);
    check_loop(&weak, generation);
}

/// Steps until the service starts. `Ok(None)`: cancelled. `Err`: the reason, and whether the gate
/// refused (so it is checked again later).
fn prepare(
    setup: &LiveSetup,
    settings: &LiveSettings,
    cancel: &BenchCancel,
    fresh: bool,
) -> Result<Option<Running>, (LiveUnavailable, bool)> {
    (setup.gate)().map_err(|why| (why, true))?;
    let catalog = crate::live_setup::fit_memory(&setup.catalog, setup.total_memory)
        .map_err(|why| (why, false))?;
    let measured = match setup.measure(&catalog, settings.device, &settings.tier, cancel, fresh) {
        Ok(m) => m,
        Err(BenchError::Cancelled) => return Ok(None),
        Err(e) => return Err((LiveUnavailable::Failed(e.to_string()), false)),
    };
    let pick = match select_tier(&measured.results, &setup.policy, &settings.tier) {
        TierSelection::Ready(pick) => pick,
        TierSelection::Unavailable(why) => return Err((unmeasured(&why, &measured), false)),
    };
    start_service(setup, catalog, pick, &measured).map(Some)
}

/// The reason for a tier choice that found nothing.
fn unmeasured(why: &TierUnavailable, measured: &Measured) -> LiveUnavailable {
    match why {
        TierUnavailable::TooSlow { .. } => LiveUnavailable::TooSlow(why.to_string()),
        TierUnavailable::NotMeasured if measured.failures.is_empty() => {
            LiveUnavailable::ModelNotInstalled("no live tier is hosted".into())
        }
        TierUnavailable::NotMeasured => LiveUnavailable::Failed(
            measured
                .failures
                .iter()
                .map(|(tier, error)| format!("{tier}: {error}"))
                .collect::<Vec<_>>()
                .join("; "),
        ),
    }
}

fn start_service(
    setup: &LiveSetup,
    catalog: LiveTierCatalog,
    pick: TierPick,
    measured: &Measured,
) -> Result<Running, (LiveUnavailable, bool)> {
    let manifest = tier_manifest(&catalog, &pick.tier).ok_or_else(|| {
        (
            LiveUnavailable::Failed(format!("tier {} has no model", pick.tier)),
            false,
        )
    })?;
    let service = spawn_service(setup, &catalog, &pick.tier, &manifest, measured.device.used);
    let hop_ms = measured
        .results
        .iter()
        .find(|r| r.tier == pick.tier)
        .map_or(0.0, |r| r.hop_ms);
    let monitor =
        DowngradeMonitor::new(catalog.clone(), &pick.tier, hop_ms, setup.downgrade.clone());
    Ok(Running {
        service: Arc::new(service),
        catalog,
        pick,
        measured_on: measured.device.clone(),
        monitor,
        step_down: None,
        was_ready: false,
    })
}

fn tier_manifest(catalog: &LiveTierCatalog, tier: &str) -> Option<ModelManifest> {
    match &catalog.get(tier)?.model {
        TierModel::Hosted(m) => Some((**m).clone()),
        TierModel::Unavailable(_) => None,
    }
}

/// A service on `tier`, on the device the benchmark ran on (so a fallback is not tried twice).
fn spawn_service(
    setup: &LiveSetup,
    catalog: &LiveTierCatalog,
    tier: &str,
    manifest: &ModelManifest,
    device: om_stems::Device,
) -> LiveStemService {
    let network = Arc::clone(&setup.network);
    let live_tier = catalog.get(tier).cloned();
    let owned = manifest.clone();
    let factory = move |d| match &live_tier {
        Some(t) => network(t, &owned, d),
        None => Err(om_stems::StemError::Invalid("unknown live tier".into())),
    };
    LiveStemService::start_on(
        device,
        factory,
        manifest.contract_or_default(),
        setup.service.clone(),
    )
}

fn log_ready(r: &Running) {
    tracing::info!(
        tier = %r.pick.tier,
        device = %r.measured_on.used,
        t_ms = r.pick.t_ms,
        gap_ms = r.pick.expected_gap_ms,
        "live stems: ready"
    );
}

/// The runtime check, every `check_every`, until the run changes or the app drops live stems.
fn check_loop(weak: &Weak<Inner>, generation: u64) {
    loop {
        let Some(inner) = weak.upgrade() else {
            return;
        };
        let every = inner.setup.check_every;
        {
            let run = inner.run.lock_unpoisoned();
            if !inner.current(generation) {
                return;
            }
            let (_run, _) = inner
                .changed
                .wait_timeout(run, every)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        if !inner.current(generation) {
            return;
        }
        LiveStems { inner }.check_load();
    }
}

impl LiveStems {
    fn ready_info(&self, r: &Running, asleep: bool) -> LiveStemsReady {
        let mut notes = Vec::new();
        // A fallback found by the benchmark is kept: the service then runs on CPU directly.
        let device = match r.service.device() {
            Some(own) if !r.measured_on.is_fallback() => own,
            _ => r.measured_on.clone(),
        };
        if let Some(reason) = device.fallback_reason.as_ref() {
            notes.push(format!(
                "{} unavailable ({reason}); using CPU",
                device.requested
            ));
        }
        if let PickSource::PreferenceRejected { requested, reason } = &r.pick.source {
            notes.push(format!("tier {requested} not used: {reason}"));
        }
        if !r.pick.within_gap {
            notes.push(format!(
                "stems arrive later than the {:.1} s target after a seek",
                self.inner.setup.policy.max_gap_s
            ));
        }
        if let Some((to, reason)) = &r.step_down {
            notes.push(format!("{reason}; tier {to} from the next load"));
        }
        LiveStemsReady {
            tier: r.pick.tier.clone(),
            device: device.used.id().to_owned(),
            t_ms: r.pick.t_ms,
            expected_gap_ms: r.pick.expected_gap_ms,
            asleep,
            notes,
        }
    }

    /// A gate refusal is checked again now and then; when it clears, live stems start.
    fn recheck_gate(&self) -> bool {
        let mut run = self.inner.run.lock_unpoisoned();
        let due = run
            .gate_checked
            .is_none_or(|at| at.elapsed() >= GATE_RECHECK);
        if !due || !matches!(run.phase, Phase::Unavailable { recheck: true, .. }) {
            return false;
        }
        run.gate_checked = Some(Instant::now());
        drop(run);
        if (self.inner.setup.gate)().is_err() {
            return false;
        }
        self.restart();
        true
    }

    /// Starts the stepped-down tier when no deck is live on the current one. Returns the old
    /// service, for the caller to drop outside the lock (dropping joins its worker).
    fn take_step_down(&self, run: &mut Run) -> Option<Arc<LiveStemService>> {
        let Phase::Running(r) = &mut run.phase else {
            return None;
        };
        let (to, _) = r.step_down.clone()?;
        if r.service.stats().decks > 0 {
            return None;
        }
        let manifest = tier_manifest(&r.catalog, &to)?;
        let service = spawn_service(
            &self.inner.setup,
            &r.catalog,
            &to,
            &manifest,
            r.measured_on.used,
        );
        tracing::info!(tier = %to, "live stems: running the lower tier");
        let old = std::mem::replace(&mut r.service, Arc::new(service));
        r.pick.tier.clone_from(&to);
        r.pick.source = PickSource::Automatic;
        r.step_down = None;
        r.was_ready = false;
        let contract = manifest.contract_or_default();
        let hop = om_stems::SegmentGrid::new(&contract).hop as f64;
        r.monitor
            .set_hop_ms(hop * 1000.0 / f64::from(contract.sample_rate.max(1)));
        self.inner.ids.lock_unpoisoned().clear();
        Some(old)
    }
}

impl LiveStemProvider for LiveStems {
    fn state(&self) -> LiveStemsState {
        if self.recheck_gate() {
            return LiveStemsState::Starting;
        }
        let mut run = self.inner.run.lock_unpoisoned();
        let failed = match &mut run.phase {
            Phase::Off => return LiveStemsState::Off,
            Phase::Measuring => return LiveStemsState::Starting,
            Phase::Unavailable { why, .. } => return LiveStemsState::Unavailable(why.clone()),
            Phase::Running(r) => match r.service.state() {
                LiveServiceState::Starting if !r.was_ready => return LiveStemsState::Starting,
                LiveServiceState::Unavailable(why) => why,
                state => {
                    r.was_ready = true;
                    let asleep = state == LiveServiceState::Asleep;
                    return LiveStemsState::Ready(self.ready_info(r, asleep));
                }
            },
        };
        let why = LiveUnavailable::Failed(failed);
        tracing::warn!(reason = %why.line(), "live stems: stopped");
        run.phase = Phase::Unavailable {
            why: why.clone(),
            recheck: false,
        };
        LiveStemsState::Unavailable(why)
    }

    fn register(&self, track: &Path) -> Result<LiveRegistration, String> {
        let state = self.state();
        if !state.is_ready() {
            return Err(state.line());
        }
        let (service, retired) = {
            let mut run = self.inner.run.lock_unpoisoned();
            let retired = self.take_step_down(&mut run);
            match &run.phase {
                Phase::Running(r) => (Arc::clone(&r.service), retired),
                _ => return Err(LiveStemsState::Off.line()),
            }
        };
        drop(retired);
        let deck = service.register(track).map_err(|e| e.to_string())?;
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        self.inner.ids.lock_unpoisoned().insert(id, deck.id);
        Ok(LiveRegistration {
            id,
            window: deck.window,
        })
    }

    fn is_live(&self, id: u64) -> bool {
        // Locks in the order `take_step_down` takes them.
        let run = self.inner.run.lock_unpoisoned();
        let Phase::Running(r) = &run.phase else {
            return false;
        };
        !matches!(r.service.state(), LiveServiceState::Unavailable(_))
            && self.inner.ids.lock_unpoisoned().contains_key(&id)
    }

    fn unregister(&self, id: u64) {
        let Some(deck) = self.inner.ids.lock_unpoisoned().remove(&id) else {
            return;
        };
        if let Phase::Running(r) = &self.inner.run.lock_unpoisoned().phase {
            r.service.unregister(deck);
        }
    }
}
