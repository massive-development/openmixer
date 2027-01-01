//! A separator whose model is loaded on its first job, on the worker thread, and dropped again
//! when the service has nothing left to do.
//!
//! Loading an ONNX session takes hundreds of milliseconds and a lot of memory (a session that has
//! run holds gigabytes: `PROGRESS.md`, Todo 59). The app creates the stem service when the user
//! first asks for stems, on the UI thread; a [`LazySeparator`] lets that creation return at once,
//! and the load happens inside the first job. When the service's last job is final it calls
//! [`StemSeparator::release`], which drops the model; the next job loads it again (about 0.5 s for
//! htdemucs, against tens of seconds per track).

use crate::separator::{StemError, StemSeparator, StemSink, StereoSource};
use om_analysis::AnalysisContext;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

/// Builds the real separator, on the worker thread, whenever a job needs it and it is not loaded.
pub type SeparatorFactory = Box<dyn FnMut() -> Result<Arc<dyn StemSeparator>, StemError> + Send>;

enum LazyState {
    /// Not loaded: never yet, or released since.
    Unloaded,
    Ready(Arc<dyn StemSeparator>),
    /// The factory failed or panicked. Jobs fail with this message until the next release.
    Failed(String),
}

/// A [`StemSeparator`] that builds its inner separator on first use and drops it on
/// [`StemSeparator::release`]. The id, version and native rate are given up front, so the cache
/// key is known before the model is loaded.
pub struct LazySeparator {
    id: String,
    version: i32,
    native_rate: f64,
    loaded: AtomicBool,
    state: Mutex<LazyState>,
    factory: Mutex<SeparatorFactory>,
}

impl LazySeparator {
    pub fn new(
        id: impl Into<String>,
        version: i32,
        native_rate: f64,
        factory: SeparatorFactory,
    ) -> Self {
        Self {
            id: id.into(),
            version,
            native_rate,
            loaded: AtomicBool::new(false),
            state: Mutex::new(LazyState::Unloaded),
            factory: Mutex::new(factory),
        }
    }

    /// The inner separator, loading it when it is not loaded.
    fn resolve(&self) -> Result<Arc<dyn StemSeparator>, StemError> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        match std::mem::replace(
            &mut *state,
            LazyState::Failed("the stem model failed to load".into()),
        ) {
            LazyState::Ready(separator) => {
                *state = LazyState::Ready(Arc::clone(&separator));
                Ok(separator)
            }
            LazyState::Failed(message) => {
                *state = LazyState::Failed(message.clone());
                Err(StemError::Inference(message))
            }
            LazyState::Unloaded => self.load(&mut state),
        }
    }

    /// Builds the separator into `state`; a failure is kept, so queued jobs fail the same way.
    fn load(&self, state: &mut LazyState) -> Result<Arc<dyn StemSeparator>, StemError> {
        let mut factory = self.factory.lock().unwrap_or_else(PoisonError::into_inner);
        match factory() {
            Ok(separator) => {
                *state = LazyState::Ready(Arc::clone(&separator));
                self.loaded.store(true, Ordering::Release);
                Ok(separator)
            }
            Err(error) => {
                let message = error.to_string();
                *state = LazyState::Failed(message.clone());
                Err(StemError::Inference(message))
            }
        }
    }
}

impl StemSeparator for LazySeparator {
    fn id(&self) -> &str {
        &self.id
    }

    /// True once the model has loaded; a release does not reset it, since loading again is quick
    /// and known to work.
    fn is_ready(&self) -> bool {
        self.loaded.load(Ordering::Acquire)
    }

    /// Forgets a failed load too, so the next Prepare tries again; jobs already queued share the
    /// one failure.
    fn release(&self) {
        *self.state.lock().unwrap_or_else(PoisonError::into_inner) = LazyState::Unloaded;
    }

    fn version(&self) -> i32 {
        self.version
    }

    fn native_rate(&self) -> f64 {
        self.native_rate
    }

    fn separate_to(
        &self,
        input: &mut dyn StereoSource,
        sink: &mut dyn StemSink,
        ctx: &dyn AnalysisContext,
    ) -> Result<(), StemError> {
        self.resolve()?.separate_to(input, sink, ctx)
    }
}
