//! A small Discord bot client for OpenMixer: the user's own bot joins one voice channel, sends the
//! mix as Opus packets and posts text messages. Blocking I/O on std threads; no async runtime.
//!
//! **End-to-end encryption (DAVE) is not implemented.** Discord requires it in voice channels (not
//! in stage channels) and closes other clients with code 4017, which surfaces as
//! [`DiscordError::E2eeRequired`].

pub mod bot;
pub mod config;
pub mod connector;
mod error;
pub mod gateway;
pub mod ogg;
pub mod rest;
pub mod rtp;
mod stream;
mod util;
pub mod voice;
mod ws;

pub use bot::{run_bot, BotEndpoints, BotPhase, BotStatus};
pub use config::{bot_user_id_from_token, invite_url, DiscordConfig};
pub use error::DiscordError;
pub use ogg::OggPacketReader;
