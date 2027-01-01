//! A small Discord bot client for OpenMixer: the user's own bot joins one voice channel, sends the
//! mix as Opus packets and posts text messages. Blocking I/O on std threads; no async runtime.
//!
//! The audio is end-to-end encrypted with Discord's DAVE protocol (the `davey` crate) whenever the
//! voice server asks for it, which voice channels do; stage channels stay transport-encrypted only.
//! Should Discord still refuse the connection (code 4017), that is [`DiscordError::E2eeRequired`].

pub mod bot;
pub mod commands;
pub mod config;
pub mod connector;
mod dave;
mod error;
pub mod gateway;
mod link;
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
