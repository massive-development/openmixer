//! One voice connection (voice gateway v9 plus UDP): handshake, heartbeats and media.

use crate::rtp::{self, RtpSender};
use crate::util::{cancellable, check_stop, wait_for};
use crate::{ws::Ws, DiscordError};
use serde_json::{json, Value};
use std::io::ErrorKind;
use std::net::UdpSocket;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const STEP_TIMEOUT: Duration = Duration::from_secs(10);
const DISCOVERY_ATTEMPTS: u32 = 3;
const DISCOVERY_WAIT: Duration = Duration::from_millis(1500);

/// Everything the gateway told us that a voice connection needs.
pub struct VoiceParams {
    pub url: String,
    pub guild_id: String,
    pub channel_id: String,
    pub user_id: String,
    pub session_id: String,
    pub token: String,
}

/// The WebSocket URL for a voice endpoint, which Discord gives as `host:port`.
pub fn voice_url(endpoint: &str) -> String {
    if !endpoint.starts_with("ws://") && !endpoint.starts_with("wss://") {
        return format!("wss://{endpoint}/?v=9");
    }
    if endpoint.contains('?') {
        return endpoint.to_string();
    }
    format!("{}/?v=9", endpoint.trim_end_matches('/'))
}

pub struct VoiceSession {
    link: Link,
    udp: UdpSocket,
    rtp: RtpSender,
    ssrc: u32,
}

impl VoiceSession {
    /// Runs the whole handshake; the session is ready for [`VoiceSession::send_frame`].
    pub fn connect(params: &VoiceParams, stop: &AtomicBool) -> Result<Self, DiscordError> {
        let url = params.url.clone();
        let mut link = Link::new(cancellable(stop, move || Ws::connect(&url))?);
        link.identify(params)?;
        let ready = link.wait_op(2, stop, "the voice server")?;
        let (ssrc, udp) = open_udp(&ready)?;
        let (address, port) = discover(&udp, ssrc, stop)?;
        link.ws
            .send(&json!({ "op": 1, "d": { "protocol": "udp", "data": {
                "address": address, "port": port, "mode": rtp::MODE
            }}}))?;
        let key = session_key(&link.wait_op(4, stop, "the voice session key")?)?;
        let mut session = Self {
            link,
            udp,
            rtp: RtpSender::new(key, ssrc, random()?),
            ssrc,
        };
        session.set_speaking(true)?;
        Ok(session)
    }

    /// Keeps the heartbeat going and reports a closed connection.
    pub fn poll(&mut self) -> Result<(), DiscordError> {
        while self.link.pump()?.is_some() {}
        Ok(())
    }

    pub fn set_speaking(&mut self, speaking: bool) -> Result<(), DiscordError> {
        // 1 is the "microphone" speaking flag.
        self.link.ws.send(&json!({ "op": 5, "d": {
            "speaking": u8::from(speaking), "delay": 0, "ssrc": self.ssrc
        }}))
    }

    /// Encrypts and sends one 20 ms Opus packet.
    pub fn send_frame(&mut self, opus: &[u8]) -> Result<(), DiscordError> {
        self.udp
            .send(&self.rtp.packet(opus))
            .map(drop)
            .map_err(network)
    }

    pub fn close(&mut self) {
        self.link.ws.close();
    }
}

/// The voice WebSocket with its heartbeat state.
struct Link {
    ws: Ws,
    interval: Option<Duration>,
    next_beat: Instant,
    awaiting_ack: bool,
    // Last server sequence number; -1 before any.
    seq: i64,
}

impl Link {
    fn new(ws: Ws) -> Self {
        Self {
            ws,
            interval: None,
            next_beat: Instant::now(),
            awaiting_ack: false,
            seq: -1,
        }
    }

    fn identify(&mut self, params: &VoiceParams) -> Result<(), DiscordError> {
        self.ws.send(&json!({ "op": 0, "d": {
            "server_id": params.guild_id, "channel_id": params.channel_id,
            "user_id": params.user_id, "session_id": params.session_id,
            "token": params.token, "video": false, "max_dave_protocol_version": 0
        }}))
    }

    fn wait_op(
        &mut self,
        op: u64,
        stop: &AtomicBool,
        what: &'static str,
    ) -> Result<Value, DiscordError> {
        wait_for(stop, STEP_TIMEOUT, what, || {
            Ok(self
                .pump()?
                .filter(|m| m["op"] == op)
                .map(|mut m| m["d"].take()))
        })
    }

    // Reads one message and does the bookkeeping on it. A heartbeat is only judged overdue once
    // nothing is waiting, so an unread ACK still counts.
    fn pump(&mut self) -> Result<Option<Value>, DiscordError> {
        let Some(message) = self.ws.poll().map_err(classify)? else {
            self.heartbeat_if_due()?;
            return Ok(None);
        };
        if let Some(seq) = message["seq"].as_i64() {
            self.seq = seq;
        }
        match message["op"].as_u64() {
            Some(3) => self.send_heartbeat()?,
            Some(6) => self.awaiting_ack = false,
            Some(8) => self.hello(&message["d"])?,
            _ => {}
        }
        Ok(Some(message))
    }

    fn hello(&mut self, data: &Value) -> Result<(), DiscordError> {
        let millis = data["heartbeat_interval"]
            .as_f64()
            .filter(|&ms| ms >= 1.0)
            .ok_or_else(|| protocol("voice Hello without a heartbeat interval"))?;
        let interval = Duration::from_millis(millis as u64);
        self.interval = Some(interval);
        self.next_beat = Instant::now() + interval / 2;
        Ok(())
    }

    fn heartbeat_if_due(&mut self) -> Result<(), DiscordError> {
        let Some(interval) = self.interval else {
            return Ok(());
        };
        if Instant::now() < self.next_beat {
            return Ok(());
        }
        if self.awaiting_ack {
            return Err(network("voice heartbeat not answered"));
        }
        self.next_beat = Instant::now() + interval;
        self.awaiting_ack = true;
        self.send_heartbeat()
    }

    fn send_heartbeat(&mut self) -> Result<(), DiscordError> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let millis = now.map_or(0, |d| d.as_millis() as u64);
        self.ws
            .send(&json!({ "op": 3, "d": { "t": millis, "seq_ack": self.seq } }))
    }
}

fn open_udp(ready: &Value) -> Result<(u32, UdpSocket), DiscordError> {
    let offered = ready["modes"]
        .as_array()
        .is_some_and(|modes| modes.iter().any(|m| m == rtp::MODE));
    if !offered {
        return Err(DiscordError::CryptoModeUnavailable);
    }
    let number = |key: &str| ready[key].as_u64();
    let ssrc = number("ssrc").and_then(|n| u32::try_from(n).ok());
    let port = number("port").and_then(|n| u16::try_from(n).ok());
    let (Some(ssrc), Some(port), Some(ip)) = (ssrc, port, ready["ip"].as_str()) else {
        return Err(protocol("voice Ready is missing the address"));
    };
    let udp = UdpSocket::bind("0.0.0.0:0").map_err(network)?;
    udp.connect((ip, port)).map_err(network)?;
    Ok((ssrc, udp))
}

fn discover(udp: &UdpSocket, ssrc: u32, stop: &AtomicBool) -> Result<(String, u16), DiscordError> {
    udp.set_read_timeout(Some(Duration::from_millis(100)))
        .map_err(network)?;
    for _ in 0..DISCOVERY_ATTEMPTS {
        udp.send(&rtp::discovery_request(ssrc)).map_err(network)?;
        if let Some(found) = read_discovery(udp, ssrc, stop)? {
            return Ok(found);
        }
    }
    Err(DiscordError::Timeout("UDP discovery (is UDP blocked?)"))
}

fn read_discovery(
    udp: &UdpSocket,
    ssrc: u32,
    stop: &AtomicBool,
) -> Result<Option<(String, u16)>, DiscordError> {
    let end = Instant::now() + DISCOVERY_WAIT;
    let mut buffer = [0; 128];
    while Instant::now() < end {
        check_stop(stop)?;
        match udp.recv(&mut buffer) {
            Ok(length) => {
                if let Some(found) = rtp::parse_discovery(&buffer[..length], ssrc) {
                    return Ok(Some(found));
                }
            }
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(e) => return Err(network(e)),
        }
    }
    Ok(None)
}

fn session_key(description: &Value) -> Result<[u8; 32], DiscordError> {
    if description["dave_protocol_version"].as_u64().unwrap_or(0) != 0 {
        return Err(DiscordError::E2eeRequired);
    }
    if description["mode"] != rtp::MODE {
        return Err(DiscordError::CryptoModeUnavailable);
    }
    serde_json::from_value(description["secret_key"].clone())
        .map_err(|_| protocol("the voice session key is not 32 bytes"))
}

fn random() -> Result<[u8; 10], DiscordError> {
    let mut bytes = [0; 10];
    getrandom::fill(&mut bytes).map_err(network)?;
    Ok(bytes)
}

// Voice close codes: which ones a rejoin cannot fix.
fn classify(error: DiscordError) -> DiscordError {
    let DiscordError::Closed {
        code: Some(code), ..
    } = error
    else {
        return error;
    };
    let reason = match code {
        4014 => "removed from the voice channel",
        4021 => "rate limited",
        4022 => "the call ended",
        4016 => return DiscordError::CryptoModeUnavailable,
        4017 => return DiscordError::E2eeRequired,
        _ => return error,
    };
    DiscordError::Rejected { code, reason }
}

fn network(error: impl std::fmt::Display) -> DiscordError {
    DiscordError::Network(error.to_string())
}

fn protocol(message: &str) -> DiscordError {
    DiscordError::Protocol(message.into())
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
    fn voice_urls() {
        assert_eq!(
            voice_url("a.discord.media:443"),
            "wss://a.discord.media:443/?v=9"
        );
        assert_eq!(voice_url("ws://127.0.0.1:9"), "ws://127.0.0.1:9/?v=9");
        assert_eq!(voice_url("ws://h/?v=9"), "ws://h/?v=9");
    }

    #[test]
    fn voice_close_codes() {
        assert!(matches!(closed(4017), DiscordError::E2eeRequired));
        assert!(closed(4014).is_fatal());
        for code in [4006, 4009, 4015] {
            assert!(!closed(code).is_fatal(), "{code}");
        }
    }

    #[test]
    fn a_session_with_end_to_end_encryption_is_refused() {
        let key = vec![1u8; 32];
        let plain = json!({ "mode": rtp::MODE, "secret_key": key, "dave_protocol_version": 0 });
        assert_eq!(session_key(&plain).unwrap(), [1; 32]);
        let dave = json!({ "mode": rtp::MODE, "secret_key": key, "dave_protocol_version": 1 });
        assert!(matches!(
            session_key(&dave),
            Err(DiscordError::E2eeRequired)
        ));
    }
}
