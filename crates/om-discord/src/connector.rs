//! Client for OpenMixer's local connector (`om-connector`): the source of the audio and the state.

use crate::{rest::error_message, DiscordError};
use std::io::Read;
use std::time::Duration;

/// `GET /state`, as JSON.
pub fn open_state(base_url: &str, token: &str) -> Result<serde_json::Value, DiscordError> {
    let text = get(base_url, "/state", token)?
        .into_string()
        .map_err(|e| DiscordError::Network(e.to_string()))?;
    serde_json::from_str(&text).map_err(|e| DiscordError::Protocol(e.to_string()))
}

/// `GET /audio.ogg`: the live mix, ending when the connection closes. A read that gets nothing for
/// ten seconds fails, so a reader thread is never stuck for good.
pub fn open_audio(base_url: &str, token: &str) -> Result<Box<dyn Read + Send>, DiscordError> {
    Ok(Box::new(get(base_url, "/audio.ogg", token)?.into_reader()))
}

fn get(base_url: &str, path: &str, token: &str) -> Result<ureq::Response, DiscordError> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(2))
        .timeout_read(Duration::from_secs(10))
        .redirects(0)
        .build();
    let url = format!("{}{path}", base_url.trim_end_matches('/'));
    let result = agent
        .get(&url)
        .set("Authorization", &format!("Bearer {token}"))
        .call();
    match result {
        Ok(response) if response.status() == 200 => Ok(response),
        Ok(response) | Err(ureq::Error::Status(_, response)) => Err(DiscordError::Http {
            status: response.status(),
            message: error_message(response, "error"),
        }),
        Err(ureq::Error::Transport(t)) => Err(DiscordError::Network(t.to_string())),
    }
}
