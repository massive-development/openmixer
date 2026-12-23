//! `om-connector`: an opt-in, local-only service that lets user-run bots follow the mixer over
//! loopback HTTP: the master audio as Ogg Opus, the state as JSON and changes as server-sent events.
//!
//! Nothing listens until [`ConnectorServer::start`]. Endpoints (all but `/healthz` need the token, as
//! `Authorization: Bearer <token>` or `?token=`):
//!
//! | path | answer |
//! |---|---|
//! | `GET /healthz` | `{"ok":true,"v":1}` |
//! | `GET /state` | the full state |
//! | `GET /events` | SSE: `hello` with the full state, then `deck`, `mix`, `broadcast`, `recording` |
//! | `GET /audio.ogg` | the live master as Ogg Opus |
//!
//! [`ConnectorTap::channel`] returns the audio half ([`ConnectorTap`], audio thread) and the
//! [`AudioFeed`] the server reads. The state comes from a [`SnapshotSource`] the host supplies.

mod audio;
mod config;
mod endpoints;
mod error;
mod events;
mod hub;
mod pump;
mod request;
mod response;
mod server;
mod source;
mod sse;
mod state;
mod tap;
mod token;

pub use config::{ConnectorConfig, DEFAULT_HOST, DEFAULT_MAX_CLIENTS, DEFAULT_PORT};
pub use error::ConnectorError;
pub use server::{ConnectorHandle, ConnectorServer, ConnectorStatus};
pub use source::{SnapshotSource, SourceState, TrackMeta};
pub use tap::{AudioFeed, ConnectorTap};
pub use token::generate_token;

/// Version of every JSON payload.
pub const SCHEMA_VERSION: u8 = 1;
