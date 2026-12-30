//! One voice connection (voice gateway v9 plus UDP): handshake, heartbeats and media.

use crate::dave::{self, Dave, Reply, ServerFrame};
use crate::rtp::{self, RtpSender};
use crate::util::{cancellable, check_stop, wait_for};
use crate::ws::{Frame, Ws};
use crate::DiscordError;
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
        let dave = Dave::new(id(&params.user_id)?, id(&params.channel_id)?);
        let url = params.url.clone();
        let mut link = Link::new(cancellable(stop, move || Ws::connect(&url))?, dave);
        link.identify(params)?;
        let ready = link.wait_op(2, stop, "the voice server")?;
        let (ssrc, udp) = open_udp(&ready)?;
        let (address, port) = discover(&udp, ssrc, stop)?;
        link.ws
            .send(&json!({ "op": 1, "d": { "protocol": "udp", "data": {
                "address": address, "port": port, "mode": rtp::MODE
            }}}))?;
        let description = link.wait_op(4, stop, "the voice session key")?;
        let key = session_key(&description)?;
        let replies = link.dave.start(dave_version(&description)?)?;
        link.reply(replies)?;
        let mut session = Self {
            link,
            udp,
            rtp: RtpSender::new(key, ssrc, random()?),
            ssrc,
        };
        session.set_speaking(true)?;
        Ok(session)
    }

    /// Takes the same session up on a new WebSocket. The UDP path, keys and end-to-end state are
    /// kept, so the protocol is not selected again.
    pub fn resume(&mut self, params: &VoiceParams, stop: &AtomicBool) -> Result<(), DiscordError> {
        let url = params.url.clone();
        let ws = cancellable(stop, move || Ws::connect(&url))?;
        self.link.replace(ws);
        self.link.resume(params)?;
        self.link.wait_op(9, stop, "the resumed voice session")?;
        self.set_speaking(true)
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

    /// Encrypts (end to end once the call has a key, then for transport) and sends one 20 ms Opus
    /// packet. A frame that cannot be end-to-end encrypted is dropped.
    pub fn send_frame(&mut self, opus: &[u8]) -> Result<(), DiscordError> {
        let Some(payload) = self.link.dave.frame(opus) else {
            return Ok(());
        };
        self.udp
            .send(&self.rtp.packet(&payload))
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
    dave: Dave,
}

impl Link {
    fn new(ws: Ws, dave: Dave) -> Self {
        Self {
            ws,
            interval: None,
            next_beat: Instant::now(),
            awaiting_ack: false,
            seq: -1,
            dave,
        }
    }

    fn identify(&mut self, params: &VoiceParams) -> Result<(), DiscordError> {
        self.ws.send(&json!({ "op": 0, "d": {
            "server_id": params.guild_id, "channel_id": params.channel_id,
            "user_id": params.user_id, "session_id": params.session_id,
            "token": params.token, "video": false,
            "max_dave_protocol_version": dave::MAX_VERSION
        }}))
    }

    // Sequence numbers and end-to-end state outlive the socket; heartbeat state does not.
    fn replace(&mut self, ws: Ws) {
        self.ws = ws;
        self.interval = None;
        self.awaiting_ack = false;
    }

    fn resume(&mut self, params: &VoiceParams) -> Result<(), DiscordError> {
        self.ws.send(&json!({ "op": 7, "d": {
            "server_id": params.guild_id, "session_id": params.session_id,
            "token": params.token, "seq_ack": self.seq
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

    // Reads one message and does the bookkeeping on it; binary messages come back as `Null`. A
    // heartbeat is only judged overdue once nothing is waiting, so an unread ACK still counts.
    fn pump(&mut self) -> Result<Option<Value>, DiscordError> {
        let Some(frame) = self.ws.poll().map_err(classify)? else {
            self.heartbeat_if_due()?;
            return Ok(None);
        };
        match frame {
            Frame::Json(message) => self.on_json(&message).map(|()| Some(message)),
            Frame::Binary(data) => self.on_binary(&data).map(|()| Some(Value::Null)),
        }
    }

    fn on_json(&mut self, message: &Value) -> Result<(), DiscordError> {
        if let Some(seq) = message["seq"].as_i64() {
            self.seq = seq;
        }
        match message["op"].as_u64() {
            Some(3) => self.send_heartbeat(),
            Some(6) => {
                self.awaiting_ack = false;
                Ok(())
            }
            Some(8) => self.hello(&message["d"]),
            Some(op) => {
                let replies = self.dave.on_json(op, &message["d"])?;
                self.reply(replies)
            }
            None => Ok(()),
        }
    }

    fn on_binary(&mut self, data: &[u8]) -> Result<(), DiscordError> {
        let Some(frame) = ServerFrame::parse(data) else {
            return Ok(());
        };
        self.seq = i64::from(frame.seq);
        let replies = self.dave.on_binary(frame.opcode, frame.payload)?;
        self.reply(replies)
    }

    fn reply(&mut self, replies: Vec<Reply>) -> Result<(), DiscordError> {
        replies.into_iter().try_for_each(|reply| match reply {
            Reply::Json(value) => self.ws.send(&value),
            Reply::Binary(data) => self.ws.send_binary(data),
        })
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

fn id(text: &str) -> Result<u64, DiscordError> {
    text.parse()
        .map_err(|_| protocol("a Discord id is not a number"))
}

// Absent means the call has no end-to-end encryption (stage channels).
fn dave_version(description: &Value) -> Result<u16, DiscordError> {
    match &description["dave_protocol_version"] {
        Value::Null => Ok(0),
        value => value
            .as_u64()
            .and_then(|n| u16::try_from(n).ok())
            .ok_or_else(|| protocol("bad DAVE protocol version")),
    }
}

fn session_key(description: &Value) -> Result<[u8; 32], DiscordError> {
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

/// Discord closes with this when the bot is kicked, moved or given another voice server.
pub(crate) const DISCONNECTED: u16 = 4014;
const CALL_ENDED: u16 = 4022;

/// True for the closes that say nothing about why: the gateway has to be asked.
pub(crate) fn unexplained(error: &DiscordError) -> bool {
    matches!(
        error,
        DiscordError::Rejected {
            code: DISCONNECTED | CALL_ENDED,
            ..
        }
    )
}

/// True for a lost link that the same voice session can survive: a dead socket or a crashed voice
/// server. Anything else Discord says ends the session.
pub(crate) fn resumable(error: &DiscordError) -> bool {
    match error {
        DiscordError::Network(_) => true,
        DiscordError::Closed { code, .. } => code.is_none_or(|c| c < 4000 || c == 4015),
        _ => false,
    }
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
        DISCONNECTED => "disconnected from the voice channel",
        4021 => "rate limited",
        CALL_ENDED => "the call ended",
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
    fn only_a_lost_link_is_resumed() {
        assert!(resumable(&network("reset")));
        for code in [1001, 1006, 4015] {
            assert!(resumable(&closed(code)), "{code}");
        }
        for code in [4006, 4009, 4014, 4022] {
            assert!(!resumable(&closed(code)), "{code}");
        }
    }

    #[test]
    fn the_session_description_gives_the_key_and_the_dave_version() {
        let key = vec![1u8; 32];
        let dave = json!({ "mode": rtp::MODE, "secret_key": key, "dave_protocol_version": 1 });
        assert_eq!(session_key(&dave).unwrap(), [1; 32]);
        assert_eq!(dave_version(&dave).unwrap(), 1);
        assert_eq!(dave_version(&json!({ "mode": rtp::MODE })).unwrap(), 0);
        assert!(dave_version(&json!({ "dave_protocol_version": "1" })).is_err());
        let other = json!({ "mode": "aead_aes256_gcm_rtpsize", "secret_key": key });
        assert!(matches!(
            session_key(&other),
            Err(DiscordError::CryptoModeUnavailable)
        ));
    }
}
