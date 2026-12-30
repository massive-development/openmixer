//! `om-broadcast`: live broadcast of the master output to an Icecast-compatible server.
//!
//! [`Broadcaster::create`] returns the audio half ([`BroadcastTap`]) and the control half
//! ([`BroadcastControl`]). While off, the tap is one relaxed atomic load. While streaming, the audio
//! thread only pushes interleaved `f32` frames into a preallocated `rtrb` ring; frames that do not
//! fit are dropped and counted. A worker thread resamples to 48 kHz, encodes Ogg Opus and sends it
//! as an HTTP source client (`PUT`, plain or TLS). A dropped connection is set up again with
//! backoff ([`Reconnect`]); track titles go in chained Ogg streams ([`TrackTags`]).
//!
//! Threads: `BroadcastTap::process` on the audio thread only; everything else on control threads.

mod cancel;
mod config;
mod control;
mod encode;
mod endpoint;
mod error;
mod http;
mod metadata;
mod pipeline;
mod resample;
mod silence;
mod status;
mod tap;
mod transport;
mod trust;
mod worker;

pub use config::{
    BroadcastConfig, Reconnect, DEFAULT_BITRATE_KBPS, MAX_BITRATE_KBPS, MIN_BITRATE_KBPS,
};
pub use control::{BroadcastControl, Broadcaster};
pub use error::BroadcastError;
pub use metadata::TrackTags;
pub use pipeline::OpusPipeline;
pub use status::{BroadcastState, BroadcastStatus, BroadcastSummary};
pub use tap::BroadcastTap;
