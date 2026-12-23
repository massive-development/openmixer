//! Runs one job to completion on the calling thread: hash, cache lookup, decode on a miss, analyse,
//! store. Progress: 0-5% hash, 5-20% decode, 20-100% split across the analysers that must run.
//! The pool owns the job's final status: a failure is reported through `JobCtx::fail`, and the
//! pool marks the job done (progress 1.0) or cancelled when the runner returns.

use crate::job::JobOutput;
use crate::{
    stem_is_aligned, AnalysisContext, AnalysisInput, Analyzer, AnalyzerRegistry, AudioClip,
    ClipSource, PartialGate, PartialWaveform, ResultCache,
};
use om_core::jobs::JobCtx;
use std::sync::Arc;

const HASH_END: f32 = 0.05;
const LOAD_END: f32 = 0.2;

/// Where a run reports (the pool's context) and what it writes (the job's output).
struct Run<'a> {
    ctx: &'a JobCtx,
    out: &'a JobOutput,
    /// Whether this job's partial waveform is watched (a loaded deck), so it may publish prefixes.
    gate: &'a PartialGate,
}

impl Run<'_> {
    fn is_cancelled(&self) -> bool {
        self.ctx.is_cancelled()
    }

    fn set_progress(&self, fraction: f32) {
        self.ctx.set_progress(fraction);
    }

    fn fail(&self, message: String) {
        self.ctx.fail(message);
    }

    fn set_content_hash(&self, hash: String) {
        self.out.set_content_hash(hash);
    }

    fn add_result(&self, analyzer_id: &str, payload: String, from_cache: bool) {
        self.out.add_result(analyzer_id, payload, from_cache);
    }
}

/// Maps a step's 0..1 progress into its slice of the job's progress and tags waveform snapshots
/// with the job's attempt.
struct StepContext<'a> {
    ctx: &'a JobCtx,
    out: &'a JobOutput,
    analyzer_id: &'a str,
    gate: &'a PartialGate,
    base: f32,
    span: f32,
}

impl AnalysisContext for StepContext<'_> {
    fn is_cancelled(&self) -> bool {
        self.ctx.is_cancelled()
    }

    fn set_progress(&self, fraction: f32) {
        self.ctx
            .set_progress(self.base + self.span * fraction.clamp(0.0, 1.0));
    }

    fn publish_waveform(&self, mut partial: PartialWaveform) {
        if self.analyzer_id != "waveform" || !self.gate.is_enabled() {
            return;
        }
        partial.attempt = self.out.attempt();
        self.out.publish_partial(partial);
    }

    fn wants_waveform(&self) -> bool {
        self.analyzer_id == "waveform" && self.gate.is_enabled()
    }
}

/// Drops the job's partial waveform when the run ends, including by panic or cancellation.
struct ClearPartial<'a>(&'a JobOutput);

impl Drop for ClearPartial<'_> {
    fn drop(&mut self) {
        self.0.clear_partial();
    }
}

/// Runs `analyzer_ids` against `source`, writing into `out`. Results already in `cache` are reused;
/// new results are stored there. Listeners are the caller's business. Background jobs do not publish
/// partial waveforms; use [`run_analysis_job_watched`] for a track a deck is showing.
pub fn run_analysis_job(
    ctx: &JobCtx,
    out: &JobOutput,
    source: &mut dyn ClipSource,
    analyzer_ids: &[String],
    registry: &AnalyzerRegistry,
    cache: Option<&dyn ResultCache>,
) {
    let gate = PartialGate::disabled();
    run_analysis_job_with(ctx, out, source, analyzer_ids, registry, cache, &gate);
}

/// Like [`run_analysis_job`], with a shared gate controlling partial waveform publication.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_analysis_job_watched(
    ctx: &JobCtx,
    out: &JobOutput,
    source: &mut dyn ClipSource,
    analyzer_ids: &[String],
    registry: &AnalyzerRegistry,
    cache: Option<&dyn ResultCache>,
    gate: &PartialGate,
) {
    run_analysis_job_with(ctx, out, source, analyzer_ids, registry, cache, gate);
}

#[allow(clippy::too_many_arguments)]
fn run_analysis_job_with(
    ctx: &JobCtx,
    out: &JobOutput,
    source: &mut dyn ClipSource,
    analyzer_ids: &[String],
    registry: &AnalyzerRegistry,
    cache: Option<&dyn ResultCache>,
    gate: &PartialGate,
) {
    let _clear = ClearPartial(out);
    let run = Run { ctx, out, gate };
    match resolve(analyzer_ids, registry) {
        Ok(analyzers) => process(&run, source, &analyzers, cache),
        Err(missing) => run.fail(format!("unknown analyzer: {missing}")),
    }
}

fn resolve(ids: &[String], registry: &AnalyzerRegistry) -> Result<Vec<Arc<dyn Analyzer>>, String> {
    ids.iter()
        .map(|id| registry.find(id).ok_or_else(|| id.clone()))
        .collect()
}

fn process(
    run: &Run,
    source: &mut dyn ClipSource,
    analyzers: &[Arc<dyn Analyzer>],
    cache: Option<&dyn ResultCache>,
) {
    let Some(hash) = source.content_hash() else {
        run.fail(format!("cannot read {}", source.describe()));
        return;
    };
    run.set_content_hash(hash.clone());
    run.set_progress(HASH_END);

    let needs_vocal_stem = analyzers.iter().any(|a| a.uses_vocal_stem());
    let vocal_stem_id = needs_vocal_stem.then(|| source.vocal_stem_id()).flatten();
    let missing = take_cached(run, analyzers, cache, &hash, vocal_stem_id.as_deref());
    if !missing.is_empty() {
        analyse_missing(
            run,
            source,
            &missing,
            cache,
            &hash,
            vocal_stem_id.as_deref(),
        );
    }
}

/// Serves what the cache has and returns the analysers that still have to run.
fn take_cached(
    run: &Run,
    analyzers: &[Arc<dyn Analyzer>],
    cache: Option<&dyn ResultCache>,
    hash: &str,
    vocal_stem_id: Option<&str>,
) -> Vec<Arc<dyn Analyzer>> {
    let Some(cache) = cache else {
        return analyzers.to_vec();
    };
    analyzers
        .iter()
        .filter(|a| match cache.find(hash, a.id(), a.version()) {
            Some(hit) if a.cached_result_usable(&hit, vocal_stem_id) => {
                run.add_result(a.id(), hit, true);
                false
            }
            _ => true,
        })
        .cloned()
        .collect()
}

fn analyse_missing(
    run: &Run,
    source: &mut dyn ClipSource,
    missing: &[Arc<dyn Analyzer>],
    cache: Option<&dyn ResultCache>,
    hash: &str,
    vocal_stem_id: Option<&str>,
) {
    let load_step = StepContext {
        ctx: run.ctx,
        out: run.out,
        analyzer_id: "",
        gate: run.gate,
        base: HASH_END,
        span: LOAD_END - HASH_END,
    };
    let clip = source.load(&load_step);
    if run.is_cancelled() {
        return;
    }
    let Some(clip) = clip else {
        run.fail(format!("cannot decode {}", source.describe()));
        return;
    };
    let vocal_stem = if vocal_stem_id.is_some() && missing.iter().any(|a| a.uses_vocal_stem()) {
        let stem = source.load_vocal_stem(&load_step);
        if run.is_cancelled() {
            return;
        }
        // The runner enforces the AnalysisInput alignment contract; a misaligned stem is dropped
        // (the analyser sees the attempted id and can cache a fallback for that same stem).
        stem.filter(|stem| stem_is_aligned(&clip, stem))
    } else {
        None
    };
    run_analyzers(
        run,
        &clip,
        vocal_stem.as_ref(),
        vocal_stem_id,
        missing,
        cache,
        hash,
    );
}

/// Stops early when cancelled or when an analyser fails (the job is then marked accordingly).
fn run_analyzers(
    run: &Run,
    clip: &AudioClip,
    vocal_stem: Option<&AudioClip>,
    vocal_stem_id: Option<&str>,
    analyzers: &[Arc<dyn Analyzer>],
    cache: Option<&dyn ResultCache>,
    hash: &str,
) {
    let span = (1.0 - LOAD_END) / analyzers.len() as f32;
    for (index, analyzer) in analyzers.iter().enumerate() {
        let step = StepContext {
            ctx: run.ctx,
            out: run.out,
            analyzer_id: analyzer.id(),
            gate: run.gate,
            base: LOAD_END + span * index as f32,
            span,
        };
        let input = AnalysisInput {
            mix: clip,
            vocal_stem,
            vocal_stem_id,
        };
        let payload = analyzer.analyze_with_input(&input, &step);
        if run.is_cancelled() {
            return;
        }
        let Some(payload) = payload else {
            run.fail(format!("analyzer failed: {}", analyzer.id()));
            return;
        };
        if let Some(cache) = cache {
            cache.store(hash, analyzer.id(), analyzer.version(), &payload);
        }
        run.add_result(analyzer.id(), payload, false);
    }
}
