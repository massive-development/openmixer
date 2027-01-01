//! Admin-restricted slash commands: their registration payload and what Discord sends back.

use serde_json::{json, Value};

/// Server managers may run the bot's commands.
pub const MANAGE_GUILD: u64 = 1 << 5;
/// Administrators may always run them.
pub const ADMINISTRATOR: u64 = 1 << 3;

const VOICE_CHANNEL: u8 = 2;
const STAGE_CHANNEL: u8 = 13;

/// A slash command invocation from the gateway.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Interaction {
    pub id: String,
    pub token: String,
    pub guild_id: Option<String>,
    /// The member's permission bits; 0 in a direct message.
    pub permissions: u64,
    pub command: String,
    pub channel: Option<String>,
    pub stream_state: Option<String>,
}

impl Interaction {
    pub fn parse(data: &Value) -> Option<Self> {
        if data["type"].as_u64()? != 2 {
            return None;
        }
        let text = |value: &Value| value.as_str().map(str::to_string);
        let mut channel = None;
        let mut stream_state = None;
        for option in data["data"]["options"].as_array().into_iter().flatten() {
            let value = text(&option["value"]);
            match option["name"].as_str() {
                Some("channel" | "state") if value.is_none() => return None,
                Some("channel") => channel = value,
                Some("state") => stream_state = value,
                _ => {}
            }
        }
        let permissions = text(&data["member"]["permissions"])
            .and_then(|value| value.parse().ok())
            .unwrap_or(0);
        Some(Self {
            id: text(&data["id"])?,
            token: text(&data["token"])?,
            guild_id: text(&data["guild_id"]),
            permissions,
            command: text(&data["data"]["name"])?,
            channel,
            stream_state,
        })
    }

    pub fn is_admin(&self) -> bool {
        self.permissions & (ADMINISTRATOR | MANAGE_GUILD) != 0
    }
}

/// The guild commands registered on the bot application at start-up.
pub fn definitions() -> Value {
    json!([
        {
            "name": "join",
            "description": "Join a voice channel and stream the mix",
            "default_member_permissions": MANAGE_GUILD.to_string(),
            "options": [{
                "type": 7,
                "name": "channel",
                "description": "Voice channel to join (defaults to the configured channel)",
                "required": false,
                "channel_types": [VOICE_CHANNEL, STAGE_CHANNEL]
            }]
        },
        {
            "name": "leave",
            "description": "Leave the voice channel and wait for /join",
            "default_member_permissions": MANAGE_GUILD.to_string()
        },
        {
            "name": "stream",
            "description": "Start or pause streaming the mix",
            "default_member_permissions": MANAGE_GUILD.to_string(),
            "options": [{
                "type": 3,
                "name": "state",
                "description": "on to stream, off to pause",
                "required": false,
                "choices": [
                    { "name": "on", "value": "on" },
                    { "name": "off", "value": "off" }
                ]
            }]
        },
        {
            "name": "status",
            "description": "Show the bot's voice and streaming status",
            "default_member_permissions": MANAGE_GUILD.to_string()
        }
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_are_admin_only_and_cover_the_bot_controls() {
        let commands = definitions();
        let names: Vec<&str> = commands
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|c| c["name"].as_str())
            .collect();
        assert_eq!(names, ["join", "leave", "stream", "status"]);
        for command in commands.as_array().unwrap() {
            assert_eq!(command["default_member_permissions"], "32");
        }
        let channel_types = &commands[0]["options"][0]["channel_types"];
        assert_eq!(channel_types, &json!([2, 13]));
    }

    #[test]
    fn only_manage_server_or_administrator_may_run_commands() {
        for allowed in [MANAGE_GUILD, ADMINISTRATOR, MANAGE_GUILD | 1 << 10] {
            assert!(Interaction {
                permissions: allowed,
                ..interaction(json!(["join"]), "32")
            }
            .is_admin());
        }
        for denied in [0, 1 << 10, 1 << 11, 1 << 20] {
            assert!(!Interaction {
                permissions: denied,
                ..interaction(json!(["join"]), "32")
            }
            .is_admin());
        }
    }

    fn interaction(options: Value, permissions: &str) -> Interaction {
        let data = json!({
            "type": 2,
            "id": "900",
            "token": "abc",
            "guild_id": "100",
            "member": { "permissions": permissions },
            "data": { "name": "join", "options": options }
        });
        Interaction::parse(&data).unwrap()
    }

    #[test]
    fn options_and_permissions_are_read_from_the_payload() {
        let parsed = interaction(
            json!([
                { "name": "channel", "type": 7, "value": "200" },
                { "name": "state", "type": 3, "value": "off" }
            ]),
            "32",
        );
        assert_eq!(parsed.command, "join");
        assert_eq!(parsed.guild_id.as_deref(), Some("100"));
        assert_eq!(parsed.channel.as_deref(), Some("200"));
        assert_eq!(parsed.stream_state.as_deref(), Some("off"));
        assert!(parsed.is_admin());
        // Not an application command, or no id/token: not for us.
        let mut other = json!({ "type": 3, "id": "1", "token": "t", "data": { "name": "x" } });
        assert!(Interaction::parse(&other).is_none());
        other["type"] = json!(2);
        other.as_object_mut().unwrap().remove("id");
        assert!(Interaction::parse(&other).is_none());
    }
}
