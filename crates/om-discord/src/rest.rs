//! The REST calls the bot needs.

use crate::{config::is_snowflake, DiscordError};
use serde::Deserialize;
use serde_json::Value;
use std::time::Duration;

pub const DEFAULT_API_BASE: &str = "https://discord.com/api/v10";
const MAX_MESSAGE_CHARS: usize = 2000;
/// An interaction reply that only the member who ran the command can see.
const EPHEMERAL: u64 = 64;

#[derive(Debug, Clone, Deserialize)]
pub struct User {
    pub id: String,
    pub username: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Channel {
    pub id: String,
    pub guild_id: Option<String>,
    pub name: Option<String>,
    /// 2 is a voice channel, 13 a stage channel.
    #[serde(rename = "type")]
    pub kind: u8,
}

/// A client bound to one bot token. Cheap to clone.
#[derive(Clone)]
pub struct Client {
    agent: ureq::Agent,
    base: String,
    token: String,
}

impl Client {
    pub fn new(token: &str, base_url: &str) -> Self {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(5))
            .timeout(Duration::from_secs(10))
            .user_agent("DiscordBot (openmixer, 0.1)")
            .build();
        Self {
            agent,
            base: base_url.trim_end_matches('/').to_string(),
            token: token.to_string(),
        }
    }

    /// `GET /users/@me`: proves the token works.
    pub fn current_user(&self) -> Result<User, DiscordError> {
        self.get("/users/@me")
    }

    pub fn channel(&self, id: &str) -> Result<Channel, DiscordError> {
        self.get(&format!("/channels/{}", checked_id(id)?))
    }

    pub fn create_message(&self, channel_id: &str, content: &str) -> Result<(), DiscordError> {
        check_content(content)?;
        let path = format!("/channels/{}/messages", checked_id(channel_id)?);
        // Track titles are untrusted text: never let them ping anyone.
        let body = serde_json::json!({ "content": content, "allowed_mentions": { "parse": [] } });
        self.post_json(&path, &body)
    }

    /// Replaces the bot's guild slash commands.
    pub fn register_commands(
        &self,
        application_id: &str,
        guild_id: &str,
        commands: &Value,
    ) -> Result<(), DiscordError> {
        let path = format!(
            "/applications/{}/guilds/{}/commands",
            checked_id(application_id)?,
            checked_id(guild_id)?
        );
        self.put_json(&path, commands)
    }

    /// Answers a slash command with a short message only its invoker sees.
    pub fn respond_interaction(
        &self,
        id: &str,
        token: &str,
        content: &str,
    ) -> Result<(), DiscordError> {
        check_content(content)?;
        let token = checked_token(token)?;
        let path = format!("/interactions/{}/{token}/callback", checked_id(id)?);
        let body = serde_json::json!({
            "type": 4,
            "data": { "content": content, "flags": EPHEMERAL, "allowed_mentions": { "parse": [] } }
        });
        self.post_json(&path, &body)
    }

    fn post_json(&self, path: &str, body: &Value) -> Result<(), DiscordError> {
        self.send_json("POST", path, body)
    }

    fn put_json(&self, path: &str, body: &Value) -> Result<(), DiscordError> {
        self.send_json("PUT", path, body)
    }

    fn send_json(&self, method: &str, path: &str, body: &Value) -> Result<(), DiscordError> {
        self.request(method, path)
            .set("Content-Type", "application/json")
            .send_string(&body.to_string())
            .map_err(api_error)?;
        Ok(())
    }

    fn request(&self, method: &str, path: &str) -> ureq::Request {
        self.agent
            .request(method, &format!("{}{path}", self.base))
            .set("Authorization", &format!("Bot {}", self.token))
    }

    fn get<T: serde::de::DeserializeOwned>(&self, path: &str) -> Result<T, DiscordError> {
        let response = self.request("GET", path).call().map_err(api_error)?;
        let text = response
            .into_string()
            .map_err(|e| DiscordError::Network(e.to_string()))?;
        serde_json::from_str(&text).map_err(|e| DiscordError::Protocol(e.to_string()))
    }
}

// Ids go into the URL path, so only digits may pass.
fn checked_id(id: &str) -> Result<&str, DiscordError> {
    is_snowflake(id)
        .then_some(id)
        .ok_or(DiscordError::InvalidConfig(
            "a channel id must be a Discord id (digits)",
        ))
}

// Interaction tokens go into the URL path too; Discord's are URL-safe.
fn checked_token(token: &str) -> Result<&str, DiscordError> {
    let shaped = !token.is_empty()
        && token.len() <= 1024
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
    shaped.then_some(token).ok_or(DiscordError::InvalidConfig(
        "the interaction token is malformed",
    ))
}

fn check_content(content: &str) -> Result<(), DiscordError> {
    let length = content.chars().count();
    if length == 0 || length > MAX_MESSAGE_CHARS {
        return Err(DiscordError::InvalidConfig(
            "a message must be 1 to 2000 characters",
        ));
    }
    Ok(())
}

fn api_error(error: ureq::Error) -> DiscordError {
    match error {
        ureq::Error::Status(401, _) => DiscordError::Unauthorized,
        ureq::Error::Status(status, response) => DiscordError::Http {
            status,
            message: error_message(response, "message"),
        },
        ureq::Error::Transport(t) => DiscordError::Network(t.to_string()),
    }
}

/// The `field` of a JSON error body, or the status text when there is none.
pub(crate) fn error_message(response: ureq::Response, field: &str) -> String {
    let fallback = response.status_text().to_string();
    response
        .into_string()
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|body| body[field].as_str().map(str::to_string))
        .unwrap_or(fallback)
}
