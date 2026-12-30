//! Test doubles for live separation, usable headless and from the app's `--mock-stems` mode: a
//! network whose run time the caller controls ([`ControlledInference`]) and an in-memory track
//! ([`MemorySource`]).
//!
//! The network's output is a fixed split of its (normalised) input, so a segment's stems depend on
//! its content only and every run of the same segment gives the same bits.

use crate::pipeline::{RunStop, SegmentInput, SegmentOutput, StemInference};
use crate::segment::RandomAccessSource;
use crate::separator::StemError;
use om_core::sync::LockExt;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Gains of the default split, per model stem (htdemucs order: drums, bass, other, vocals).
pub const DEFAULT_GAINS: [f32; 4] = [0.5, 0.3, 0.1, 0.1];

/// How long a [`ControlledInference`] run takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Latency {
    /// Each run waits until the test releases it ([`InferenceControl::release`]). Deterministic.
    Gate,
    /// Each run takes this long, as a real network would.
    Delay(Duration),
}

#[derive(Default)]
struct State {
    started: u64,
    finished: u64,
    released: u64,
    open: bool,
    stop: bool,
    stopped: u64,
    fail_next: u64,
    fail_always: bool,
    failed: u64,
    rested: u64,
}

#[derive(Default)]
struct Control {
    state: Mutex<State>,
    cond: Condvar,
}

impl RunStop for Control {
    fn stop(&self) {
        self.state.lock_unpoisoned().stop = true;
        self.cond.notify_all();
    }

    fn reset(&self) {
        self.state.lock_unpoisoned().stop = false;
    }
}

/// A [`StemInference`] with a deterministic split and a run time set by [`Latency`]. Runs can be
/// stopped from another thread (like ONNX Runtime's terminate flag) unless built
/// [`Self::unstoppable`], and made to fail on demand through its [`InferenceControl`].
pub struct ControlledInference {
    latency: Latency,
    gains: [f32; 4],
    stoppable: bool,
    control: Arc<Control>,
}

impl ControlledInference {
    pub fn new(latency: Latency) -> (Self, InferenceControl) {
        let control = Arc::new(Control::default());
        let handle = InferenceControl {
            control: Arc::clone(&control),
        };
        let inference = Self {
            latency,
            gains: DEFAULT_GAINS,
            stoppable: true,
            control,
        };
        (inference, handle)
    }

    /// Gains per model stem, in the contract's stem order.
    pub fn with_gains(mut self, gains: [f32; 4]) -> Self {
        self.gains = gains;
        self
    }

    /// Runs that cannot be stopped early, like a runtime without a terminate flag.
    pub fn unstoppable(mut self) -> Self {
        self.stoppable = false;
        self
    }

    /// Waits out this run's latency; false when it was stopped.
    fn wait_turn(&self, run: u64) -> bool {
        let deadline = match self.latency {
            Latency::Delay(d) => Some(Instant::now() + d),
            Latency::Gate => None,
        };
        let mut state = self.control.state.lock_unpoisoned();
        loop {
            if state.stop {
                return false;
            }
            let now = Instant::now();
            let waited = match deadline {
                Some(at) if now >= at => return true,
                Some(at) => at - now,
                None if state.open || state.released >= run => return true,
                None => Duration::from_secs(1),
            };
            state = match self.control.cond.wait_timeout(state, waited) {
                Ok((guard, _)) => guard,
                Err(poisoned) => poisoned.into_inner().0,
            };
        }
    }

    fn split(&self, input: &SegmentInput<'_>, output: &mut SegmentOutput) {
        output.stems.clear();
        for gain in self.gains {
            output.stems.extend(input.mix.iter().map(|v| v * gain));
        }
        output.spec = input.spec.map(|z| {
            // A silent frequency branch of the right size.
            let mut spec = output.spec.take().unwrap_or_default();
            spec.clear();
            spec.resize(4 * z.len(), 0.0);
            spec
        });
    }
}

impl StemInference for ControlledInference {
    fn rest(&mut self) {
        self.control.state.lock_unpoisoned().rested += 1;
    }

    fn run(
        &mut self,
        input: &SegmentInput<'_>,
        output: &mut SegmentOutput,
    ) -> Result<(), StemError> {
        let run = {
            let mut state = self.control.state.lock_unpoisoned();
            state.started += 1;
            state.started
        };
        self.control.cond.notify_all();
        let finished = self.wait_turn(run);
        let mut state = self.control.state.lock_unpoisoned();
        state.finished += 1;
        self.control.cond.notify_all();
        if !finished {
            state.stopped += 1;
            return Err(StemError::Inference("run stopped".into()));
        }
        if state.fail_always || state.fail_next > 0 {
            state.fail_next = state.fail_next.saturating_sub(1);
            state.failed += 1;
            return Err(StemError::Inference("injected failure".into()));
        }
        drop(state);
        self.split(input, output);
        Ok(())
    }

    fn stopper(&self) -> Option<Arc<dyn RunStop>> {
        self.stoppable
            .then(|| Arc::clone(&self.control) as Arc<dyn RunStop>)
    }
}

/// The caller's side of a [`ControlledInference`]: releases gated runs, injects failures and
/// counts runs. Cloneable; any thread.
#[derive(Clone)]
pub struct InferenceControl {
    control: Arc<Control>,
}

impl InferenceControl {
    fn with<T>(&self, f: impl FnOnce(&mut State) -> T) -> T {
        let out = f(&mut self.control.state.lock_unpoisoned());
        self.control.cond.notify_all();
        out
    }

    /// Gate mode: lets `runs` more runs finish.
    pub fn release(&self, runs: u64) {
        self.with(|s| s.released += runs);
    }

    /// Gate mode: lets every run finish from now on.
    pub fn open(&self) {
        self.with(|s| s.open = true);
    }

    /// The next `runs` runs fail with an inference error (after their latency).
    pub fn fail_next(&self, runs: u64) {
        self.with(|s| s.fail_next += runs);
    }

    /// Every run fails while `on`.
    pub fn fail_always(&self, on: bool) {
        self.with(|s| s.fail_always = on);
    }

    /// Times the network was told to give its memory back.
    pub fn rested(&self) -> u64 {
        self.with(|s| s.rested)
    }

    pub fn started(&self) -> u64 {
        self.with(|s| s.started)
    }

    pub fn finished(&self) -> u64 {
        self.with(|s| s.finished)
    }

    /// Runs that ended early because they were stopped.
    pub fn stopped(&self) -> u64 {
        self.with(|s| s.stopped)
    }

    /// Runs that returned an injected failure.
    pub fn failed(&self) -> u64 {
        self.with(|s| s.failed)
    }

    /// Waits until at least `runs` runs have started; false on timeout.
    pub fn wait_started(&self, runs: u64, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut state = self.control.state.lock_unpoisoned();
        while state.started < runs {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            state = match self.control.cond.wait_timeout(state, deadline - now) {
                Ok((guard, _)) => guard,
                Err(poisoned) => poisoned.into_inner().0,
            };
        }
        true
    }
}

/// A stereo track in memory, readable from any frame.
pub struct MemorySource {
    frames: Arc<[[f32; 2]]>,
    rate: f64,
}

impl MemorySource {
    pub fn new(frames: impl Into<Arc<[[f32; 2]]>>, rate: f64) -> Self {
        Self {
            frames: frames.into(),
            rate,
        }
    }
}

impl RandomAccessSource for MemorySource {
    fn sample_rate(&self) -> f64 {
        self.rate
    }

    fn total_frames(&self) -> u64 {
        self.frames.len() as u64
    }

    fn read_at(&mut self, from: u64, dst: &mut [[f32; 2]]) -> Result<usize, StemError> {
        let from = usize::try_from(from)
            .unwrap_or(usize::MAX)
            .min(self.frames.len());
        let n = dst.len().min(self.frames.len() - from);
        dst[..n].copy_from_slice(&self.frames[from..from + n]);
        Ok(n)
    }
}
