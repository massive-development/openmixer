//! Runs one job to completion on the calling thread: hash, cache lookup, decode on a miss, analyse,
//! store. Progress: 0-5% hash, 5-20% decode, 20-100% split across the analysers that must run.
//! The pool owns the job's final status: a failure is reported through `JobCtx::fail`, and the
//! pool marks the job done (progress 1.0) or cancelled when the runner returns.

use crate::analyzer::{lengths_match, rates_match};
use crate::clip_stream::BufferStream;
use crate::job::JobOutput;
use crate::{
    stem_is_aligned, AnalysisContext, AnalysisInput, Analyzer, AnalyzerRegistry, AudioClip,
    ClipSource, ClipStream, PartialGate, PartialWaveform, ResultCache, StreamingAnalysis,
    TruncatedClip,
};
use om_core::jobs::JobCtx;
use std::sync::Arc;

const HASH_END: f32 = 0.05;
const LOAD_END: f32 = 0.2;
/// Share of a streaming analyser's step spent reading audio; `finish` reports the rest.
const STREAM_END: f32 = 0.85;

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

    fn step<'b>(&'b self, analyzer_id: &'b str, base: f32, span: f32) -> StepContext<'b> {
        StepContext {
            ctx: self.ctx,
            out: self.out,
            analyzer_id,
            gate: self.gate,
            base,
            span,
        }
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
    // Hold this for the whole job so only one very long file decodes at a time.
    let _long_clip = crate::clip_source::serialize_long_clip(source.duration_seconds());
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

/// Audio decoded whole for the analysers that cannot stream.
struct WholeClips {
    mix: AudioClip,
    vocal_stem: Option<AudioClip>,
}

/// Runs the analysers that need whole clips first, then the streaming ones, which reuse those
/// clips when they exist and otherwise decode block by block.
fn analyse_missing(
    run: &Run,
    source: &mut dyn ClipSource,
    missing: &[Arc<dyn Analyzer>],
    cache: Option<&dyn ResultCache>,
    hash: &str,
    vocal_stem_id: Option<&str>,
) {
    let (streaming, mut whole): (Vec<_>, Vec<_>) = missing
        .iter()
        .cloned()
        .partition(|a| a.supports_streaming());
    // A deck is showing this job: draw the waveform before tempo or key, so the strip fills in
    // first. The whole-clip decode still happens once and is reused by the other analysers.
    if run.gate.is_enabled() {
        if let Some(pos) = whole.iter().position(|a| a.id() == "waveform") {
            let waveform = whole.remove(pos);
            whole.insert(0, waveform);
        }
    }
    let clips = if whole.is_empty() {
        None
    } else {
        let Some(clips) = load_whole(run, source, &whole, vocal_stem_id) else {
            return;
        };
        Some(clips)
    };
    let span = (1.0 - LOAD_END) / missing.len() as f32;
    for (index, analyzer) in whole.iter().chain(&streaming).enumerate() {
        let step = run.step(analyzer.id(), LOAD_END + span * index as f32, span);
        let payload = match clips.as_ref() {
            Some(clips) if !analyzer.supports_streaming() => {
                let input = AnalysisInput {
                    mix: &clips.mix,
                    vocal_stem: clips.vocal_stem.as_ref(),
                    vocal_stem_id,
                };
                analyzer
                    .analyze_with_input(&input, &step)
                    .ok_or_else(|| failed(analyzer.as_ref()))
            }
            clips => stream_one(source, analyzer.as_ref(), clips, vocal_stem_id, &step),
        };
        if run.is_cancelled() {
            return;
        }
        let payload = match payload {
            Ok(payload) => payload,
            Err(message) => return run.fail(message),
        };
        if let Some(cache) = cache {
            cache.store(hash, analyzer.id(), analyzer.version(), &payload);
        }
        run.add_result(analyzer.id(), payload, false);
    }
}

fn failed(analyzer: &dyn Analyzer) -> String {
    format!("analyzer failed: {}", analyzer.id())
}

fn cannot_decode(source: &dyn ClipSource) -> String {
    format!("cannot decode {}", source.describe())
}

/// `None` when cancelled or the mix cannot be decoded (the job is then marked).
fn load_whole(
    run: &Run,
    source: &mut dyn ClipSource,
    analyzers: &[Arc<dyn Analyzer>],
    vocal_stem_id: Option<&str>,
) -> Option<WholeClips> {
    let load_step = run.step("", HASH_END, LOAD_END - HASH_END);
    let mix = source.load(&load_step);
    if run.is_cancelled() {
        return None;
    }
    let Some(mix) = mix else {
        run.fail(cannot_decode(source));
        return None;
    };
    let wants_stem = vocal_stem_id.is_some() && analyzers.iter().any(|a| a.uses_vocal_stem());
    let vocal_stem = if wants_stem {
        let stem = source.load_vocal_stem(&load_step);
        if run.is_cancelled() {
            return None;
        }
        // The runner enforces the AnalysisInput alignment contract; a misaligned stem is dropped
        // (the analyser sees the attempted id and can cache a fallback for that same stem).
        stem.filter(|stem| stem_is_aligned(&mix, stem))
    } else {
        None
    };
    Some(WholeClips { mix, vocal_stem })
}

/// Feeds one streaming analyser mix and stem in lockstep, then applies the alignment contract to
/// the frame counts actually decoded. `Err` is the job's failure message.
fn stream_one(
    source: &mut dyn ClipSource,
    analyzer: &dyn Analyzer,
    clips: Option<&WholeClips>,
    vocal_stem_id: Option<&str>,
    step: &StepContext,
) -> Result<String, String> {
    let mut mix: Box<dyn ClipStream + '_> = match clips {
        Some(clips) => Box::new(BufferStream::borrowed(&clips.mix)),
        None => match source.open_mix_stream(step) {
            Some(stream) => stream,
            None => return Err(cannot_decode(source)),
        },
    };
    let rate = mix.sample_rate();
    let stem: Option<Box<dyn ClipStream + '_>> =
        if vocal_stem_id.is_none() || !analyzer.uses_vocal_stem() {
            None
        } else if let Some(clip) = clips.and_then(|c| c.vocal_stem.as_ref()) {
            Some(Box::new(BufferStream::borrowed(clip)))
        } else {
            source
                .open_vocal_stem_stream(step)
                .map(|s| s as Box<dyn ClipStream + '_>)
        };
    let stem = stem.filter(|s| rates_match(rate, s.sample_rate()));
    let mut analysis = analyzer
        .begin_stream(rate, vocal_stem_id)
        .ok_or_else(|| failed(analyzer))?;
    let aligned =
        feed(analysis.as_mut(), mix.as_mut(), stem, step).map_err(|_| cannot_decode(source))?;
    analysis
        .finish(aligned, step)
        .ok_or_else(|| failed(analyzer))
}

/// Pushes both streams to their ends (or until cancelled) and says whether the stem stayed usable
/// and as long as the mix. `Err` means the mix is damaged; a damaged stem is only unusable.
fn feed(
    analysis: &mut dyn StreamingAnalysis,
    mix: &mut dyn ClipStream,
    mut stem: Option<Box<dyn ClipStream + '_>>,
    step: &StepContext,
) -> Result<bool, TruncatedClip> {
    let total = mix.expected_frames().max(1) as f32;
    let (mut mix_frames, mut stem_frames) = (0usize, 0usize);
    let mut mix_open = true;
    let mut stem_ok = stem.is_some();
    let mut stem_open = stem_ok;
    while (mix_open || stem_open) && !step.is_cancelled() {
        if mix_open {
            match mix.next_block()? {
                Some(block) => {
                    mix_frames += block.len();
                    analysis.push_mix(block);
                }
                None => mix_open = false,
            }
        }
        if let Some(reader) = stem.as_mut().filter(|_| stem_open) {
            match reader.next_block() {
                Ok(Some(block)) => {
                    stem_frames += block.len();
                    analysis.push_stem(block);
                }
                Ok(None) => stem_open = false,
                Err(_) => (stem_open, stem_ok) = (false, false),
            }
        }
        step.set_progress(STREAM_END * (mix_frames as f32 / total).min(1.0));
    }
    Ok(stem_ok && lengths_match(mix_frames, stem_frames))
}
