//! Local stand-ins for Discord's REST API, gateway, voice gateway and voice UDP port.

#![allow(dead_code)]

use om_discord::{BotEndpoints, BotStatus, DiscordConfig, DiscordError};
use serde_json::{json, Value};
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tungstenite::protocol::frame::{coding::CloseCode, CloseFrame};
use tungstenite::{Message, WebSocket};

pub const TOKEN: &str = "test.token.value";
pub const GUILD: &str = "100";
pub const CHANNEL: &str = "200";
pub const BOT_USER: &str = "300";
pub const SSRC: u32 = 777;
pub const KEY: [u8; 32] = [42; 32];
const WAIT: Duration = Duration::from_secs(4);
const HEARTBEAT_MS: u64 = 100;

/// What the mocks observed.
#[derive(Debug, Clone)]
pub enum Seen {
    Http(Request),
    Identify(Value),
    Resume(Value),
    Heartbeat,
    Join(Option<String>),
    VoiceIdentify(Value),
    SelectProtocol(Value),
    Speaking(Value),
    VoiceHeartbeat(Value),
    Rtp(Vec<u8>),
}

#[derive(Debug, Clone)]
pub struct Request {
    pub line: String,
    pub authorization: String,
    pub body: String,
}

/// Status line and body for a request line such as `GET /api/users/@me`.
pub type Route = fn(&str) -> (&'static str, String);

/// An HTTP server that answers every request by `route` and closes.
pub fn http_server(route: Route, seen: Sender<Seen>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let _ = serve(stream, route, &seen);
        }
    });
    url
}

fn serve(mut stream: TcpStream, route: Route, seen: &Sender<Seen>) -> std::io::Result<()> {
    stream.set_read_timeout(Some(WAIT))?;
    let request = read_request(&mut stream)?;
    let (status, body) = route(&request.line);
    let _ = seen.send(Seen::Http(request));
    // No Content-Length: the body ends with the connection, as the connector's streams do.
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{body}"
    )
}

fn read_request(stream: &mut TcpStream) -> std::io::Result<Request> {
    let mut head = Vec::new();
    let mut byte = [0];
    while !head.ends_with(b"\r\n\r\n") {
        stream.read_exact(&mut byte)?;
        head.push(byte[0]);
    }
    let head = String::from_utf8_lossy(&head).into_owned();
    let header = |name: &str| {
        head.lines()
            .filter_map(|line| line.split_once(':'))
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.trim().to_string())
            .unwrap_or_default()
    };
    let mut body = vec![0; header("content-length").parse().unwrap_or(0)];
    stream.read_exact(&mut body)?;
    let line = head.lines().next().unwrap_or_default();
    Ok(Request {
        line: line.trim_end_matches(" HTTP/1.1").to_string(),
        authorization: header("authorization"),
        body: String::from_utf8_lossy(&body).into_owned(),
    })
}

pub fn discord_api(line: &str) -> (&'static str, String) {
    match line {
        "GET /api/channels/200" => (
            "200 OK",
            json!({ "id": CHANNEL, "guild_id": GUILD, "name": "music", "type": 2 }).to_string(),
        ),
        "GET /api/users/@me" => (
            "200 OK",
            json!({ "id": BOT_USER, "username": "mixbot" }).to_string(),
        ),
        "POST /api/channels/201/messages" => ("200 OK", json!({ "id": "1" }).to_string()),
        _ => (
            "404 Not Found",
            json!({ "message": "Unknown Channel" }).to_string(),
        ),
    }
}

/// Behaviour of the voice mock.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Voice {
    Normal,
    /// Close with 4017 after the identify, as Discord does without DAVE.
    RequiresE2ee,
}

pub struct Discord {
    pub endpoints: BotEndpoints,
    pub voice_url: String,
    /// Set it to make the gateway drop its current connection once.
    pub drop_gateway: Arc<AtomicBool>,
    log: Receiver<Seen>,
    kept: Vec<Seen>,
}

impl Discord {
    pub fn start(route: Route, voice: Voice) -> Self {
        let (seen, log) = mpsc::channel();
        let udp_port = udp_server(seen.clone());
        let voice_url = voice_server(voice, udp_port, seen.clone());
        let drop_gateway = Arc::new(AtomicBool::new(false));
        let gateway_url = gateway_server(voice_url.clone(), drop_gateway.clone(), seen.clone());
        let api_base = format!("{}/api", http_server(route, seen));
        Self {
            endpoints: BotEndpoints {
                api_base,
                gateway_url,
                voice_ws_override: None,
            },
            voice_url,
            drop_gateway,
            log,
            kept: Vec::new(),
        }
    }

    /// The first observation `pick` accepts, earlier or still to come.
    pub fn expect<T>(&mut self, what: &str, pick: impl Fn(&Seen) -> Option<T>) -> T {
        for index in 0..self.kept.len() {
            if let Some(value) = pick(&self.kept[index]) {
                self.kept.remove(index);
                return value;
            }
        }
        let end = Instant::now() + WAIT;
        loop {
            let left = end.saturating_duration_since(Instant::now());
            let seen = self
                .log
                .recv_timeout(left)
                .unwrap_or_else(|_| panic!("never saw {what}; got {:?}", self.kept));
            match pick(&seen) {
                Some(value) => return value,
                None => self.kept.push(seen),
            }
        }
    }
}

pub struct Bot {
    pub packets: mpsc::Sender<Vec<u8>>,
    pub stop: Arc<AtomicBool>,
    pub statuses: Receiver<BotStatus>,
    thread: JoinHandle<Result<(), DiscordError>>,
}

impl Bot {
    pub fn start(endpoints: BotEndpoints) -> Self {
        let config = DiscordConfig {
            token: TOKEN.into(),
            voice_channel_id: CHANNEL.into(),
            announce_channel_id: String::new(),
        };
        let (packets, source) = mpsc::channel();
        let (report, statuses) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let thread = thread::spawn(move || {
            let status = Arc::new(move |s| drop(report.send(s)));
            om_discord::run_bot(config, source, flag, status, endpoints)
        });
        Self {
            packets,
            stop,
            statuses,
            thread,
        }
    }

    /// Drops the audio sender, then waits like [`Bot::join`].
    pub fn end_source(mut self) -> (Result<(), DiscordError>, Vec<BotStatus>) {
        drop(std::mem::replace(&mut self.packets, mpsc::channel().0));
        self.join()
    }

    /// Waits for the run to end by itself and returns its result and every status.
    pub fn join(self) -> (Result<(), DiscordError>, Vec<BotStatus>) {
        let end = Instant::now() + WAIT;
        while !self.thread.is_finished() {
            assert!(Instant::now() < end, "the bot did not stop");
            thread::sleep(Duration::from_millis(10));
        }
        let result = self.thread.join().unwrap();
        (result, self.statuses.try_iter().collect())
    }

    pub fn stop(self) -> (Result<(), DiscordError>, Vec<BotStatus>) {
        self.stop.store(true, Ordering::Relaxed);
        let asked = Instant::now();
        let ended = self.join();
        assert!(asked.elapsed() < Duration::from_secs(1), "slow to stop");
        ended
    }
}

fn listen() -> (TcpListener, String) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    (listener, url)
}

fn accept(stream: TcpStream) -> Option<WebSocket<TcpStream>> {
    stream.set_read_timeout(Some(WAIT)).ok()?;
    let socket = tungstenite::accept(stream).ok()?;
    socket
        .get_ref()
        .set_read_timeout(Some(Duration::from_millis(10)))
        .ok()?;
    Some(socket)
}

fn send(socket: &mut WebSocket<TcpStream>, value: Value) {
    let _ = socket.send(Message::text(value.to_string()));
}

// The next JSON message; `Ok(None)` after a short quiet spell, `Err` once the peer is gone.
fn receive(socket: &mut WebSocket<TcpStream>) -> Result<Option<Value>, ()> {
    match socket.read() {
        Ok(Message::Text(text)) => Ok(serde_json::from_str(&text).ok()),
        Ok(Message::Close(_)) => Err(()),
        Ok(_) => Ok(None),
        Err(tungstenite::Error::Io(e))
            if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
        {
            Ok(None)
        }
        Err(_) => Err(()),
    }
}

fn gateway_server(voice_url: String, drop_once: Arc<AtomicBool>, seen: Sender<Seen>) -> String {
    let (listener, url) = listen();
    let own = url.clone();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let Some(socket) = accept(stream) else {
                continue;
            };
            gateway_connection(socket, &own, &voice_url, &drop_once, &seen);
        }
    });
    url
}

fn gateway_connection(
    mut socket: WebSocket<TcpStream>,
    own_url: &str,
    voice_url: &str,
    drop_once: &AtomicBool,
    seen: &Sender<Seen>,
) {
    send(
        &mut socket,
        json!({ "op": 10, "d": { "heartbeat_interval": HEARTBEAT_MS } }),
    );
    let mut seq = 0;
    // Returning drops the TCP stream without a close frame.
    while !drop_once.swap(false, Ordering::Relaxed) {
        let message = match receive(&mut socket) {
            Ok(Some(message)) => message,
            Ok(None) => continue,
            Err(()) => return,
        };
        let data = message["d"].clone();
        let mut dispatch = |socket: &mut WebSocket<TcpStream>, kind: &str, d: Value| {
            seq += 1;
            send(socket, json!({ "op": 0, "s": seq, "t": kind, "d": d }));
        };
        match message["op"].as_u64() {
            Some(1) => {
                let _ = seen.send(Seen::Heartbeat);
                send(&mut socket, json!({ "op": 11 }));
            }
            Some(2) => {
                let _ = seen.send(Seen::Identify(data));
                let ready = json!({ "user": { "id": BOT_USER }, "session_id": "session-1",
                    "resume_gateway_url": own_url });
                dispatch(&mut socket, "READY", ready);
            }
            Some(6) => {
                let _ = seen.send(Seen::Resume(data));
                dispatch(&mut socket, "RESUMED", json!({}));
            }
            Some(4) => {
                let channel = data["channel_id"].as_str().map(str::to_string);
                let _ = seen.send(Seen::Join(channel.clone()));
                if channel.is_some() {
                    let state = json!({ "guild_id": GUILD, "channel_id": CHANNEL,
                        "user_id": BOT_USER, "session_id": "voice-session" });
                    dispatch(&mut socket, "VOICE_STATE_UPDATE", state);
                    let server = json!({ "guild_id": GUILD, "token": "voice-token",
                        "endpoint": voice_url });
                    dispatch(&mut socket, "VOICE_SERVER_UPDATE", server);
                }
            }
            _ => {}
        }
    }
}

fn voice_server(behaviour: Voice, udp_port: u16, seen: Sender<Seen>) -> String {
    let (listener, url) = listen();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let Some(socket) = accept(stream) else {
                continue;
            };
            let seen = seen.clone();
            thread::spawn(move || voice_connection(socket, behaviour, udp_port, &seen));
        }
    });
    url
}

fn voice_connection(
    mut socket: WebSocket<TcpStream>,
    behaviour: Voice,
    udp_port: u16,
    seen: &Sender<Seen>,
) {
    send(
        &mut socket,
        json!({ "op": 8, "d": { "v": 9, "heartbeat_interval": HEARTBEAT_MS } }),
    );
    loop {
        let message = match receive(&mut socket) {
            Ok(Some(message)) => message,
            Ok(None) => continue,
            Err(()) => return,
        };
        let data = message["d"].clone();
        match message["op"].as_u64() {
            Some(0) => {
                let _ = seen.send(Seen::VoiceIdentify(data));
                if behaviour == Voice::RequiresE2ee {
                    let _ = socket.close(Some(CloseFrame {
                        code: CloseCode::from(4017),
                        reason: "E2EE required".into(),
                    }));
                    continue;
                }
                let modes = ["aead_aes256_gcm_rtpsize", "aead_xchacha20_poly1305_rtpsize"];
                let ready = json!({ "ssrc": SSRC, "ip": "127.0.0.1", "port": udp_port,
                    "modes": modes });
                send(&mut socket, json!({ "op": 2, "seq": 1, "d": ready }));
            }
            Some(1) => {
                let _ = seen.send(Seen::SelectProtocol(data));
                let key = KEY.to_vec();
                let session = json!({ "mode": "aead_xchacha20_poly1305_rtpsize",
                    "secret_key": key, "dave_protocol_version": 0 });
                send(&mut socket, json!({ "op": 4, "seq": 2, "d": session }));
            }
            Some(3) => {
                let _ = seen.send(Seen::VoiceHeartbeat(data.clone()));
                send(&mut socket, json!({ "op": 6, "d": { "t": data["t"] } }));
            }
            Some(5) => drop(seen.send(Seen::Speaking(data))),
            _ => {}
        }
    }
}

fn udp_server(seen: Sender<Seen>) -> u16 {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    let port = socket.local_addr().unwrap().port();
    thread::spawn(move || {
        let mut buffer = [0; 2048];
        while let Ok((length, from)) = socket.recv_from(&mut buffer) {
            let packet = &buffer[..length];
            if length == 74 && packet[..4] == [0, 1, 0, 70] {
                let mut reply = packet.to_vec();
                reply[1] = 2;
                reply[8..17].copy_from_slice(b"127.0.0.1");
                reply[72..].copy_from_slice(&from.port().to_be_bytes());
                let _ = socket.send_to(&reply, from);
            } else {
                let _ = seen.send(Seen::Rtp(packet.to_vec()));
            }
        }
    });
    port
}
