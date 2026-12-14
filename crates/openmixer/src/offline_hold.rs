//! Offline separation waits while live stems need the computer. A running model session holds
//! gigabytes and several cores (Todo 70: an offline job beside two live decks doubled memory to
//! 7 GB), and the two sessions cannot share one lock without stalling the decks. So an offline
//! job that is about to separate waits until no deck separates live (the live service asleep,
//! unavailable or without decks) and the start-up benchmark is done.
//!
//! The simplest safe sequencing: the hold applies when a job starts separating. A job already
//! separating when a deck goes live runs to its end; cached tracks never wait (a cache hit does not
//! separate). Cancel still works while a job waits.

use om_analysis::AnalysisContext;
use om_stems::{StemError, StemSeparator, StemSink, StereoSource};
use std::sync::Arc;
use std::time::Duration;

/// How often a waiting job looks again.
const POLL: Duration = Duration::from_millis(200);

/// True while offline jobs must wait.
pub type HoldCheck = Arc<dyn Fn() -> bool + Send + Sync>;

/// A separator whose jobs wait while `hold` says so.
pub struct HeldSeparator {
    inner: Arc<dyn StemSeparator>,
    hold: HoldCheck,
}

impl HeldSeparator {
    pub fn new(inner: Arc<dyn StemSeparator>, hold: HoldCheck) -> Self {
        Self { inner, hold }
    }

    /// Waits while held; `Err(Cancelled)` when the job is cancelled meanwhile.
    fn wait_turn(&self, ctx: &dyn AnalysisContext) -> Result<(), StemError> {
        if !(self.hold)() {
            return Ok(());
        }
        tracing::info!("stems: offline separation waits while a deck separates live");
        while (self.hold)() {
            if ctx.is_cancelled() {
                return Err(StemError::Cancelled);
            }
            std::thread::sleep(POLL);
        }
        Ok(())
    }
}

impl StemSeparator for HeldSeparator {
    fn interface_version(&self) -> u32 {
        self.inner.interface_version()
    }

    fn id(&self) -> &str {
        self.inner.id()
    }

    fn is_ready(&self) -> bool {
        self.inner.is_ready()
    }

    fn release(&self) {
        self.inner.release();
    }

    fn version(&self) -> i32 {
        self.inner.version()
    }

    fn native_rate(&self) -> f64 {
        self.inner.native_rate()
    }

    fn separate_to(
        &self,
        input: &mut dyn StereoSource,
        sink: &mut dyn StemSink,
        ctx: &dyn AnalysisContext,
    ) -> Result<(), StemError> {
        self.wait_turn(ctx)?;
        self.inner.separate_to(input, sink, ctx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use om_stems::{MockSeparator, SliceSource, StemSetSink};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Instant;

    struct Ctx(AtomicBool);

    impl AnalysisContext for Ctx {
        fn is_cancelled(&self) -> bool {
            self.0.load(Ordering::SeqCst)
        }
        fn set_progress(&self, _fraction: f32) {}
    }

    fn separate(sep: &HeldSeparator, ctx: &Ctx) -> Result<(), StemError> {
        let samples = vec![0.1_f32; 4_096];
        let mut source = SliceSource::mono(&samples, 44_100.0);
        let mut sink = StemSetSink::new(44_100.0);
        sep.separate_to(&mut source, &mut sink, ctx)
    }

    fn held(on: &Arc<AtomicBool>) -> HeldSeparator {
        let flag = Arc::clone(on);
        HeldSeparator::new(
            Arc::new(MockSeparator::new()),
            Arc::new(move || flag.load(Ordering::SeqCst)),
        )
    }

    #[test]
    fn without_a_hold_the_job_separates_at_once() {
        let sep = held(&Arc::new(AtomicBool::new(false)));
        assert!(separate(&sep, &Ctx(AtomicBool::new(false))).is_ok());
        assert_eq!(sep.id(), MockSeparator::new().id());
    }

    #[test]
    fn a_held_job_can_be_cancelled_while_it_waits() {
        let sep = held(&Arc::new(AtomicBool::new(true)));
        let result = separate(&sep, &Ctx(AtomicBool::new(true)));
        assert!(matches!(result, Err(StemError::Cancelled)), "{result:?}");
    }

    #[test]
    fn a_held_job_runs_once_the_hold_clears() {
        let on = Arc::new(AtomicBool::new(true));
        let sep = Arc::new(held(&on));
        let worker = {
            let sep = Arc::clone(&sep);
            std::thread::spawn(move || separate(&sep, &Ctx(AtomicBool::new(false))))
        };
        assert!(!worker.is_finished(), "held while a deck separates");
        on.store(false, Ordering::SeqCst);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !worker.is_finished() && Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert!(worker.join().expect("join").is_ok());
    }
}
