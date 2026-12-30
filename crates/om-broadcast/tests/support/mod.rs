//! A one-connection mock Icecast server on 127.0.0.1, plus audio helpers for the stream tests.

// Each test binary compiles this module and uses only part of it.
#![allow(dead_code)]

use om_broadcast::{BroadcastControl, BroadcastState, BroadcastTap};
use om_testing::signals::sine_amp;
use om_testing::wait::{wait_until, DEFAULT_POLL};
use opus_pure::{OggOpusReader, OpusHead, Trim, MAX_PACKET_SAMPLES};
use std::io::{Cursor, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Clone, Default)]
pub struct Captured {
    pub head: String,
    pub body: Vec<u8>,
    /// The client ended the connection.
    pub closed: bool,
}

pub struct MockServer {
    pub url: String,
    captured: Arc<Mutex<Captured>>,
}

impl MockServer {
    /// Answers the request with `response`, then records everything the client sends.
    pub fn start(response: &'static str) -> Self {
        Self::answering(move |_| (response, ""))
    }

    /// Answers as that server does, which depends on whether the request asks to continue.
    pub fn icecast(version: Icecast) -> Self {
        Self::answering(move |head| {
            let asks = head.contains("\r\nExpect: 100-continue\r\n");
            version.answers(asks)
        })
    }

    /// `answers` maps the request head to what is sent at once and what is sent at the end.
    fn answering(answers: impl Fn(&str) -> (&'static str, &'static str) + Send + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let captured = Arc::new(Mutex::new(Captured::default()));
        let shared = Arc::clone(&captured);
        std::thread::spawn(move || {
            let (socket, _) = listener.accept().unwrap();
            serve(socket, answers, &shared);
        });
        Self { url, captured }
    }

    pub fn captured(&self) -> Captured {
        self.captured.lock().unwrap().clone()
    }

    pub fn wait_for(&self, what: &str, cond: impl Fn(&Captured) -> bool) {
        let met = wait_until(TIMEOUT, DEFAULT_POLL, || {
            cond(&self.captured.lock().unwrap())
        });
        assert!(met, "server never saw: {what}");
    }
}

/// The source handshakes of real servers, after their `connection.c` and `source.c`.
#[derive(Clone, Copy, Debug)]
pub enum Icecast {
    /// 2.4.4: `100 Continue` then `200`.
    V244,
    /// 2.5.0: `100 Continue` if asked and the `200` only when the source ends; else nothing.
    V250,
    /// Anything that answers `200` whatever the request says.
    IgnoresExpect,
}

impl Icecast {
    fn answers(self, asks: bool) -> (&'static str, &'static str) {
        const CONTINUE: &str = "HTTP/1.1 100 Continue\r\nContent-Length: 0\r\n\r\n";
        const BOTH: &str =
            "HTTP/1.1 100 Continue\r\nContent-Length: 0\r\n\r\nHTTP/1.0 200 OK\r\n\r\n";
        const OK: &str = "HTTP/1.0 200 OK\r\n\r\n";
        match (self, asks) {
            (Self::V244, true) => (BOTH, ""),
            (Self::V250, true) => (CONTINUE, OK),
            (Self::V250, false) => ("", ""),
            (Self::V244, false) | (Self::IgnoresExpect, _) => (OK, ""),
        }
    }
}

fn serve(
    mut socket: TcpStream,
    answers: impl Fn(&str) -> (&'static str, &'static str),
    captured: &Mutex<Captured>,
) {
    socket.set_read_timeout(Some(TIMEOUT)).unwrap();
    let mut head = Vec::new();
    let mut byte = [0u8];
    while !head.ends_with(b"\r\n\r\n") && matches!(socket.read(&mut byte), Ok(1)) {
        head.push(byte[0]);
    }
    let head = String::from_utf8(head).unwrap();
    let (first, last) = answers(&head);
    captured.lock().unwrap().head = head;
    // The client may already be gone; the tests look at what was captured.
    let _ = socket.write_all(first.as_bytes());
    let mut chunk = [0u8; 4096];
    loop {
        match socket.read(&mut chunk) {
            Ok(n) if n > 0 => captured.lock().unwrap().body.extend_from_slice(&chunk[..n]),
            _ => break,
        }
    }
    let _ = socket.write_all(last.as_bytes());
    captured.lock().unwrap().closed = true;
}

/// A mock that takes one connection after another, each handled as its script says.
pub struct MultiServer {
    pub url: String,
    connections: Arc<Mutex<Vec<Captured>>>,
}

/// What the mock does with one connection.
#[derive(Clone, Copy)]
pub enum Script {
    /// Answer 200 and record until the client leaves.
    Serve,
    /// Answer 200, take this many body bytes, then drop the connection.
    Drop(usize),
    /// Answer with a refusal.
    Refuse,
    /// Read the request and never answer.
    Silent,
}

impl MultiServer {
    /// The n-th connection follows `scripts[n]`; later ones follow the last.
    pub fn start(scripts: &'static [Script]) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let connections: Arc<Mutex<Vec<Captured>>> = Arc::default();
        let shared = Arc::clone(&connections);
        std::thread::spawn(move || {
            for (n, socket) in listener.incoming().enumerate() {
                let script = scripts[n.min(scripts.len() - 1)];
                shared.lock().unwrap().push(Captured::default());
                let shared = Arc::clone(&shared);
                std::thread::spawn(move || run_script(socket.unwrap(), script, &shared, n));
            }
        });
        Self { url, connections }
    }

    pub fn connections(&self) -> Vec<Captured> {
        self.connections.lock().unwrap().clone()
    }

    pub fn wait_for(&self, what: &str, cond: impl Fn(&[Captured]) -> bool) {
        let met = wait_until(TIMEOUT, DEFAULT_POLL, || {
            cond(&self.connections.lock().unwrap())
        });
        assert!(met, "server never saw: {what}");
    }
}

fn run_script(mut socket: TcpStream, script: Script, all: &Mutex<Vec<Captured>>, n: usize) {
    socket.set_read_timeout(Some(TIMEOUT)).unwrap();
    let mut head = Vec::new();
    let mut byte = [0u8];
    while !head.ends_with(b"\r\n\r\n") && matches!(socket.read(&mut byte), Ok(1)) {
        head.push(byte[0]);
    }
    all.lock().unwrap()[n].head = String::from_utf8_lossy(&head).into_owned();
    let answer: &[u8] = match script {
        Script::Refuse => b"HTTP/1.0 403 Forbidden\r\n\r\n",
        Script::Silent => b"",
        _ => b"HTTP/1.0 200 OK\r\n\r\n",
    };
    let _ = socket.write_all(answer);
    let mut chunk = [0u8; 4096];
    loop {
        if let Script::Drop(after) = script {
            if all.lock().unwrap()[n].body.len() >= after {
                break;
            }
        }
        match socket.read(&mut chunk) {
            Ok(len) if len > 0 => all.lock().unwrap()[n].body.extend_from_slice(&chunk[..len]),
            _ => break,
        }
    }
    all.lock().unwrap()[n].closed = true;
}

/// Splits a chained Ogg body at every page that begins a logical stream.
pub fn chains(body: &[u8]) -> Vec<&[u8]> {
    let starts: Vec<usize> = (0..body.len().saturating_sub(5))
        .filter(|&i| &body[i..i + 4] == b"OggS" && body[i + 5] & 0x02 != 0)
        .collect();
    let ends = starts.iter().skip(1).copied().chain([body.len()]);
    starts.iter().zip(ends).map(|(&a, b)| &body[a..b]).collect()
}

/// The `TITLE` and `ARTIST` of one logical stream.
pub fn tags(chain: &[u8]) -> (Option<String>, Option<String>) {
    let reader = OggOpusReader::new(Cursor::new(chain)).unwrap();
    let get = |name| reader.tags().get(name).map(str::to_owned);
    (get("TITLE"), get("ARTIST"))
}

pub fn wait_state(control: &BroadcastControl, state: BroadcastState) {
    let met = wait_until(TIMEOUT, DEFAULT_POLL, || control.state() == state);
    assert!(
        met,
        "state is {:?}, wanted {state:?}: {:?}",
        control.state(),
        control.error_message()
    );
}

/// Feeds `frames` of a tone (440 Hz left, 1 kHz right) in device-sized blocks.
pub fn feed_tone(tap: &mut BroadcastTap, rate: f64, frames: usize) {
    let left = sine_amp(440.0, 0.5, rate, frames);
    let right = sine_amp(1000.0, 0.5, rate, frames);
    for (l, r) in left.chunks(480).zip(right.chunks(480)) {
        tap.process(l, r);
    }
}

/// Decodes a whole Ogg Opus stream to interleaved 48 kHz stereo, trimmed to the real audio.
pub fn decode(bytes: &[u8]) -> (OpusHead, Vec<f32>) {
    let mut reader = OggOpusReader::new(Cursor::new(bytes)).unwrap();
    let head = reader.head().clone();
    let mut decoder = head.decoder(48_000).unwrap();
    let mut trim = Trim::new(&head, 48_000, 2).unwrap();
    let mut block = vec![0.0f32; MAX_PACKET_SAMPLES * 2];
    let mut pcm = Vec::new();
    for packet in reader.packets() {
        let packet = packet.unwrap();
        let n = decoder
            .decode(&packet.data, MAX_PACKET_SAMPLES, &mut block)
            .unwrap();
        pcm.extend_from_slice(trim.keep(&packet, &block[..n * 2]));
    }
    (head, pcm)
}

/// Frequency of one channel, from its rising zero crossings.
pub fn frequency(pcm: &[f32], channel: usize) -> f64 {
    let samples: Vec<f32> = pcm.iter().skip(channel).step_by(2).copied().collect();
    let rising = samples
        .windows(2)
        .filter(|w| w[0] < 0.0 && w[1] >= 0.0)
        .count();
    rising as f64 * 48_000.0 / samples.len() as f64
}
