#![forbid(unsafe_code)]

//! Stem separation: the streamed separator interface (v2), the htdemucs pipeline (resampling with
//! `rubato`, segmenting, overlap-add, STFT) around a [`StemInference`] network trait, the live
//! separation worker ([`LiveStemService`]), the compute device with its CPU fallback
//! ([`Device`]), the model manifest, and licence-gated,
//! checksum-verified weight downloads. The ONNX Runtime network (`OrtInference`) is
//! behind the off-by-default `onnx` feature; without it the pipeline runs on fakes and the
//! [`MockSeparator`] stands in.

mod cache;
mod contract;
mod device;
mod lazy;
mod live;
mod manifest;
mod model;
#[cfg(feature = "onnx")]
mod onnx;
mod onnx_runtime;
mod ort_options;
mod pipeline;
mod resample;
mod segment;
mod separator;
mod service;
mod spectral;
mod wav;
mod weights;

pub use cache::{
    CacheError, StemCache, StemCacheSink, StemEntry, StemKey, StemMeta, StemReader,
    FORMAT as CACHE_FORMAT,
};
pub use contract::ModelContract;
pub use device::{
    device_override, effective_device, open_on_device, Device, DeviceError, DeviceOutcome,
    DEVICE_ENV,
};
pub use lazy::{LazySeparator, SeparatorFactory};
pub use live::{
    bench_signal, bench_tiers, bench_tiers_on_device, benchmark, benchmark_on_device,
    offered_tiers, select_tier, BenchCache, BenchCacheError, BenchCancel, BenchConfig, BenchError,
    BenchKey, BenchMeasure, BenchResult, CatalogError, ControlledInference, DowngradeDecision,
    DowngradeMonitor, DowngradePolicy, DowngradeReason, InferenceControl, Latency, LiveDeckId,
    LiveServiceState, LiveServiceStats, LiveStemConfig, LiveStemDeck, LiveStemError,
    LiveStemService, LiveTier, LiveTierCatalog, LoadCheck, MemorySource, PickSource,
    TierBenchOutcome, TierModel, TierPick, TierPolicy, TierPreference, TierSelection,
    TierUnavailable, DEFAULT_GAINS, LIVE_BENCH_FILE, LIVE_BENCH_FORMAT, LIVE_TIERS_FILE,
    LIVE_TIERS_FORMAT, UNHOSTED,
};
pub use manifest::{ManifestError, ModelManifest, HTDEMUCS_LICENSE_NAME, HTDEMUCS_LICENSE_TEXT};
pub use model::{InstallState, ModelInstaller};
#[cfg(feature = "onnx")]
pub use onnx::{default_threads, OrtInference};
#[cfg(feature = "onnx")]
pub use onnx_runtime::ensure_loaded as init_onnx_runtime;
pub use onnx_runtime::{candidate_runtime_paths, candidates_for, RuntimeError, ORT_DYLIB_ENV};
pub use ort_options::{
    effective_ort_options, ort_options_override, GraphOptimization, OrtOptions, OrtOptionsError,
    ORT_OPTIONS_ENV,
};
pub use pipeline::{
    HoldCheck, HtDemucsPipeline, HtDemucsSeparator, RunStop, SegmentInput, SegmentOutput,
    StemInference, EMIT_CHUNK, MIN_STD,
};
pub use resample::{ResampleSpan, StreamResampler};
pub use segment::{
    RandomAccessSource, SegmentCore, SegmentGrid, SegmentInputReader, SegmentScratch, SegmentStems,
};
pub use separator::{
    FileStereoSource, MockSeparator, SliceSource, StemBuffer, StemError, StemKind, StemSeparator,
    StemSet, StemSetSink, StemSink, StereoSource, INTERFACE_VERSION,
};
pub use service::{
    clear_stem_cache, ModelGate, StemRequest, StemService, StemServiceConfig, StemServiceError,
};
pub use spectral::{Spectral, SpectralScratch};
pub use weights::{Downloader, LicensePrompt, UrlDownloader, WeightError, WeightManager};
