//! Loopback clients and a fake mixer for the connector tests.

// Each test binary compiles this module and uses only part of it.
#![allow(dead_code)]

use om_connector::{
    AudioFeed, ConnectorConfig, ConnectorHandle, ConnectorServer, ConnectorTap, SnapshotSource,
    SourceState, TrackMeta,
};
use om_core::{
    AutomixSnapshot, BroadcastSnapshot, DeckSnapshot, DvsSnapshot, EngineSnapshot, FxSnapshot,
    MixerSnapshot, RecordSnapshot, SamplerSnapshot, VideoSnapshot,
};
use om_testing::wait::{wait_until, DEFAULT_POLL};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const TOKEN: &str = "test-token-0123456789";
pub const TIMEOUT: Duration = Duration::from_secs(20);
const READ_TIMEOUT: Duration = Duration::from_secs(2);

/// The mixer the source reports; tests change it while the server runs.
pub type Mixer = Arc<Mutex<Option<SourceState>>>;

pub fn mixer() -> Mixer {
    let deck = DeckSnapshot {
        loaded: true,
        effective_rate: 1.0,
        file_sample_rate: 48_000.0,
        length_frames: 480_000,
        ..DeckSnapshot::default()
    };
    Arc::new(Mutex::new(Some(SourceState {
        engine: EngineSnapshot {
            ticks: 0,
            built: 1,
            decks: vec![deck, DeckSnapshot::default()],
            mixer: MixerSnapshot::default(),
            stems: Vec::new(),
            fx: FxSnapshot::default(),
            sampler: SamplerSnapshot::default(),
            automix: AutomixSnapshot::default(),
            record: RecordSnapshot::default(),
            broadcast: BroadcastSnapshot::default(),
            dvs: DvsSnapshot::default(),
            video: VideoSnapshot::default(),
        },
        tracks: vec![Some(TrackMeta {
            id: Some(1),
            title: "First".into(),
            artist: "Someone".into(),
            bpm: Some(128.0),
            key: "8A".into(),
            beat: None,
        })],
    })))
}

pub fn source(mixer: &Mixer) -> SnapshotSource {
    let mixer = Arc::clone(mixer);
    Box::new(move || mixer.lock().unwrap().clone())
}

pub struct Server {
    pub handle: ConnectorHandle,
    pub tap: ConnectorTap,
    pub feed: AudioFeed,
    pub mixer: Mixer,
}

pub fn config() -> ConnectorConfig {
    ConnectorConfig::new(TOKEN)
}

/// A server on a free loopback port with a prepared tap and a ready state.
pub fn start(config: ConnectorConfig) -> Server {
    let server = start_with(config, mixer());
    let addr = server.handle.local_addr();
    let ready = wait_until(TIMEOUT, DEFAULT_POLL, || {
        get(addr, "/state", Some(TOKEN)).0 == 200
    });
    assert!(ready, "state never became ready");
    server
}

pub fn start_with(config: ConnectorConfig, mixer: Mixer) -> Server {
    let (mut tap, feed) = ConnectorTap::channel();
    tap.prepare(48_000.0);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let handle =
        ConnectorServer::serve(listener, config, source(&mixer), feed.clone(), None).unwrap();
    Server {
        handle,
        tap,
        feed,
        mixer,
    }
}

pub fn open(addr: SocketAddr, target: &str, token: Option<&str>) -> TcpStream {
    let mut stream = TcpStream::connect_timeout(&addr, READ_TIMEOUT).unwrap();
    stream.set_read_timeout(Some(READ_TIMEOUT)).unwrap();
    let auth = token.map_or(String::new(), |t| format!("Authorization: Bearer {t}\r\n"));
    let request = format!("GET {target} HTTP/1.1\r\nHost: test\r\n{auth}\r\n");
    stream.write_all(request.as_bytes()).unwrap();
    stream
}

/// Status code and body of a one-shot request.
pub fn get(addr: SocketAddr, target: &str, token: Option<&str>) -> (u16, String) {
    response(open(addr, target, token))
}

pub fn response(mut stream: TcpStream) -> (u16, String) {
    let mut bytes = Vec::new();
    stream.read_to_end(&mut bytes).unwrap();
    let text = String::from_utf8(bytes).unwrap();
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    (status, body.to_owned())
}

/// Reads until `done` accepts what has arrived, or panics after [`TIMEOUT`].
pub fn read_until(stream: &mut TcpStream, bytes: &mut Vec<u8>, done: impl Fn(&[u8]) -> bool) {
    let deadline = Instant::now() + TIMEOUT;
    let mut chunk = [0u8; 4096];
    while !done(bytes) {
        assert!(Instant::now() < deadline, "timed out reading the stream");
        match stream.read(&mut chunk) {
            Ok(0) => panic!("stream ended early: {}", String::from_utf8_lossy(bytes)),
            Ok(n) => bytes.extend_from_slice(&chunk[..n]),
            Err(_) => {}
        }
    }
}

pub fn contains(bytes: &[u8], needle: &str) -> bool {
    bytes.windows(needle.len()).any(|w| w == needle.as_bytes())
}
