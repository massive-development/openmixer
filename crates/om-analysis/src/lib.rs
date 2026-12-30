//! Offline analysis: STFT, onset envelopes, tempo and beat-grid estimation, key, structure and
//! waveform data, plus the job service (registry, job runner, SQLite result cache). Analysis runs on worker threads, so it may allocate; it never
//! runs on the audio thread.

#![forbid(unsafe_code)]

mod analyzer;
mod arrangement;
mod band_level;
mod beat_grid;
mod bpm;
mod change_points;
mod chromagram;
mod clip;
mod clip_source;
mod clip_stream;
mod context;
mod grid_follow;
mod job;
mod job_runner;
mod key;
mod loudness;
mod musical_key;
mod onset;
mod partial_waveform;
mod phrase;
mod picker;
mod registry;
mod result_cache;
mod section_labels;
mod segmenter;
mod service;
mod spectrum;
mod sqlite_cache;
mod stft;
mod structure;
mod tempo;
mod vocal_activity;
mod waveform;
mod waveform_codec;
mod waveform_data;
mod waveform_demo;

#[cfg(test)]
mod test_signals;

pub use analyzer::{
    stem_is_aligned, AnalysisInput, Analyzer, StreamingAnalysis, INTERFACE_VERSION,
    MAX_STEM_FRAME_DIFF,
};
pub use arrangement::{arrange, Arrangement};
pub use beat_grid::{
    make_engine_grid, AnalysedBeatGrid, BeatGridModel, TempoMarker, MAX_GRID_BPM, MIN_GRID_BPM,
};
pub use bpm::{
    BpmAnalyzer, BpmEstimator, BpmOptions, BpmResult, LEGACY_BPM_VERSION, LOW_CONFIDENCE,
};
pub use change_points::ChangePoint;
pub use chromagram::{compute_chroma, Chroma, ChromaOptions};
pub use clip::AudioClip;
pub use clip_source::{
    hash_clip, hash_file_content, ClipSource, FileClipSource, MemoryClipSource, VocalStemFile,
};
pub use clip_stream::{ClipStream, TruncatedClip, STREAM_BLOCK_FRAMES};
pub use context::{AnalysisContext, NullAnalysisContext, SubProgressContext};
pub use grid_follow::{follow_frame, follow_loop};
pub use job::{AnalysisJob, JobStatus};
pub use job_runner::run_analysis_job;
pub use key::{KeyAnalyzer, KeyEstimator, KeyResult};
pub use loudness::{
    auto_gain_db, auto_gain_linear, LoudnessAnalyzer, LoudnessResult, AUTO_GAIN_MAX_DB,
    AUTO_GAIN_TARGET_LUFS, AUTO_GAIN_TRUE_PEAK_LIMIT_DBTP,
};
pub use musical_key::{is_harmonically_compatible, MusicalKey};
pub use onset::{
    compute_band_onsets, compute_linear_band_flux, FrequencyBand, OnsetEnvelope, OnsetOptions,
};
pub use partial_waveform::{
    PartialGate, PartialWaveform, PartialWaveformSlot, PARTIAL_WAVEFORM_VERSION,
};
pub use phrase::PhraseEstimate;
pub use picker::{pick_onsets, OnsetPickOptions};
pub use registry::{AnalyzerRegistry, RegistryError};
pub use result_cache::ResultCache;
pub use segmenter::{compute_energy_curve, EnergyCurve, Section, SegmentOptions};
pub use service::{AnalysisService, Listener};
pub use spectrum::{CENTROID_MIN_HZ, CENTROID_OCTAVES, SPREAD_MAX_OCTAVES};
pub use sqlite_cache::{CacheError, SqliteResultCache, PREVIOUS_BPM_ID, SCHEMA_VERSION};
pub use stft::MagnitudeStft;
pub use structure::{
    StructureAnalyzer, StructureEstimator, StructureResult, LEGACY_STRUCTURE_VERSION,
};
pub use tempo::{
    estimate_coarse_bpm, find_downbeat_offset, fit_to_onsets, period_frames, refine_beat_phase,
    resolve_half_beat, BeatPhase,
};
pub use vocal_activity::{
    VocalActivityAnalyzer, VocalActivityEstimator, VocalActivityResult, VocalActivitySource,
    VocalRegion, VOCAL_ACTIVITY_ANALYZER_ID, VOCAL_ACTIVITY_FORMAT_VERSION,
};
pub use waveform::{WaveformAnalyzer, WaveformBuilder, WaveformOptions};
pub use waveform_data::{
    WaveformData, WaveformLevel, WaveformPoint, LEGACY_FORMAT_VERSION, SPECTRAL_FORMAT_VERSION,
    WAVEFORM_FORMAT_VERSION,
};
pub use waveform_demo::{breakdown_bars, demo_loop};

/// Clamps `value` into `[lo, hi]` (never panics on odd bounds).
pub(crate) fn jlimit(lo: f64, hi: f64, value: f64) -> f64 {
    value.max(lo).min(hi)
}

#[cfg(test)]
mod streaming_tests;
