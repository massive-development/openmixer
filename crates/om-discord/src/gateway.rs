//! The main Discord gateway (API v10, JSON): login, heartbeats and voice state.

use crate::commands::Interaction;
use crate::ws::{Frame, Ws};
use crate::DiscordError;
use serde_json::{json, Value};
use std::time::{Duration, Instant};

pub const DEFAULT_GATEWAY_URL: &str = "wss://gateway.discord.gg/?v=10&encoding=json";
const QUERY: &str = "v=10&encoding=json";
// GUILDS only: it carries voice states and needs no privileged approval.
const INTENTS: u64 = 1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GatewayEvent {
    Hello {
        heartbeat_interval: Duration,
    },
    Ready {
        user_id: String,
        session_id: String,
        resume_url: String,
    },
    Resumed,
    VoiceState {
        guild_id: String,
        channel_id: Option<String>,
        user_id: String,
        session_id: String,
    },
    VoiceServer {
        guild_id: String,
        token: String,
        /// `None` while Discord is finding a new server.
        endpoint: Option<String>,
    },
    Interaction(Interaction),
    HeartbeatAck,
    Reconnect,
    InvalidSession {
        resumable: bool,
    },
}

pub struct GatewaySession {
    ws: Ws,
    interval: Option<Duration>,
    next_beat: Instant,
    awaiting_ack: bool,
    seq: Option<u64>,
}

impl GatewaySession {
    pub fn connect(url: &str) -> Result<Self, DiscordError> {
        Ok(Self {
            ws: Ws::connect(&with_query(url))?,
            interval: None,
            next_beat: Instant::now(),
            awaiting_ack: false,
            seq: None,
        })
    }

    /// Returns the next event already received; once there is none, sends any due heartbeat.
    pub fn poll(&mut self) -> Result<Option<GatewayEvent>, DiscordError> {
        // Read first: an ACK that is waiting must count before the next beat is judged.
        while let Some(frame) = self.ws.poll().map_err(classify)? {
            let Frame::Json(message) = frame else {
                continue;
            };
            if let Some(event) = self.handle(&message)? {
                return Ok(Some(event));
            }
        }
        self.heartbeat_if_due()?;
        Ok(None)
    }

    pub fn identify(&mut self, token: &str) -> Result<(), DiscordError> {
        let properties = json!({ "os": "linux", "browser": "openmixer", "device": "openmixer" });
        self.ws.send(&json!({ "op": 2, "d": {
            "token": token, "intents": INTENTS, "properties": properties, "compress": false
        }}))
    }

    /// Takes up an earlier session; `seq` is the last dispatch number seen on it.
    pub fn resume(
        &mut self,
        token: &str,
        session_id: &str,
        seq: Option<u64>,
    ) -> Result<(), DiscordError> {
        self.seq = seq;
        self.ws.send(&json!({ "op": 6, "d": {
            "token": token, "session_id": session_id, "seq": seq
        }}))
    }

    /// Joins `channel_id`, or leaves voice when it is `None`.
    pub fn voice_state_update(
        &mut self,
        guild_id: &str,
        channel_id: Option<&str>,
    ) -> Result<(), DiscordError> {
        self.ws.send(&json!({ "op": 4, "d": {
            "guild_id": guild_id, "channel_id": channel_id, "self_mute": false, "self_deaf": true
        }}))
    }

    pub fn send_heartbeat(&mut self) -> Result<(), DiscordError> {
        self.awaiting_ack = true;
        self.ws.send(&json!({ "op": 1, "d": self.seq }))
    }

    pub fn seq(&self) -> Option<u64> {
        self.seq
    }

    pub fn close(&mut self) {
        self.ws.close();
    }

    fn heartbeat_if_due(&mut self) -> Result<(), DiscordError> {
        let Some(interval) = self.interval else {
            return Ok(());
        };
        if Instant::now() < self.next_beat {
            return Ok(());
        }
        // No answer to the last beat means the connection is dead.
        if self.awaiting_ack {
            return Err(DiscordError::Network(
                "gateway heartbeat not answered".into(),
            ));
        }
        self.next_beat = Instant::now() + interval;
        self.send_heartbeat()
    }

    fn handle(&mut self, message: &Value) -> Result<Option<GatewayEvent>, DiscordError> {
        if let Some(seq) = message["s"].as_u64() {
            self.seq = Some(seq);
        }
        let data = &message["d"];
        Ok(match message["op"].as_u64() {
            Some(0) => dispatch(message["t"].as_str().unwrap_or(""), data),
            Some(1) => {
                self.send_heartbeat()?;
                None
            }
            Some(7) => Some(GatewayEvent::Reconnect),
            Some(9) => Some(GatewayEvent::InvalidSession {
                resumable: data.as_bool().unwrap_or(false),
            }),
            Some(10) => Some(self.hello(data)?),
            Some(11) => {
                self.awaiting_ack = false;
                Some(GatewayEvent::HeartbeatAck)
            }
            _ => None,
        })
    }

    fn hello(&mut self, data: &Value) -> Result<GatewayEvent, DiscordError> {
        let millis = data["heartbeat_interval"]
            .as_u64()
            .filter(|&ms| ms > 0)
            .ok_or_else(|| DiscordError::Protocol("Hello without a heartbeat interval".into()))?;
        let heartbeat_interval = Duration::from_millis(millis);
        self.interval = Some(heartbeat_interval);
        // Discord asks for the first beat part-way into the interval.
        self.next_beat = Instant::now() + heartbeat_interval / 2;
        Ok(GatewayEvent::Hello { heartbeat_interval })
    }
}

fn dispatch(kind: &str, data: &Value) -> Option<GatewayEvent> {
    let text = |value: &Value| value.as_str().map(str::to_string);
    match kind {
        "READY" => Some(GatewayEvent::Ready {
            user_id: text(&data["user"]["id"])?,
            session_id: text(&data["session_id"])?,
            resume_url: text(&data["resume_gateway_url"])?,
        }),
        "RESUMED" => Some(GatewayEvent::Resumed),
        "VOICE_STATE_UPDATE" => Some(GatewayEvent::VoiceState {
            guild_id: text(&data["guild_id"])?,
            channel_id: text(&data["channel_id"]),
            user_id: text(&data["user_id"])?,
            session_id: text(&data["session_id"])?,
        }),
        "VOICE_SERVER_UPDATE" => Some(GatewayEvent::VoiceServer {
            guild_id: text(&data["guild_id"])?,
            token: text(&data["token"])?,
            endpoint: text(&data["endpoint"]),
        }),
        "INTERACTION_CREATE" => Interaction::parse(data).map(GatewayEvent::Interaction),
        _ => None,
    }
}

// Discord's gateway close codes: which ones a reconnect cannot fix.
fn classify(error: DiscordError) -> DiscordError {
    let DiscordError::Closed {
        code: Some(code), ..
    } = error
    else {
        return error;
    };
    let reason = match code {
        4004 => return DiscordError::Unauthorized,
        4010 => "invalid shard",
        4011 => "sharding required",
        4012 => "unsupported API version",
        4013 => "invalid intents",
        4014 => "intents not allowed",
        // Not authenticated, bad sequence or timed out: only a new login works.
        4003 | 4007 | 4009 => return DiscordError::SessionEnded,
        _ => return error,
    };
    DiscordError::Rejected { code, reason }
}

/// Discord hands out a bare resume URL; the version and encoding have to be added again.
fn with_query(url: &str) -> String {
    if url.contains('?') {
        return url.to_string();
    }
    format!("{}/?{QUERY}", url.trim_end_matches('/'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn closed(code: u16) -> DiscordError {
        classify(DiscordError::Closed {
            code: Some(code),
            reason: String::new(),
        })
    }

    #[test]
    fn close_codes_are_sorted_into_fatal_and_retryable() {
        assert!(matches!(closed(4004), DiscordError::Unauthorized));
        assert!(closed(4014).is_fatal());
        for code in [1001, 4000, 4007, 4008, 4009] {
            assert!(!closed(code).is_fatal(), "{code}");
        }
        for code in [4003, 4007, 4009] {
            assert!(matches!(closed(code), DiscordError::SessionEnded), "{code}");
        }
    }

    #[test]
    fn resume_urls_get_the_query_back() {
        assert_eq!(
            with_query("wss://x.discord.gg"),
            format!("wss://x.discord.gg/?{QUERY}")
        );
        assert_eq!(with_query(DEFAULT_GATEWAY_URL), DEFAULT_GATEWAY_URL);
    }
}
