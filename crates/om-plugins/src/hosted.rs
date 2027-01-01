//! The wrapper every plugin stage runs in. It gives the DJ a bypass, keeps the dry block so a stage
//! that fails or writes NaN cannot reach the speakers, and publishes what the Plugins page shows
//! (fault, cost, latency). The audio side only copies into pre-allocated buffers and stores atomics.

use om_engine::ProcessStage;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Block size assumed before the engine prepares the stage.
const UNPREPARED_BLOCK: usize = 512;

/// Why a stage is bypassed for good.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StageFault {
    /// The plugin reported an error, panicked, or could not activate.
    Failed,
    /// The plugin wrote NaN or infinity.
    NotFinite,
}

/// What the control side reads about one stage in a slot, and the bypass it sets.
#[derive(Debug, Default)]
pub struct StageStatus {
    bypass: AtomicBool,
    fault: AtomicU8,
    latency: AtomicUsize,
    rate: AtomicU32,
    last_ns: AtomicU64,
    peak_ns: AtomicU64,
    overruns: AtomicU64,
}

impl StageStatus {
    pub fn set_bypass(&self, bypass: bool) {
        self.bypass.store(bypass, Ordering::Release);
    }

    pub fn bypassed(&self) -> bool {
        self.bypass.load(Ordering::Acquire)
    }

    pub fn fault(&self) -> Option<StageFault> {
        match self.fault.load(Ordering::Acquire) {
            1 => Some(StageFault::Failed),
            2 => Some(StageFault::NotFinite),
            _ => None,
        }
    }

    /// Frames of delay the stage adds while it runs.
    pub fn latency_frames(&self) -> usize {
        self.latency.load(Ordering::Relaxed)
    }

    /// The rate the stage was last prepared for, 0 before that.
    pub fn sample_rate(&self) -> u32 {
        self.rate.load(Ordering::Relaxed)
    }

    pub fn last_cost(&self) -> Duration {
        Duration::from_nanos(self.last_ns.load(Ordering::Relaxed))
    }

    pub fn peak_cost(&self) -> Duration {
        Duration::from_nanos(self.peak_ns.load(Ordering::Relaxed))
    }

    /// Blocks that took longer to process than they last as audio.
    pub fn overruns(&self) -> u64 {
        self.overruns.load(Ordering::Relaxed)
    }

    fn set_fault(&self, fault: Option<StageFault>) {
        let code = match fault {
            None => 0,
            Some(StageFault::Failed) => 1,
            Some(StageFault::NotFinite) => 2,
        };
        self.fault.store(code, Ordering::Release);
    }

    fn inactive(&self) -> bool {
        self.bypassed() || self.fault().is_some()
    }

    fn record_cost(&self, elapsed: Duration, frames: usize) {
        let ns = u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX);
        self.last_ns.store(ns, Ordering::Relaxed);
        self.peak_ns.fetch_max(ns, Ordering::Relaxed);
        let rate = self.sample_rate();
        if rate > 0 && ns > frames as u64 * 1_000_000_000 / u64::from(rate) {
            self.overruns.fetch_add(1, Ordering::Relaxed);
        }
    }
}

pub(crate) struct HostedStage {
    inner: Box<dyn ProcessStage>,
    status: Arc<StageStatus>,
    dry: [Vec<f32>; 2],
}

impl HostedStage {
    pub(crate) fn new(inner: Box<dyn ProcessStage>) -> (Self, Arc<StageStatus>) {
        let status = Arc::new(StageStatus::default());
        let stage = Self {
            inner,
            status: Arc::clone(&status),
            dry: [vec![0.0; UNPREPARED_BLOCK], vec![0.0; UNPREPARED_BLOCK]],
        };
        (stage, status)
    }

    /// Runs one block no longer than the dry buffers. False once the stage is faulted.
    fn run_block(&mut self, left: &mut [f32], right: &mut [f32]) -> bool {
        let (l, r) = (left.len(), right.len());
        self.dry[0][..l].copy_from_slice(left);
        self.dry[1][..r].copy_from_slice(right);
        self.inner.process(left, right);
        let fault = if self.inner.faulted() {
            Some(StageFault::Failed)
        } else if !finite(left) || !finite(right) {
            Some(StageFault::NotFinite)
        } else {
            return true;
        };
        left.copy_from_slice(&self.dry[0][..l]);
        right.copy_from_slice(&self.dry[1][..r]);
        self.status.set_fault(fault);
        false
    }
}

fn finite(block: &[f32]) -> bool {
    // Without an early exit so the loop vectorises.
    block.iter().fold(true, |all, x| all & x.is_finite())
}

impl ProcessStage for HostedStage {
    fn interface_version(&self) -> u32 {
        self.inner.interface_version()
    }

    fn prepare(&mut self, sample_rate: f64, max_block_size: usize) {
        self.inner.prepare(sample_rate, max_block_size);
        for dry in &mut self.dry {
            dry.resize(max_block_size.max(1), 0.0);
        }
        self.status
            .rate
            .store(sample_rate.round() as u32, Ordering::Relaxed);
        // A re-activation gets a fresh chance; a plugin that stays broken reports it at once.
        self.status
            .set_fault(self.inner.faulted().then_some(StageFault::Failed));
        self.status
            .latency
            .store(self.inner.latency_frames(), Ordering::Relaxed);
    }

    fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        if self.status.inactive() {
            return;
        }
        let frames = left.len().min(right.len());
        let size = self.dry[0].len();
        let started = Instant::now();
        let (left, right) = (&mut left[..frames], &mut right[..frames]);
        for (l, r) in left.chunks_mut(size).zip(right.chunks_mut(size)) {
            if !self.run_block(l, r) {
                return;
            }
        }
        self.status.record_cost(started.elapsed(), frames);
    }

    fn latency_frames(&self) -> usize {
        // A bypassed or faulted stage passes the dry signal straight through.
        if self.status.inactive() {
            return 0;
        }
        let frames = self.inner.latency_frames();
        self.status.latency.store(frames, Ordering::Relaxed);
        frames
    }

    fn set_input_delay(&mut self, frames: usize) {
        self.inner.set_input_delay(frames);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use assert_no_alloc::{assert_no_alloc, AllocDisabler};

    #[cfg(debug_assertions)]
    #[global_allocator]
    static ALLOC: AllocDisabler = AllocDisabler;

    /// Writes `value` to the first channel only, then optionally fails.
    struct Writes {
        value: f32,
        fail: bool,
        latency: usize,
    }

    impl ProcessStage for Writes {
        fn process(&mut self, left: &mut [f32], _right: &mut [f32]) {
            left.fill(self.value);
        }
        fn faulted(&self) -> bool {
            self.fail
        }
        fn latency_frames(&self) -> usize {
            self.latency
        }
    }

    fn hosted(value: f32, fail: bool) -> (HostedStage, Arc<StageStatus>) {
        let (mut stage, status) = HostedStage::new(Box::new(Writes {
            value,
            fail,
            latency: 32,
        }));
        stage.prepare(48_000.0, 4);
        (stage, status)
    }

    fn run(stage: &mut HostedStage) -> ([f32; 10], [f32; 10]) {
        let (mut l, mut r) = ([0.25; 10], [-0.25; 10]);
        assert_no_alloc(|| stage.process(&mut l, &mut r));
        (l, r)
    }

    #[test]
    fn a_non_finite_block_is_replaced_by_the_dry_one_and_faults_the_stage() {
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let (mut stage, status) = hosted(bad, false);
            let (l, r) = run(&mut stage);
            assert_eq!((l, r), ([0.25; 10], [-0.25; 10]), "{bad}");
            assert_eq!(status.fault(), Some(StageFault::NotFinite));
            assert_eq!(assert_no_alloc(|| stage.latency_frames()), 0);
        }
    }

    #[test]
    fn a_half_written_block_is_restored_when_the_stage_fails() {
        let (mut stage, status) = hosted(0.9, true);
        assert_eq!(run(&mut stage), ([0.25; 10], [-0.25; 10]));
        assert_eq!(status.fault(), Some(StageFault::Failed));
    }

    #[test]
    fn bypass_passes_the_dry_block_and_drops_the_latency() {
        let (mut stage, status) = hosted(0.9, false);
        assert_eq!(run(&mut stage).0, [0.9; 10], "blocks above 4 are chunked");
        assert_eq!(stage.latency_frames(), 32);
        status.set_bypass(true);
        assert_eq!(run(&mut stage), ([0.25; 10], [-0.25; 10]));
        assert_eq!(stage.latency_frames(), 0);
        status.set_bypass(false);
        assert_eq!(run(&mut stage).0, [0.9; 10]);
        assert_eq!(status.fault(), None);
        assert!(status.peak_cost() >= status.last_cost());
    }
}
