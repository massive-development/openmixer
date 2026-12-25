//! `om-connector`: an opt-in, local-only service that lets user-run bots follow the mixer over
//! loopback HTTP: the master audio as Ogg Opus, the mixed video as PNG frames, the state as JSON
//! and changes as server-sent events.
//!
//! Nothing listens until [`ConnectorServer::start`]. Endpoints (all but `/healthz` need the token, as
//! `Authorization: Bearer <token>` or `?token=`):
//!
//! | path | answer |
//! |---|---|
//! | `GET /healthz` | `{"ok":true,"v":1}` |
//! | `GET /state` | the full state |
//! | `GET /events` | SSE: `hello` with the full state, then `setStart`, `setEnd`, `deck`, `mix`, `broadcast`, `recording` |
//! | `GET /audio.ogg` | the live master as Ogg Opus |
//! | `GET /video.mjpg` | the mixed video, `multipart/x-mixed-replace` of `image/png` parts |
//! | `GET /video.png` | the latest mixed frame, `image/png` |
//!
//! [`ConnectorTap::channel`] returns the audio half ([`ConnectorTap`], audio thread) and the
//! [`AudioFeed`] the server reads. The state comes from a [`SnapshotSource`] and the pictures from
//! a [`VideoFeed`], both supplied by the host.

mod audio;
mod config;
mod endpoints;
mod error;
mod events;
mod fanout;
mod hub;
mod osc;
mod pump;
mod request;
mod response;
mod server;
mod set;
mod source;
mod sse;
mod state;
mod tap;
mod token;
mod video;
mod video_hub;
mod video_pump;

pub use config::{ConnectorConfig, DEFAULT_HOST, DEFAULT_MAX_CLIENTS, DEFAULT_PORT};
pub use error::ConnectorError;
pub use osc::OscEncoder;
pub use server::{ConnectorHandle, ConnectorServer, ConnectorStatus};
pub use set::SetTiming;
pub use source::{BeatPosition, SnapshotSource, SourceState, TrackMeta};
pub use tap::{AudioFeed, ConnectorTap};
pub use token::generate_token;
pub use video::{ConnectorVideoFrame, VideoFeed, VideoPoll};

/// Version of every JSON payload.
pub const SCHEMA_VERSION: u8 = 1;
