//! Analyser extension point. The
//! job service (a later step) runs these on worker threads, possibly concurrently, so implementations
//! are stateless or internally synchronised.

use crate::{AnalysisContext, AudioClip};

/// Interface version every analyser must report; the registry rejects other versions.
pub const INTERFACE_VERSION: i32 = 1;

/// Length tolerance, in frames, between aligned mix and stem clips.
pub const MAX_STEM_FRAME_DIFF: usize = 16;

/// Audio handed to an analyser: the decoded full mix, plus an optional separated vocal stem when
/// the source has one. The job runner enforces that any stem passed here is aligned at frame 0,
/// has the exact same sample rate as the mix, and differs in length by at most
/// [`MAX_STEM_FRAME_DIFF`] frames.
pub struct AnalysisInput<'a> {
    pub mix: &'a AudioClip,
    pub vocal_stem: Option<&'a AudioClip>,
    /// Stable identity of the stem on hand (for example the stem cache directory name), including
    /// an attempted stem that failed to decode or align. `None` when no stem was offered.
    pub vocal_stem_id: Option<&'a str>,
}

/// Whether `stem` is aligned to `mix`: finite equal sample rate and within the frame tolerance.
pub fn stem_is_aligned(mix: &AudioClip, stem: &AudioClip) -> bool {
    rates_match(mix.sample_rate, stem.sample_rate)
        && lengths_match(mix.samples.len(), stem.samples.len())
}

pub(crate) fn rates_match(mix: f64, stem: f64) -> bool {
    stem.is_finite() && stem == mix
}

pub(crate) fn lengths_match(mix: usize, stem: usize) -> bool {
    mix.abs_diff(stem) <= MAX_STEM_FRAME_DIFF
}

/// One analyser's run over streamed audio. Mix and stem blocks arrive in order from frame 0, in
/// any interleaving.
pub trait StreamingAnalysis {
    fn push_mix(&mut self, block: &[f32]);

    fn push_stem(&mut self, _block: &[f32]) {}

    /// The payload; `None` when cancelled. `stem_aligned` is the runner's verdict on the
    /// [`AnalysisInput`] alignment contract: when false, anything pushed to `push_stem` must be
    /// ignored (no stem, another rate or length, or a stem that failed to decode).
    fn finish(self: Box<Self>, stem_aligned: bool, context: &dyn AnalysisContext)
        -> Option<String>;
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

    /// True when [`Self::begin_stream`] works, so the runner need not decode whole clips for
    /// this analyser.
    fn supports_streaming(&self) -> bool {
        false
    }

    /// Starts a block-by-block run over a mix at `sample_rate`; `vocal_stem_id` is as in
    /// [`AnalysisInput::vocal_stem_id`]. It must give the same payload as
    /// [`Self::analyze_with_input`] on the same audio.
    fn begin_stream(
        &self,
        _sample_rate: f64,
        _vocal_stem_id: Option<&str>,
    ) -> Option<Box<dyn StreamingAnalysis>> {
        None
    }

    /// Whether a cached payload is still valid for this run. Default is always usable; an
    /// analyser whose result depends on a vocal stem compares the identity of the stem it used
    /// (or attempted) against `vocal_stem_id` so upgrades happen and failed stems do not loop.
    fn cached_result_usable(&self, _payload: &str, _vocal_stem_id: Option<&str>) -> bool {
        true
    }
}
