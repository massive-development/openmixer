//! Analyser extension point. The
//! job service (a later step) runs these on worker threads, possibly concurrently, so implementations
//! are stateless or internally synchronised.

use crate::{AnalysisContext, AudioClip};

/// Interface version every analyser must report; the registry rejects other versions.
pub const INTERFACE_VERSION: i32 = 1;

/// Audio handed to an analyser: the decoded full mix, plus an optional separated vocal stem when
/// the source has one. Both clips are aligned at frame 0 and at the same sample rate.
pub struct AnalysisInput<'a> {
    pub mix: &'a AudioClip,
    pub vocal_stem: Option<&'a AudioClip>,
}

pub trait Analyzer: Send + Sync {
    /// Bump when the wire format of the payload changes.
    fn interface_version(&self) -> i32 {
        INTERFACE_VERSION
    }

    fn id(&self) -> &str;
    /// Bump when the output changes so cached results from older versions are recomputed.
    fn version(&self) -> i32;

    /// JSON payload for the cache; `None` when cancelled or the clip cannot be analysed.
    fn analyze(&self, clip: &AudioClip, context: &dyn AnalysisContext) -> Option<String>;

    /// Whether this analyser can use a separated vocal stem when the source has one. The job
    /// runner only loads the stem for analysers that ask for it.
    fn uses_vocal_stem(&self) -> bool {
        false
    }

    /// Runs against the full mix and any auxiliary clips the source could provide. The default
    /// ignores the stem and calls [`Self::analyze`], so existing analysers need no changes.
    fn analyze_with_input(
        &self,
        input: &AnalysisInput<'_>,
        context: &dyn AnalysisContext,
    ) -> Option<String> {
        self.analyze(input.mix, context)
    }

    /// Whether a cached payload is still valid for this run. Default is always usable; an
    /// analyser whose result improves with a vocal stem can invalidate its own fallback entry.
    fn cached_result_usable(&self, _payload: &str, _has_vocal_stem: bool) -> bool {
        true
    }
}
