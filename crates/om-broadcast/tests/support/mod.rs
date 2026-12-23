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
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let captured = Arc::new(Mutex::new(Captured::default()));
        let shared = Arc::clone(&captured);
        std::thread::spawn(move || {
            let (socket, _) = listener.accept().unwrap();
            serve(socket, response, &shared);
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

fn serve(mut socket: TcpStream, response: &str, captured: &Mutex<Captured>) {
    socket.set_read_timeout(Some(TIMEOUT)).unwrap();
    let mut head = Vec::new();
    let mut byte = [0u8];
    while !head.ends_with(b"\r\n\r\n") && matches!(socket.read(&mut byte), Ok(1)) {
        head.push(byte[0]);
    }
    captured.lock().unwrap().head = String::from_utf8(head).unwrap();
    // The client may already be gone; the tests look at what was captured.
    let _ = socket.write_all(response.as_bytes());
    let mut chunk = [0u8; 4096];
    loop {
        match socket.read(&mut chunk) {
            Ok(n) if n > 0 => captured.lock().unwrap().body.extend_from_slice(&chunk[..n]),
            _ => break,
        }
    }
    captured.lock().unwrap().closed = true;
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
