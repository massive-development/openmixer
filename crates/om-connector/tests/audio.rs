//! The audio stream: Ogg Opus bytes, late joiners and slow clients.

mod support;

use om_connector::{ConnectorServer, ConnectorTap};
use om_testing::signals::sine_amp;
use om_testing::wait::{wait_until, DEFAULT_POLL};
use opus_pure::OggOpusReader;
use std::io::Cursor;
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;
use support::*;

/// Calls the tap like an audio device, only much faster, until dropped.
struct Feeder {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Feeder {
    fn start(mut tap: ConnectorTap) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let thread = std::thread::spawn(move || {
            let left = sine_amp(440.0, 0.5, 48_000.0, 480);
            let right = sine_amp(1_000.0, 0.5, 48_000.0, 480);
            while !stopped.load(Relaxed) {
                tap.process(&left, &right);
                std::thread::sleep(Duration::from_millis(1));
            }
        });
        Self {
            stop,
            thread: Some(thread),
        }
    }
}

impl Drop for Feeder {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        if let Some(thread) = self.thread.take() {
            thread.join().unwrap();
        }
    }
}

/// Reads at least `want` bytes of Ogg after the response head.
fn listen(stream: &mut TcpStream, want: usize) -> Vec<u8> {
    let mut bytes = Vec::new();
    let body = |b: &[u8]| b.windows(4).position(|w| w == b"\r\n\r\n").map(|at| at + 4);
    read_until(stream, &mut bytes, |b| {
        body(b).is_some_and(|at| b.len() - at >= want)
    });
    let at = body(&bytes).unwrap();
    assert!(contains(&bytes[..at], "200 OK"));
    assert!(contains(&bytes[..at], "Content-Type: audio/ogg"));
    bytes.split_off(at)
}

fn decodable_packets(ogg: &[u8], want: usize) {
    assert_eq!(&ogg[..4], b"OggS");
    assert!(contains(ogg, "OpusHead"));
    let mut reader = OggOpusReader::new(Cursor::new(ogg)).unwrap();
    assert_eq!(reader.head().channel_count, 2);
    let packets = reader
        .packets()
        .take_while(Result::is_ok)
        .take(want)
        .count();
    assert_eq!(packets, want);
}

#[test]
fn audio_streams_ogg_opus_to_early_and_late_listeners() {
    let server = start(config());
    let addr = server.handle.local_addr();
    let _feeder = Feeder::start(server.tap);

    let mut first = open(addr, "/audio.ogg", Some(TOKEN));
    decodable_packets(&listen(&mut first, 20_000), 20);
    let mut late = open(addr, "/audio.ogg", Some(TOKEN));
    decodable_packets(&listen(&mut late, 20_000), 20);
}

#[test]
fn audio_waits_for_a_prepared_tap() {
    let (_tap, feed) = ConnectorTap::channel();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let handle = ConnectorServer::serve(listener, config(), source(&mixer()), feed, None).unwrap();
    let (status, body) = get(handle.local_addr(), "/audio.ogg", Some(TOKEN));
    assert_eq!(status, 503);
    assert!(body.contains("audio not ready"), "{body}");
}

#[test]
fn a_slow_listener_loses_pages_and_is_counted() {
    let mut config = config();
    // Fills the socket buffers sooner.
    config.bitrate_kbps = om_broadcast::MAX_BITRATE_KBPS;
    let server = start(config);
    let _feeder = Feeder::start(server.tap);
    // Never read from.
    let _stalled = open(server.handle.local_addr(), "/audio.ogg", Some(TOKEN));
    let dropped = wait_until(TIMEOUT * 3, DEFAULT_POLL, || {
        server.handle.status().audio_drops > 0
    });
    assert!(dropped, "{:?}", server.handle.status());
}

#[test]
fn stopping_ends_the_audio_stream() {
    let server = start(config());
    let _feeder = Feeder::start(server.tap);
    let mut stream = open(server.handle.local_addr(), "/audio.ogg", Some(TOKEN));
    listen(&mut stream, 4_000);
    assert_eq!(server.handle.status().audio_clients, 1);
    server.handle.stop();
    let mut rest = Vec::new();
    std::io::Read::read_to_end(&mut stream, &mut rest).unwrap();
}

#[test]
fn a_new_listener_after_an_idle_spell_gets_a_fresh_stream() {
    let server = start(config());
    let addr = server.handle.local_addr();
    let _feeder = Feeder::start(server.tap);
    let mut first = open(addr, "/audio.ogg", Some(TOKEN));
    listen(&mut first, 4_000);
    drop(first);
    let idle = wait_until(TIMEOUT, DEFAULT_POLL, || {
        server.handle.status().audio_clients == 0
    });
    assert!(idle, "{:?}", server.handle.status());

    let mut next = open(addr, "/audio.ogg", Some(TOKEN));
    decodable_packets(&listen(&mut next, 20_000), 20);
}
