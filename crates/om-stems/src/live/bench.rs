//! The start-up benchmark: how long one segment takes on this computer, per tier. It builds the
//! network, runs a warm-up (which also checks the output is finite), then times a few runs of
//! exactly one segment of a fixed signal and keeps the median. Runs on the live worker's thread,
//! with its thread count and device, before any deck plays.
//!
//! Bounded and cancellable: a watcher thread stops the run in progress once the time budget is
//! spent, and [`BenchCancel::cancel`] stops it at once, through the network's [`RunStop`]. A
//! network that cannot be stopped finishes its run first.
//!
//! On a compute device ([`benchmark_on_device`]) the warm-up doubles as the device's smoke test: a
//! build, warm-up or timed run that fails there measures again on CPU, and the result is keyed by
//! the device it was measured on.

use super::catalog::{LiveTier, LiveTierCatalog};
use super::tier::{BenchResult, TierPolicy, TierPreference};
use crate::contract::ModelContract;
use crate::device::{log_fallback, open_on_device, Device, DeviceOutcome};
use crate::manifest::ModelManifest;
use crate::pipeline::{RunStop, StemInference};
use crate::segment::{SegmentCore, SegmentGrid, SegmentScratch};
use crate::separator::StemError;
use om_analysis::NullAnalysisContext;
use om_core::sync::LockExt;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use thiserror::Error;

/// How long and how often to measure.
#[derive(Debug, Clone, PartialEq)]
pub struct BenchConfig {
    /// Untimed runs first (session warm-up, device smoke test).
    pub warmup_runs: u32,
    /// Timed runs; the median is kept.
    pub timed_runs: u32,
    /// Most the whole benchmark may take, loading included (the design caps start-up at 30 s).
    pub budget: Duration,
}

impl Default for BenchConfig {
    fn default() -> Self {
        Self {
            warmup_runs: 1,
            timed_runs: 3,
            budget: Duration::from_secs(30),
        }
    }
}

/// One tier's timings, in milliseconds.
#[derive(Debug, Clone, PartialEq)]
pub struct BenchMeasure {
    pub load_ms: f64,
    /// Median of `runs_ms`.
    pub t_ms: f64,
    pub runs_ms: Vec<f64>,
    /// New output per segment at rate 1.
    pub hop_ms: f64,
}

impl BenchMeasure {
    pub fn for_tier(&self, tier: &LiveTier) -> BenchResult {
        BenchResult {
            tier: tier.id.clone(),
            rank: tier.rank,
            load_ms: self.load_ms,
            t_ms: self.t_ms,
            hop_ms: self.hop_ms,
        }
    }
}

#[derive(Debug, Error)]
pub enum BenchError {
    #[error("benchmark cancelled")]
    Cancelled,
    #[error("benchmark ran out of time after {completed} runs")]
    TimedOut { completed: u32 },
    #[error("benchmark failed: {0}")]
    Failed(#[from] StemError),
}

#[derive(Default)]
struct Watch {
    cancelled: bool,
    timed_out: bool,
    finished: bool,
    stopper: Option<Arc<dyn RunStop>>,
}

#[derive(Default)]
struct CancelInner {
    state: Mutex<Watch>,
    cond: Condvar,
}

/// Cancels a benchmark from any thread. One benchmark at a time per handle; once cancelled it
/// stays cancelled.
#[derive(Clone, Default)]
pub struct BenchCancel {
    inner: Arc<CancelInner>,
}

impl BenchCancel {
    pub fn new() -> Self {
        Self::default()
    }

    /// Stops the run in progress (where the network allows it) and every later one.
    pub fn cancel(&self) {
        let mut w = self.inner.state.lock_unpoisoned();
        w.cancelled = true;
        if let Some(s) = &w.stopper {
            s.stop();
        }
        self.inner.cond.notify_all();
    }

    pub fn is_cancelled(&self) -> bool {
        self.inner.state.lock_unpoisoned().cancelled
    }

    fn begin(&self, stopper: Option<Arc<dyn RunStop>>) {
        let mut w = self.inner.state.lock_unpoisoned();
        *w = Watch {
            cancelled: w.cancelled,
            stopper,
            ..Watch::default()
        };
    }

    fn finish(&self) {
        let mut w = self.inner.state.lock_unpoisoned();
        w.finished = true;
        w.stopper = None;
        self.inner.cond.notify_all();
    }

    /// Before a run: refuses once cancelled or out of time, else clears an old stop request.
    /// Under the lock, so a cancel after this point stops the run.
    fn arm(&self, completed: u32) -> Result<(), BenchError> {
        let w = self.inner.state.lock_unpoisoned();
        self.verdict(&w, completed)?;
        if let Some(s) = &w.stopper {
            s.reset();
        }
        Ok(())
    }

    fn check(&self, completed: u32) -> Result<(), BenchError> {
        self.verdict(&self.inner.state.lock_unpoisoned(), completed)
    }

    fn verdict(&self, w: &Watch, completed: u32) -> Result<(), BenchError> {
        if w.cancelled {
            Err(BenchError::Cancelled)
        } else if w.timed_out {
            Err(BenchError::TimedOut { completed })
        } else {
            Ok(())
        }
    }

    /// Watcher thread: stops the run once `deadline` passes, unless the benchmark ends first.
    fn watch(&self, deadline: Instant) {
        let mut w = self.inner.state.lock_unpoisoned();
        while !w.finished && !w.cancelled {
            let now = Instant::now();
            if now >= deadline {
                w.timed_out = true;
                if let Some(s) = &w.stopper {
                    s.stop();
                }
                return;
            }
            w = match self.inner.cond.wait_timeout(w, deadline - now) {
                Ok((guard, _)) => guard,
                Err(poisoned) => poisoned.into_inner().0,
            };
        }
    }
}

/// The benchmark signal: two sines and a little LCG noise per channel, as in
/// `tests/htdemucs_reference.rs`. Deterministic, so every machine times the same input.
pub fn bench_signal(frames: usize, sample_rate: u32) -> (Vec<f32>, Vec<f32>) {
    let tau = std::f64::consts::TAU;
    let rate = f64::from(sample_rate.max(1));
    let (nl, nr) = (lcg(1, frames), lcg(2, frames));
    let mut left = Vec::with_capacity(frames);
    let mut right = Vec::with_capacity(frames);
    for i in 0..frames {
        let t = i as f64 / rate;
        let l = 0.4 * (tau * 110.0 * t).sin() + 0.2 * (tau * 1760.0 * t).sin() + 0.05 * nl[i];
        let r = 0.4 * (tau * 110.0 * t + 0.3).sin() + 0.2 * (tau * 880.0 * t).sin() + 0.05 * nr[i];
        left.push(l as f32);
        right.push(r as f32);
    }
    (left, right)
}

fn lcg(seed: u32, n: usize) -> Vec<f64> {
    let mut state = seed;
    (0..n)
        .map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            f64::from(state) / 4_294_967_296.0 * 2.0 - 1.0
        })
        .collect()
}

fn median(runs: &[f64]) -> f64 {
    let mut sorted = runs.to_vec();
    sorted.sort_by(f64::total_cmp);
    let mid = sorted.len() / 2;
    match sorted.len() {
        0 => f64::NAN,
        n if n % 2 == 1 => sorted[mid],
        _ => 0.5 * (sorted[mid - 1] + sorted[mid]),
    }
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

/// Benchmarks one network: builds it with `factory`, warms up, times `config.timed_runs` runs of
/// one `contract.segment_samples` segment and returns the median.
///
/// # Errors
/// [`BenchError::Cancelled`], [`BenchError::TimedOut`] once `config.budget` is spent, or
/// [`BenchError::Failed`] for a failed build, run or a non-finite output.
pub fn benchmark<I, F>(
    factory: F,
    contract: &ModelContract,
    config: &BenchConfig,
    cancel: &BenchCancel,
) -> Result<BenchMeasure, BenchError>
where
    I: StemInference,
    F: FnOnce() -> Result<I, StemError>,
{
    let started = Instant::now();
    let deadline = started + config.budget;
    if cancel.is_cancelled() {
        return Err(BenchError::Cancelled);
    }
    let inference = factory()?;
    let load_ms = ms(started.elapsed());
    let stopper = inference.stopper();
    let mut core = SegmentCore::new(inference, contract.clone())?;
    cancel.begin(stopper);
    let measured = std::thread::scope(|s| {
        // Without the watcher the budget is still checked between runs.
        let _watcher = std::thread::Builder::new()
            .name("openmixer-live-bench".into())
            .spawn_scoped(s, || cancel.watch(deadline));
        let out = time_runs(&mut core, config, cancel, deadline);
        cancel.finish();
        out
    })?;
    let grid = SegmentGrid::new(contract);
    Ok(BenchMeasure {
        load_ms,
        t_ms: median(&measured),
        runs_ms: measured,
        hop_ms: grid.hop as f64 * 1000.0 / f64::from(contract.sample_rate),
    })
}

fn time_runs<I: StemInference>(
    core: &mut SegmentCore<I>,
    config: &BenchConfig,
    cancel: &BenchCancel,
    deadline: Instant,
) -> Result<Vec<f64>, BenchError> {
    let n = core.contract().segment_samples;
    let (left, right) = bench_signal(n, core.contract().sample_rate);
    let mut scratch = SegmentScratch::default();
    let mut timed = Vec::with_capacity(config.timed_runs as usize);
    let total = config.warmup_runs + config.timed_runs.max(1);
    for run in 0..total {
        let completed = run;
        cancel.arm(completed)?;
        if Instant::now() > deadline {
            return Err(BenchError::TimedOut { completed });
        }
        let t0 = Instant::now();
        let result = core.run(&left, &right, &mut scratch, &NullAnalysisContext);
        let took = t0.elapsed();
        // A stopped run's error is the stop, not a failure.
        cancel.check(completed)?;
        result?;
        if run >= config.warmup_runs {
            timed.push(ms(took));
        }
    }
    Ok(timed)
}

/// What [`bench_tiers`] measured.
#[derive(Debug, Default)]
pub struct TierBenchOutcome {
    pub results: Vec<BenchResult>,
    /// Tiers that could not be measured (load or run failed, or out of time), with why.
    pub failures: Vec<(String, String)>,
}

/// Benchmarks hosted tiers best first and stops at the first that passes `policy` (start-up stays
/// short; lower tiers are cheaper). A preferred tier is measured first. `factory` builds the
/// network for a tier's manifest (the caller installs and opens the model file). The budget in
/// `config` covers every tier together.
///
/// # Errors
/// [`BenchError::Cancelled`] only; any other failure is recorded per tier and the next is tried.
pub fn bench_tiers<I, F>(
    catalog: &LiveTierCatalog,
    preference: &TierPreference,
    policy: &TierPolicy,
    config: &BenchConfig,
    cancel: &BenchCancel,
    mut factory: F,
) -> Result<TierBenchOutcome, BenchError>
where
    I: StemInference,
    F: FnMut(&LiveTier, &ModelManifest) -> Result<I, StemError>,
{
    bench_each(
        catalog,
        preference,
        policy,
        config,
        |tier, manifest, contract, cfg| {
            benchmark(|| factory(tier, manifest), contract, cfg, cancel)
        },
    )
}

/// [`benchmark`] on a compute device: builds with `factory` on `requested` (`auto` resolved) and,
/// when the build, the warm-up or a timed run fails there, measures again on CPU, logging the
/// fallback once. The result belongs to [`DeviceOutcome::used`], which is the device a
/// [`BenchKey`](super::BenchKey) must name. `factory` builds on exactly the device it is given.
///
/// # Errors
/// As [`benchmark`]: cancelled, out of time (not retried), or failed on CPU.
pub fn benchmark_on_device<I, F>(
    requested: Device,
    mut factory: F,
    contract: &ModelContract,
    config: &BenchConfig,
    cancel: &BenchCancel,
) -> Result<(BenchMeasure, DeviceOutcome), BenchError>
where
    I: StemInference,
    F: FnMut(Device) -> Result<I, StemError>,
{
    let deadline = Instant::now() + config.budget;
    let mut outcome = DeviceOutcome::direct(requested);
    let first = benchmark(
        || {
            open_on_device(requested, &mut factory).map(|(net, o)| {
                outcome = o;
                net
            })
        },
        contract,
        config,
        cancel,
    );
    match first {
        Err(BenchError::Failed(e)) if outcome.used != Device::Cpu => {
            let reason = e.to_string();
            log_fallback(requested, &reason);
            let retry = BenchConfig {
                budget: deadline.saturating_duration_since(Instant::now()),
                ..config.clone()
            };
            let measure = benchmark(|| factory(Device::Cpu), contract, &retry, cancel)?;
            Ok((measure, DeviceOutcome::fell_back(requested, reason)))
        }
        other => other.map(|m| (m, outcome)),
    }
}

/// [`bench_tiers`] on a compute device ([`benchmark_on_device`]). Once one tier falls back to
/// CPU the rest are measured on CPU directly. Returns where the results were measured: their
/// [`BenchKey`](super::BenchKey) device is its `used`, so a device change or a fallback never
/// reuses a stale result. Call it again after
/// [`LiveStemService::set_device`](super::LiveStemService::set_device).
///
/// # Errors
/// [`BenchError::Cancelled`] only, as [`bench_tiers`].
pub fn bench_tiers_on_device<I, F>(
    catalog: &LiveTierCatalog,
    preference: &TierPreference,
    policy: &TierPolicy,
    config: &BenchConfig,
    cancel: &BenchCancel,
    requested: Device,
    mut factory: F,
) -> Result<(TierBenchOutcome, DeviceOutcome), BenchError>
where
    I: StemInference,
    F: FnMut(&LiveTier, &ModelManifest, Device) -> Result<I, StemError>,
{
    let mut device = DeviceOutcome::direct(requested);
    let outcome = bench_each(
        catalog,
        preference,
        policy,
        config,
        |tier, manifest, contract, cfg| {
            let on = if device.is_fallback() {
                Device::Cpu
            } else {
                requested
            };
            let build = |d| factory(tier, manifest, d);
            let (measure, used) = benchmark_on_device(on, build, contract, cfg, cancel)?;
            if used.is_fallback() {
                device = DeviceOutcome { requested, ..used };
            }
            Ok(measure)
        },
    )?;
    Ok((outcome, device))
}

/// The tier loop of [`bench_tiers`]: best first, stopping at the first tier that passes, within
/// one budget. `measure` benchmarks one tier with its contract and remaining budget.
fn bench_each<M>(
    catalog: &LiveTierCatalog,
    preference: &TierPreference,
    policy: &TierPolicy,
    config: &BenchConfig,
    mut measure: M,
) -> Result<TierBenchOutcome, BenchError>
where
    M: FnMut(
        &LiveTier,
        &ModelManifest,
        &ModelContract,
        &BenchConfig,
    ) -> Result<BenchMeasure, BenchError>,
{
    let deadline = Instant::now() + config.budget;
    let mut outcome = TierBenchOutcome::default();
    for (tier, manifest) in bench_order(catalog, preference) {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            outcome
                .failures
                .push((tier.id.clone(), "no time left".into()));
            continue;
        }
        let tier_config = BenchConfig {
            budget: left,
            ..config.clone()
        };
        let contract = manifest.contract_or_default();
        match measure(tier, manifest, &contract, &tier_config) {
            Ok(m) => {
                let result = m.for_tier(tier);
                let done = policy.passes(&result);
                outcome.results.push(result);
                if done {
                    break;
                }
            }
            Err(BenchError::Cancelled) => return Err(BenchError::Cancelled),
            Err(e) => outcome.failures.push((tier.id.clone(), e.to_string())),
        }
    }
    Ok(outcome)
}

/// Hosted tiers best first, a preferred one moved to the front.
fn bench_order<'a>(
    catalog: &'a LiveTierCatalog,
    preference: &TierPreference,
) -> Vec<(&'a LiveTier, &'a ModelManifest)> {
    let mut order: Vec<_> = catalog.hosted().collect();
    if let TierPreference::Fixed(id) = preference {
        if let Some(i) = order.iter().position(|(t, _)| &t.id == id) {
            let preferred = order.remove(i);
            order.insert(0, preferred);
        }
    }
    order
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn median_of_odd_and_even_runs() {
        assert_eq!(median(&[3.0, 1.0, 2.0]), 2.0);
        assert_eq!(median(&[4.0, 1.0, 2.0, 3.0]), 2.5);
        assert!(median(&[]).is_nan());
    }

    mod device {
        use super::super::*;
        use crate::device::log_capture::capture;
        use crate::live::catalog::TierModel;
        use crate::live::{ControlledInference, Latency};

        fn contract() -> ModelContract {
            ModelContract {
                segment_samples: 4_096,
                ..ModelContract::htdemucs()
            }
        }

        fn quick() -> BenchConfig {
            BenchConfig {
                warmup_runs: 1,
                timed_runs: 1,
                budget: Duration::from_secs(20),
            }
        }

        /// A network that runs at once; on `failing` devices every run fails (a device whose
        /// smoke test fails).
        fn net(d: Device, failing: bool) -> ControlledInference {
            let (net, control) = ControlledInference::new(Latency::Delay(Duration::ZERO));
            control.fail_always(failing && d != Device::Cpu);
            net
        }

        #[test]
        fn m9_a_device_whose_warm_up_fails_is_measured_again_on_cpu() {
            let mut calls = Vec::new();
            let factory = |d: Device| -> Result<_, StemError> {
                calls.push(d);
                Ok(net(d, true))
            };
            let cancel = BenchCancel::new();
            let (result, logged) = capture(|| {
                benchmark_on_device(Device::Cuda, factory, &contract(), &quick(), &cancel)
            });
            let (measure, outcome) = result.expect("measured on CPU");
            assert_eq!(calls, [Device::Cuda, Device::Cpu]);
            assert_eq!(measure.runs_ms.len(), 1);
            assert_eq!(
                (outcome.requested, outcome.used),
                (Device::Cuda, Device::Cpu)
            );
            let reason = outcome.fallback_reason.expect("a reason");
            assert!(reason.contains("injected failure"), "{reason}");
            assert_eq!(logged.len(), 1, "{logged:?}");
        }

        #[test]
        fn m9_a_device_that_cannot_build_is_measured_on_cpu_with_one_log_line() {
            let mut calls = Vec::new();
            let factory = |d: Device| {
                calls.push(d);
                match d {
                    Device::Cpu => Ok(net(d, false)),
                    _ => Err(StemError::Inference("no such device".into())),
                }
            };
            let cancel = BenchCancel::new();
            let (result, logged) = capture(|| {
                benchmark_on_device(Device::Rocm, factory, &contract(), &quick(), &cancel)
            });
            let (_, outcome) = result.expect("measured on CPU");
            assert_eq!(calls, [Device::Rocm, Device::Cpu]);
            assert_eq!(outcome.used, Device::Cpu);
            assert!(outcome.is_fallback());
            assert_eq!(logged.len(), 1, "{logged:?}");
        }

        #[test]
        fn cpu_is_measured_once_and_a_cpu_failure_is_the_error() {
            let mut calls = Vec::new();
            let factory = |d: Device| -> Result<_, StemError> {
                calls.push(d);
                Ok(net(d, false))
            };
            let cancel = BenchCancel::new();
            let (_, outcome) =
                benchmark_on_device(Device::Auto, factory, &contract(), &quick(), &cancel)
                    .expect("runs");
            assert_eq!(calls, [Device::Auto.resolve()]);
            assert_eq!(outcome, DeviceOutcome::direct(Device::Auto));

            let failing = |_: Device| -> Result<ControlledInference, StemError> {
                let (net, control) = ControlledInference::new(Latency::Delay(Duration::ZERO));
                control.fail_always(true);
                Ok(net)
            };
            let result = benchmark_on_device(Device::Cpu, failing, &contract(), &quick(), &cancel);
            assert!(matches!(result, Err(BenchError::Failed(_))), "{result:?}");
        }

        #[test]
        fn tiers_stay_on_cpu_after_the_first_fallback() {
            let m = |id: &str| ModelManifest {
                id: id.into(),
                ..ModelManifest::htdemucs("https://example.invalid/m", &"ab".repeat(32), 1)
            };
            let tier = |id: &str, rank| LiveTier {
                id: id.into(),
                rank,
                model: TierModel::Hosted(Box::new(m(id))),
            };
            let catalog =
                LiveTierCatalog::new(vec![tier("full", 2), tier("light", 1)]).expect("valid");
            // Nothing passes, so both tiers are measured.
            let policy = TierPolicy {
                max_gap_s: -1.0,
                ..TierPolicy::default()
            };
            let mut calls = Vec::new();
            let factory = |t: &LiveTier, _: &ModelManifest, d: Device| -> Result<_, StemError> {
                calls.push((t.id.clone(), d));
                Ok(net(d, true))
            };
            let cancel = BenchCancel::new();
            let (result, logged) = capture(|| {
                bench_tiers_on_device(
                    &catalog,
                    &TierPreference::Automatic,
                    &policy,
                    &quick(),
                    &cancel,
                    Device::Cuda,
                    factory,
                )
            });
            let (outcome, device) = result.expect("not cancelled");
            assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
            assert_eq!(outcome.results.len(), 2);
            let want = [
                ("full".to_owned(), Device::Cuda),
                ("full".to_owned(), Device::Cpu),
                ("light".to_owned(), Device::Cpu),
            ];
            assert_eq!(calls, want);
            assert_eq!((device.requested, device.used), (Device::Cuda, Device::Cpu));
            assert!(device.is_fallback());
            assert_eq!(logged.len(), 1, "one fallback, one line: {logged:?}");
        }
    }

    #[test]
    fn signal_is_deterministic_and_bounded() {
        let (l, r) = bench_signal(1_000, 44_100);
        assert_eq!(bench_signal(1_000, 44_100), (l.clone(), r.clone()));
        assert!(l.iter().chain(&r).all(|v| v.abs() <= 0.66));
        assert_eq!(l[0], (0.05 * lcg(1, 1)[0]) as f32);
    }
}
