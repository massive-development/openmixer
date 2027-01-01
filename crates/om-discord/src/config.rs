//! Bot settings and the helpers that derive values from them.

use crate::DiscordError;
use base64::{engine::general_purpose::STANDARD_NO_PAD, Engine};

// View Channel (1<<10), Send Messages (1<<11), Connect (1<<20), Speak (1<<21): all the bot ever does.
const PERMISSIONS: u64 = 3_148_800;

/// What the user enters for their own bot application.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct DiscordConfig {
    pub token: String,
    pub voice_channel_id: String,
    /// Where text messages go; empty when unused.
    pub announce_channel_id: String,
}

// Hand-written so the token cannot reach a log through `{:?}`.
impl std::fmt::Debug for DiscordConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DiscordConfig")
            .field("token", &"<hidden>")
            .field("voice_channel_id", &self.voice_channel_id)
            .field("announce_channel_id", &self.announce_channel_id)
            .finish()
    }
}

impl DiscordConfig {
    pub fn validate(&self) -> Result<(), DiscordError> {
        let invalid = DiscordError::InvalidConfig;
        if self.token.is_empty()
            || self
                .token
                .chars()
                .any(|c| c.is_whitespace() || c.is_control())
        {
            return Err(invalid("the bot token is empty or contains spaces"));
        }
        if !is_snowflake(&self.voice_channel_id) {
            return Err(invalid(
                "the voice channel id must be a Discord id (digits)",
            ));
        }
        if !self.announce_channel_id.is_empty() && !is_snowflake(&self.announce_channel_id) {
            return Err(invalid(
                "the announce channel id must be a Discord id (digits)",
            ));
        }
        Ok(())
    }
}

/// A Discord id: a non-zero unsigned 64-bit number in decimal.
pub fn is_snowflake(id: &str) -> bool {
    id.bytes().all(|b| b.is_ascii_digit()) && id.parse::<u64>().is_ok_and(|n| n != 0)
}

/// The bot's user id, which is the base64 first part of its token.
pub fn bot_user_id_from_token(token: &str) -> Option<String> {
    let (first, _) = token.split_once('.')?;
    let bytes = STANDARD_NO_PAD.decode(first.trim_end_matches('=')).ok()?;
    let id = String::from_utf8(bytes).ok()?;
    is_snowflake(&id).then_some(id)
}

/// The page where the user adds their bot to a server, with room for slash commands.
pub fn invite_url(client_id: &str) -> String {
    format!(
        "https://discord.com/oauth2/authorize?client_id={client_id}&scope=bot%20applications.commands&permissions={PERMISSIONS}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(token: &str, voice: &str, announce: &str) -> DiscordConfig {
        DiscordConfig {
            token: token.into(),
            voice_channel_id: voice.into(),
            announce_channel_id: announce.into(),
        }
    }

    #[test]
    fn user_id_comes_from_the_token() {
        // base64("123456789012345678"), then a fake timestamp and signature.
        let token = "MTIzNDU2Nzg5MDEyMzQ1Njc4.GaBcDe.sig";
        assert_eq!(
            bot_user_id_from_token(token).as_deref(),
            Some("123456789012345678")
        );
        assert_eq!(
            bot_user_id_from_token("MTIzNA==.a.b").as_deref(),
            Some("1234")
        );
    }

    #[test]
    fn bad_tokens_have_no_user_id() {
        for token in ["", "nodots", "!!!.a.b", "aGVsbG8.a.b", ".a.b"] {
            assert_eq!(bot_user_id_from_token(token), None, "{token}");
        }
    }

    #[test]
    fn invite_url_asks_for_the_four_permissions() {
        assert_eq!(
            (1u64 << 10) | (1 << 11) | (1 << 20) | (1 << 21),
            PERMISSIONS
        );
        assert_eq!(
            invite_url("42"),
            "https://discord.com/oauth2/authorize?client_id=42&scope=bot%20applications.commands&permissions=3148800"
        );
    }

    #[test]
    fn validation_rejects_empty_and_bad_values() {
        assert!(config("a.b.c", "5", "").validate().is_ok());
        assert!(config("a.b.c", "5", "6").validate().is_ok());
        for bad in [
            config("", "5", ""),
            config("a b", "5", ""),
            config("t\n", "5", ""),
            config("t", "", ""),
            config("t", "0", ""),
            config("t", "12x", ""),
            config("t", "+12", ""),
            config("t", "99999999999999999999999", ""),
            config("t", "5", "../x"),
        ] {
            assert!(bad.validate().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn debug_output_hides_the_token() {
        let text = format!("{:?}", config("secret-token", "5", ""));
        assert!(!text.contains("secret-token"));
    }
}
