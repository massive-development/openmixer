#![forbid(unsafe_code)]

//! Audio-thread engine: FX rack, insert chains, mixer, decks (rubato varispeed, Rubber Band key-lock),
//! sync, sampler, recorder, EBU R128 loudness meter and output routing. The device layer is in
//! `om-audio`. Nothing here allocates, locks or does I/O in
//! `process` paths; buffers are sized in `prepare`.

#[cfg(all(test, debug_assertions))]
mod alloc_guard;
#[cfg(all(test, debug_assertions))]
mod rubato_eval;

pub mod callback;
pub mod deck;
pub mod deck_control;
#[cfg(feature = "ffmpeg")]
pub mod decode_ffmpeg;
pub mod dj_engine;
pub mod dvs;
pub mod fx;
pub mod fx_routing;
pub mod grid;
pub mod latency;
pub mod loudness;
pub mod mixer;
pub mod output;
pub mod quantizer;
pub mod recorder;
pub mod resample;
pub mod sampler;
pub mod slip;
mod stage;
pub mod stem_control;
mod stem_gate;
pub mod sync;
pub mod timecode;
pub mod video;

pub use callback::AudioCallback;
pub use deck_control::DeckControl;
pub use dj_engine::{DjEngine, DjEngineAudio};
pub use dvs::{DvsLink, DvsThruTap};
pub use fx_routing::FxRouting;
pub use latency::{LatencyMonitor, LatencyStats};
pub use loudness::{
    Loudness, LoudnessAnalyser, LoudnessControl, LoudnessError, LoudnessReading, LoudnessTap,
};
pub use mixer::{ChannelInput, Mixer, MixerControl, MASTER_CEILING, MAX_COMPENSATION_SECONDS};
pub use om_dsp::MAX_STEM_GAIN;
pub use output::{OutputPairs, OutputRouter, NO_PAIR};
pub use recorder::{
    RecordError, RecordFormat, RecordSettings, RecordState, RecordStatus, RecordSummary, Recorder,
    RecorderControl, RecorderTap,
};
pub use sampler::{PadMode, Sample, SampleRegistry, SamplerAudio, SamplerControl, SamplerError};
pub use stage::{
    ProcessStage, StageChain, StageInsert, FIRST_PLUGIN_SLOT, INTERFACE_VERSION, MAX_STAGES,
};
pub use stem_control::{EngineCommands, StemSetEntry, StemSetRegistry};
pub use stem_gate::QueuedStem;
pub use sync::{KeepSync, Sync, SyncMode, SyncSettings, SyncState, TempoMatch};
pub use timecode::{TimecodeClock, TimecodeLink};
pub use video::VideoLink;
