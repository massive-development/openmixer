//! The Discord section: the built-in bot's switch, the music-rights notice, its channels and its
//! token. Accepted edits are stored in the `discord` preferences section and pushed to the app
//! through [`DiscordHost`]; the token goes to the host only and is never stored in preferences.

use super::{set_if_changed, SettingsError, SettingsResult};
use crate::preferences::{DiscordPrefs, Preferences};
use om_discord::config::is_snowflake;

pub const DISCORD_NEEDS_CONSENT: &str = "accept the music-rights notice before enabling";
pub const DISCORD_NEEDS_TOKEN: &str = "add the bot token first";
pub const DISCORD_NEEDS_VOICE: &str = "enter a voice channel ID";

/// What the Discord section needs from the app.
pub trait DiscordHost {
    /// Pushes the stored settings; a running bot restarts when they differ.
    fn apply(&mut self, prefs: &DiscordPrefs);
    /// Starts or stops the bot now. The stored value may already say so while a controller has
    /// switched the running bot the other way.
    fn set_enabled(&mut self, on: bool);
    fn has_token(&self) -> bool;
    /// Checks and keeps the token. The error must not repeat it.
    fn save_token(&mut self, token: &str) -> Result<(), String>;
    fn clear_token(&mut self);
}

pub struct DiscordSettingsPage<'a> {
    prefs: &'a mut Preferences,
    host: &'a mut dyn DiscordHost,
}

impl<'a> DiscordSettingsPage<'a> {
    pub fn new(prefs: &'a mut Preferences, host: &'a mut dyn DiscordHost) -> Self {
        Self { prefs, host }
    }

    pub fn settings(&self) -> &DiscordPrefs {
        &self.prefs.discord
    }

    /// True when the stored value changed; the bot follows either way. Switching on needs the
    /// notice accepted, a token and a voice channel.
    pub fn set_enabled(&mut self, on: bool) -> SettingsResult<bool> {
        if on {
            self.check_ready()?;
        }
        let changed = self.edit(|d| set_if_changed(&mut d.enabled, on))?;
        self.host.set_enabled(on);
        Ok(changed)
    }

    /// Taking the consent back also switches the bot off.
    pub fn set_consent(&mut self, accepted: bool) -> SettingsResult<bool> {
        self.edit(|d| {
            let consent = set_if_changed(&mut d.consent, accepted);
            let off = !accepted && set_if_changed(&mut d.enabled, false);
            consent || off
        })
    }

    /// A Discord channel id, or empty.
    pub fn set_voice_channel(&mut self, id: &str) -> SettingsResult<bool> {
        let id = channel_id(id, "voice channel ID")?;
        self.edit(|d| set_if_changed(&mut d.voice_channel_id, id))
    }

    /// A Discord channel id, or empty for no announcements.
    pub fn set_announce_channel(&mut self, id: &str) -> SettingsResult<bool> {
        let id = channel_id(id, "announcement channel ID")?;
        self.edit(|d| set_if_changed(&mut d.announce_channel_id, id))
    }

    /// Preferences are untouched, so this never asks for a save.
    pub fn save_token(&mut self, token: &str) -> SettingsResult<bool> {
        self.host
            .save_token(token)
            .map_err(SettingsError::Discord)?;
        Ok(false)
    }

    /// The bot cannot run without one, so it is switched off too.
    pub fn clear_token(&mut self) -> SettingsResult<bool> {
        self.host.clear_token();
        self.edit(|d| set_if_changed(&mut d.enabled, false))
    }

    fn check_ready(&self) -> SettingsResult<()> {
        let missing = if !self.prefs.discord.consent {
            DISCORD_NEEDS_CONSENT
        } else if !self.host.has_token() {
            DISCORD_NEEDS_TOKEN
        } else if !is_snowflake(&self.prefs.discord.voice_channel_id) {
            DISCORD_NEEDS_VOICE
        } else {
            return Ok(());
        };
        Err(SettingsError::Discord(missing.into()))
    }

    fn edit(&mut self, f: impl FnOnce(&mut DiscordPrefs) -> bool) -> SettingsResult<bool> {
        let changed = f(&mut self.prefs.discord);
        if changed {
            self.host.apply(&self.prefs.discord);
        }
        Ok(changed)
    }
}

fn channel_id(text: &str, field: &'static str) -> SettingsResult<String> {
    let id = text.trim();
    if id.is_empty() || is_snowflake(id) {
        Ok(id.to_owned())
    } else {
        Err(SettingsError::InvalidValue { field })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Host {
        applied: Vec<DiscordPrefs>,
        switched: Vec<bool>,
        token: Option<String>,
    }

    impl DiscordHost for Host {
        fn apply(&mut self, prefs: &DiscordPrefs) {
            self.applied.push(prefs.clone());
        }

        fn set_enabled(&mut self, on: bool) {
            self.switched.push(on);
        }

        fn has_token(&self) -> bool {
            self.token.is_some()
        }

        fn save_token(&mut self, token: &str) -> Result<(), String> {
            if token.is_empty() {
                return Err("bad token".into());
            }
            self.token = Some(token.into());
            Ok(())
        }

        fn clear_token(&mut self) {
            self.token = None;
        }
    }

    fn refusal(page: &mut DiscordSettingsPage<'_>) -> String {
        page.set_enabled(true).unwrap_err().to_string()
    }

    #[test]
    fn enabling_needs_consent_then_token_then_voice_channel() {
        let (mut prefs, mut host) = (Preferences::default(), Host::default());
        let mut page = DiscordSettingsPage::new(&mut prefs, &mut host);
        assert_eq!(refusal(&mut page), DISCORD_NEEDS_CONSENT);
        assert!(page.set_consent(true).unwrap());
        assert_eq!(refusal(&mut page), DISCORD_NEEDS_TOKEN);
        assert!(!page.save_token("a.b.c").unwrap());
        assert_eq!(refusal(&mut page), DISCORD_NEEDS_VOICE);
        assert!(page.set_voice_channel(" 123 ").unwrap());
        // The announcement channel stays optional.
        assert!(page.set_enabled(true).unwrap());
        assert!(!page.set_enabled(true).unwrap());
        assert_eq!(host.switched, [true, true]);
        assert_eq!(prefs.discord.voice_channel_id, "123");
        assert!(prefs.discord.enabled);
    }

    #[test]
    fn bad_channel_ids_change_nothing_and_empty_clears() {
        let (mut prefs, mut host) = (Preferences::default(), Host::default());
        let mut page = DiscordSettingsPage::new(&mut prefs, &mut host);
        for bad in ["abc", "0", "12 3", "-5", "99999999999999999999999"] {
            assert!(page.set_voice_channel(bad).is_err(), "{bad}");
            assert!(page.set_announce_channel(bad).is_err(), "{bad}");
        }
        assert!(host.applied.is_empty());
        let mut page = DiscordSettingsPage::new(&mut prefs, &mut host);
        assert!(page.set_announce_channel("42").unwrap());
        assert!(page.set_announce_channel("").unwrap());
        assert_eq!(prefs.discord, DiscordPrefs::default());
    }

    #[test]
    fn taking_back_consent_or_the_token_switches_off() {
        let (mut prefs, mut host) = (Preferences::default(), Host::default());
        let mut page = DiscordSettingsPage::new(&mut prefs, &mut host);
        page.set_consent(true).unwrap();
        page.save_token("a.b.c").unwrap();
        page.set_voice_channel("1").unwrap();
        page.set_enabled(true).unwrap();
        assert!(page.clear_token().unwrap());
        assert!(!page.settings().enabled);
        page.save_token("a.b.c").unwrap();
        page.set_enabled(true).unwrap();
        assert!(page.set_consent(false).unwrap());
        assert!(!page.settings().enabled);
        assert!(page.set_enabled(false).is_ok());
    }

    #[test]
    fn a_refused_token_is_reported() {
        let (mut prefs, mut host) = (Preferences::default(), Host::default());
        let mut page = DiscordSettingsPage::new(&mut prefs, &mut host);
        assert_eq!(page.save_token("").unwrap_err().to_string(), "bad token");
        assert!(host.token.is_none() && host.applied.is_empty());
    }
}
