//! Local stand-ins for Discord's REST API, gateway, voice gateway and voice UDP port.

#![allow(dead_code)]

pub mod dave_peer;

use dave_peer::{server_frame, split_commit_welcome, Gateway};
use davey::{DaveSession, ProposalsOperationType};
use om_discord::{BotEndpoints, BotStatus, DiscordConfig, DiscordError};
use serde_json::{json, Value};
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tungstenite::protocol::frame::{coding::CloseCode, CloseFrame};
use tungstenite::{Message, WebSocket};

pub const TOKEN: &str = "test.token.value";
pub const GUILD: &str = "100";
pub const CHANNEL: &str = "200";
pub const BOT_USER: &str = "300";
pub const PEER_USER: &str = "400";
pub const SSRC: u32 = 777;
pub const KEY: [u8; 32] = [42; 32];
const WAIT: Duration = Duration::from_secs(4);
const HEARTBEAT_MS: u64 = 100;
/// The sequence number of the execute message, to see when the bot has read it.
pub const EXECUTE_SEQ: i64 = 50;

/// What the mocks observed.
#[derive(Debug, Clone)]
pub enum Seen {
    Http(Request),
    Identify(Value),
    Resume(Value),
    Heartbeat,
    Join(Option<String>),
    VoiceIdentify(Value),
    VoiceResume(Value),
    SelectProtocol(Value),
    Speaking(Value),
    VoiceHeartbeat(Value),
    Rtp(Vec<u8>),
    TransitionReady(Value),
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
        "PUT /api/applications/300/guilds/100/commands" => ("200 OK", "[]".to_string()),
        "POST /api/interactions/900/abc/callback" => ("204 No Content", String::new()),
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
    /// Close with 4017 after the identify, as Discord does when it will not accept the client.
    RequiresE2ee,
    /// DAVE: the other member holds the group and welcomes the bot into it.
    DaveWelcome,
    /// DAVE: the bot holds the group and is asked to add the other member.
    DaveCommit,
    /// Close with 4006 instead of resuming.
    RefusesResume,
}

/// Something a test makes a mock do once: a value waiting to be taken.
pub type Once<T> = Arc<Mutex<Option<T>>>;

/// The second member of a DAVE call, and the hold on the server's execute message.
#[derive(Clone, Default)]
pub struct Call {
    pub peer: Arc<Mutex<Option<DaveSession>>>,
    pub execute: Arc<AtomicBool>,
}

/// Switches a test flips to make the gateway misbehave.
#[derive(Clone, Default)]
pub struct Faults {
    /// Drop the current connection once, without a close frame.
    pub drop: Arc<AtomicBool>,
    /// While set, a resume is left unanswered.
    pub hold_resume: Arc<AtomicBool>,
    /// Answer resumes with "invalid session".
    pub refuse_resume: Arc<AtomicBool>,
    /// Say once that the session is over and cannot be resumed.
    pub end_session: Arc<AtomicBool>,
    /// Name a new voice server once.
    pub new_server: Arc<AtomicBool>,
}

pub struct Discord {
    pub endpoints: BotEndpoints,
    pub voice_url: String,
    pub call: Call,
    pub gateway: Faults,
    /// Ends the voice link: without a close frame, or with this close code.
    pub fail_voice: Once<Option<u16>>,
    /// Puts the bot in this voice channel, or out of voice.
    pub move_bot: Once<Option<String>>,
    /// Dispatches this interaction payload once.
    pub interact: Once<Value>,
    log: Receiver<Seen>,
    kept: Vec<Seen>,
}

impl Discord {
    pub fn start(route: Route, voice: Voice) -> Self {
        let (seen, log) = mpsc::channel();
        let udp_port = udp_server(seen.clone());
        let call = Call::default();
        let fail_voice: Once<Option<u16>> = Arc::default();
        let move_bot: Once<Option<String>> = Arc::default();
        let interact: Once<Value> = Arc::default();
        let fail = fail_voice.clone();
        let voice_url = voice_server(voice, udp_port, call.clone(), fail, seen.clone());
        let gateway = Faults::default();
        let (faults, moves, interacts) = (gateway.clone(), move_bot.clone(), interact.clone());
        let gateway_url = gateway_server(voice_url.clone(), faults, moves, interacts, seen.clone());
        let api_base = format!("{}/api", http_server(route, seen));
        Self {
            endpoints: BotEndpoints {
                api_base,
                gateway_url,
                voice_ws_override: None,
            },
            voice_url,
            call,
            gateway,
            fail_voice,
            move_bot,
            interact,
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

enum Incoming {
    Json(Value),
    Binary(Vec<u8>),
}

// The next message; `Ok(None)` after a short quiet spell, `Err` once the peer is gone.
fn receive(socket: &mut WebSocket<TcpStream>) -> Result<Option<Incoming>, ()> {
    match socket.read() {
        Ok(Message::Text(text)) => Ok(serde_json::from_str(&text).ok().map(Incoming::Json)),
        Ok(Message::Binary(data)) => Ok(Some(Incoming::Binary(data.to_vec()))),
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

fn gateway_server(
    voice_url: String,
    faults: Faults,
    move_bot: Once<Option<String>>,
    interact: Once<Value>,
    seen: Sender<Seen>,
) -> String {
    let (listener, url) = listen();
    let own = url.clone();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let Some(socket) = accept(stream) else {
                continue;
            };
            gateway_connection(
                socket, &own, &voice_url, &faults, &move_bot, &interact, &seen,
            );
        }
    });
    url
}

fn gateway_connection(
    mut socket: WebSocket<TcpStream>,
    own_url: &str,
    voice_url: &str,
    faults: &Faults,
    move_bot: &Mutex<Option<Option<String>>>,
    interact: &Mutex<Option<Value>>,
    seen: &Sender<Seen>,
) {
    send(
        &mut socket,
        json!({ "op": 10, "d": { "heartbeat_interval": HEARTBEAT_MS } }),
    );
    let mut seq = 0;
    let mut dispatch = |socket: &mut WebSocket<TcpStream>, kind: &str, d: Value| {
        seq += 1;
        send(socket, json!({ "op": 0, "s": seq, "t": kind, "d": d }));
    };
    let state = |channel: Option<&str>| {
        json!({ "guild_id": GUILD, "channel_id": channel, "user_id": BOT_USER,
            "session_id": "voice-session" })
    };
    let server = json!({ "guild_id": GUILD, "token": "voice-token", "endpoint": voice_url });
    let mut resume_waiting = false;
    // Returning drops the TCP stream without a close frame.
    while !faults.drop.swap(false, Ordering::Relaxed) {
        if faults.end_session.swap(false, Ordering::Relaxed) {
            send(&mut socket, json!({ "op": 9, "d": false }));
        }
        if faults.new_server.swap(false, Ordering::Relaxed) {
            let next = json!({ "guild_id": GUILD, "token": "voice-token-2",
                "endpoint": voice_url });
            dispatch(&mut socket, "VOICE_SERVER_UPDATE", next);
        }
        let moved = move_bot.lock().unwrap().take();
        if let Some(channel) = moved {
            dispatch(&mut socket, "VOICE_STATE_UPDATE", state(channel.as_deref()));
            if channel.is_some() {
                dispatch(&mut socket, "VOICE_SERVER_UPDATE", server.clone());
            }
        }
        // After anything that happened while the bot was away, as Discord replays it.
        if resume_waiting && !faults.hold_resume.load(Ordering::Relaxed) {
            resume_waiting = false;
            if faults.refuse_resume.load(Ordering::Relaxed) {
                send(&mut socket, json!({ "op": 9, "d": false }));
            } else {
                dispatch(&mut socket, "RESUMED", json!({}));
            }
        }
        if let Some(interaction) = interact.lock().unwrap().take() {
            dispatch(&mut socket, "INTERACTION_CREATE", interaction);
        }
        let message = match receive(&mut socket) {
            Ok(Some(Incoming::Json(message))) => message,
            Ok(_) => continue,
            Err(()) => return,
        };
        let data = message["d"].clone();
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
                resume_waiting = true;
            }
            Some(4) => {
                let channel = data["channel_id"].as_str().map(str::to_string);
                let _ = seen.send(Seen::Join(channel.clone()));
                if let Some(channel) = channel {
                    dispatch(&mut socket, "VOICE_STATE_UPDATE", state(Some(&channel)));
                    dispatch(&mut socket, "VOICE_SERVER_UPDATE", server.clone());
                }
            }
            _ => {}
        }
    }
}

fn voice_server(
    behaviour: Voice,
    udp_port: u16,
    call: Call,
    fail: Once<Option<u16>>,
    seen: Sender<Seen>,
) -> String {
    let (listener, url) = listen();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let Some(socket) = accept(stream) else {
                continue;
            };
            let connection = VoiceConnection {
                socket,
                behaviour,
                udp_port,
                call: call.clone(),
                fail: fail.clone(),
                seen: seen.clone(),
                mls: Gateway::new(CHANNEL.parse().unwrap()),
                ready_to_execute: None,
            };
            thread::spawn(move || connection.run());
        }
    });
    url
}

struct VoiceConnection {
    socket: WebSocket<TcpStream>,
    behaviour: Voice,
    udp_port: u16,
    call: Call,
    fail: Once<Option<u16>>,
    seen: Sender<Seen>,
    mls: Gateway,
    ready_to_execute: Option<Value>,
}

impl VoiceConnection {
    fn run(mut self) {
        let hello = json!({ "op": 8, "d": { "v": 9, "heartbeat_interval": HEARTBEAT_MS } });
        send(&mut self.socket, hello);
        loop {
            let fail = self.fail.lock().unwrap().take();
            match fail {
                // Dropping the stream without a close frame.
                Some(None) => return,
                Some(Some(code)) => return self.close(code, "gone"),
                None => {}
            }
            match receive(&mut self.socket) {
                Ok(Some(Incoming::Json(message))) => self.on_json(&message),
                Ok(Some(Incoming::Binary(data))) => self.on_binary(&data),
                Ok(None) => self.execute_if_released(),
                Err(()) => return,
            }
        }
    }

    fn dave(&self) -> bool {
        matches!(self.behaviour, Voice::DaveWelcome | Voice::DaveCommit)
    }

    fn on_json(&mut self, message: &Value) {
        let data = message["d"].clone();
        match message["op"].as_u64() {
            Some(0) => self.on_identify(data),
            Some(1) => self.on_select_protocol(data),
            Some(7) => self.on_resume(data),
            Some(3) => {
                let _ = self.seen.send(Seen::VoiceHeartbeat(data.clone()));
                send(
                    &mut self.socket,
                    json!({ "op": 6, "d": { "t": data["t"] } }),
                );
                // The bot beats every 100 ms, which may leave no quiet spell to do it in.
                self.execute_if_released();
            }
            Some(5) => drop(self.seen.send(Seen::Speaking(data))),
            Some(23) => {
                let _ = self.seen.send(Seen::TransitionReady(data.clone()));
                self.ready_to_execute = Some(data);
            }
            _ => {}
        }
    }

    // The close handshake has to be read through, or the bot may only see a reset.
    fn close(&mut self, code: u16, reason: &'static str) {
        let _ = self.socket.close(Some(CloseFrame {
            code: CloseCode::from(code),
            reason: reason.into(),
        }));
        let end = Instant::now() + WAIT;
        while Instant::now() < end && receive(&mut self.socket).is_ok() {}
    }

    fn on_resume(&mut self, data: Value) {
        let _ = self.seen.send(Seen::VoiceResume(data));
        if self.behaviour == Voice::RefusesResume {
            return self.close(4006, "session no longer valid");
        }
        send(&mut self.socket, json!({ "op": 9, "d": null }));
    }

    fn on_identify(&mut self, data: Value) {
        let _ = self.seen.send(Seen::VoiceIdentify(data));
        if self.behaviour == Voice::RequiresE2ee {
            let _ = self.socket.close(Some(CloseFrame {
                code: CloseCode::from(4017),
                reason: "E2EE required".into(),
            }));
            return;
        }
        let modes = ["aead_aes256_gcm_rtpsize", "aead_xchacha20_poly1305_rtpsize"];
        let ready = json!({ "ssrc": SSRC, "ip": "127.0.0.1", "port": self.udp_port,
            "modes": modes });
        send(&mut self.socket, json!({ "op": 2, "seq": 1, "d": ready }));
    }

    fn on_select_protocol(&mut self, data: Value) {
        let _ = self.seen.send(Seen::SelectProtocol(data));
        if self.dave() {
            let connect = json!({ "op": 11, "d": { "user_ids": [PEER_USER] } });
            send(&mut self.socket, connect);
            // Ahead of the session description, so the bot has to keep it for later.
            let sender = self.mls.external_sender();
            self.send_binary(server_frame(3, 25, &[&sender]));
            let peer = self
                .mls
                .member(PEER_USER.parse().unwrap(), CHANNEL.parse().unwrap());
            *self.call.peer.lock().unwrap() = Some(peer);
        }
        let key = KEY.to_vec();
        let session = json!({ "mode": "aead_xchacha20_poly1305_rtpsize",
            "secret_key": key, "dave_protocol_version": u8::from(self.dave()) });
        send(&mut self.socket, json!({ "op": 4, "seq": 2, "d": session }));
    }

    fn on_binary(&mut self, data: &[u8]) {
        let users: [u64; 2] = [BOT_USER.parse().unwrap(), PEER_USER.parse().unwrap()];
        let call = self.call.clone();
        let mut guard = call.peer.lock().unwrap();
        let Some(peer) = guard.as_mut() else { return };
        match (data.split_first(), self.behaviour) {
            // The bot's key package: the peer adds it and the bot gets the welcome.
            (Some((26, package)), Voice::DaveWelcome) => {
                let proposal = self.mls.propose_add(package);
                let made = peer
                    .process_proposals(ProposalsOperationType::APPEND, &proposal, Some(&users))
                    .unwrap()
                    .unwrap();
                peer.process_commit(&made.commit).unwrap();
                peer.prepare_transition(1, 1).unwrap();
                let welcome = made.welcome.unwrap();
                self.send_binary(server_frame(4, 30, &[&[0, 1], &welcome]));
            }
            // The bot is in: ask it to add the peer.
            (Some((26, _)), Voice::DaveCommit) => {
                let proposal = self.mls.propose_add(&peer.create_key_package().unwrap());
                self.send_binary(server_frame(4, 27, &[&[0], &proposal]));
            }
            (Some((28, body)), Voice::DaveCommit) => {
                let (commit, welcome) = split_commit_welcome(body);
                peer.process_welcome(welcome, Some(&users)).unwrap();
                peer.prepare_transition(1, 1).unwrap();
                self.send_binary(server_frame(5, 29, &[&[0, 1], commit]));
            }
            _ => {}
        }
    }

    // Held back until the test asks, so it can see what is sent before the switch.
    fn execute_if_released(&mut self) {
        if !self.call.execute.load(Ordering::Relaxed) {
            return;
        }
        let Some(ready) = self.ready_to_execute.take() else {
            return;
        };
        if let Some(peer) = self.call.peer.lock().unwrap().as_mut() {
            peer.execute_transition(1).unwrap();
        }
        let execute = json!({ "transition_id": ready["transition_id"] });
        send(
            &mut self.socket,
            json!({ "op": 22, "seq": EXECUTE_SEQ, "d": execute }),
        );
    }

    fn send_binary(&mut self, frame: Vec<u8>) {
        let _ = self.socket.send(Message::binary(frame));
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
