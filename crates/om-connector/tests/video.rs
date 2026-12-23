//! The video endpoints: the PNG multipart stream, the single picture, slow clients and video off.

mod support;

use om_connector::{ConnectorServer, ConnectorTap, ConnectorVideoFrame, VideoFeed, VideoPoll};
use om_testing::wait::{wait_until, DEFAULT_POLL};
use std::io::{Cursor, Read};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use std::time::{Duration, Instant};
use support::*;

const BOUNDARY: &[u8] = b"--om-frame\r\n";

/// What the test controls about the host's video.
#[derive(Clone)]
struct Camera {
    on: Arc<AtomicBool>,
    /// The picture changes with every reading.
    moving: Arc<AtomicBool>,
    taken: Arc<AtomicU64>,
    /// Replaces the width given to [`Camera::feed`] when not zero.
    width: Arc<AtomicU32>,
}

impl Camera {
    fn new() -> Self {
        Self {
            on: Arc::new(AtomicBool::new(true)),
            moving: Arc::new(AtomicBool::new(true)),
            taken: Arc::default(),
            width: Arc::default(),
        }
    }

    fn feed(&self, width: u32, height: u32) -> VideoFeed {
        let camera = self.clone();
        Box::new(move |seen| {
            if !camera.on.load(Relaxed) {
                return VideoPoll::Unavailable;
            }
            if seen.is_some() && !camera.moving.load(Relaxed) {
                return VideoPoll::Unchanged;
            }
            let number = camera.taken.fetch_add(1, Relaxed) + 1;
            let width = match camera.width.load(Relaxed) {
                0 => width,
                other => other,
            };
            VideoPoll::New(number, noise(width, height, number))
        })
    }
}

/// Incompressible pixels, so frames are as large as they can get.
fn noise(width: u32, height: u32, seed: u64) -> ConnectorVideoFrame {
    let mut x = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    let bytes = width as usize * height as usize * 4;
    let rgba = std::iter::repeat_with(|| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        (x >> 32) as u8
    });
    ConnectorVideoFrame {
        width,
        height,
        rgba: rgba.take(bytes).collect(),
    }
}

fn serve(video: Option<VideoFeed>, mixer: &Mixer) -> Server {
    let (tap, feed) = ConnectorTap::channel();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let source = source(mixer);
    let handle = ConnectorServer::serve(listener, config(), source, feed.clone(), video).unwrap();
    Server {
        handle,
        tap,
        feed,
        mixer: Arc::clone(mixer),
    }
}

/// A server showing `camera`, once its first picture is ready.
fn showing(camera: &Camera, width: u32, height: u32) -> Server {
    let server = serve(Some(camera.feed(width, height)), &mixer());
    let addr = server.handle.local_addr();
    let ready = wait_until(TIMEOUT, DEFAULT_POLL, || picture(addr).0.contains("200 OK"));
    assert!(ready, "no picture");
    server
}

/// Head and body of `/video.jpg`.
fn picture(addr: std::net::SocketAddr) -> (String, Vec<u8>) {
    let mut bytes = Vec::new();
    open(addr, "/video.jpg", Some(TOKEN))
        .read_to_end(&mut bytes)
        .unwrap();
    let at = end_of_head(&bytes).unwrap();
    let body = bytes.split_off(at);
    (String::from_utf8(bytes).unwrap(), body)
}

fn end_of_head(bytes: &[u8]) -> Option<usize> {
    bytes
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|at| at + 4)
}

/// The images of the complete parts received so far.
fn parts(bytes: &[u8]) -> Vec<&[u8]> {
    let mut found = Vec::new();
    let Some(at) = end_of_head(bytes) else {
        return found;
    };
    let Some(mut rest) = bytes[at..].strip_prefix(BOUNDARY) else {
        return found;
    };
    while let Some(at) = end_of_head(rest) {
        let head = std::str::from_utf8(&rest[..at]).unwrap();
        assert!(head.contains("Content-Type: image/png\r\n"), "{head}");
        let length = head.split("Content-Length: ").nth(1).unwrap();
        let length: usize = length.trim().parse().unwrap();
        let end = at + length + 2 + BOUNDARY.len();
        if rest.len() < end {
            break;
        }
        assert_eq!(&rest[at + length..end], [b"\r\n", BOUNDARY].concat());
        found.push(&rest[at..at + length]);
        rest = &rest[end..];
    }
    found
}

/// Reads until the stream has delivered `want` parts.
fn watch(stream: &mut TcpStream, bytes: &mut Vec<u8>, want: usize) {
    read_until(stream, bytes, |b| parts(b).len() >= want);
}

/// The size of a whole, well-formed PNG.
fn size_of(image: &[u8]) -> (u32, u32) {
    assert_eq!(&image[..8], b"\x89PNG\r\n\x1a\n");
    assert!(contains(&image[image.len() - 12..], "IEND"));
    let mut reader = png::Decoder::new(Cursor::new(image)).read_info().unwrap();
    let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut pixels).unwrap();
    (info.width, info.height)
}

#[test]
fn the_stream_delivers_one_png_per_new_frame_at_a_capped_rate() {
    let camera = Camera::new();
    let server = showing(&camera, 32, 18);
    let mut stream = open(server.handle.local_addr(), "/video.mjpg", Some(TOKEN));
    let mut bytes = Vec::new();
    watch(&mut stream, &mut bytes, 2);
    let started = Instant::now();
    watch(&mut stream, &mut bytes, 9);
    // Seven intervals of at least 66 ms; the camera has a new frame at every reading.
    assert!(started.elapsed() >= Duration::from_millis(350));
    assert!(contains(
        &bytes,
        "Content-Type: multipart/x-mixed-replace; boundary=om-frame"
    ));
    let images = parts(&bytes);
    assert!(images.iter().all(|i| size_of(i) == (32, 18)));
    assert_ne!(images[2], images[3]);
    assert_eq!(server.handle.status().video_clients, 1);
    drop(stream);
    let gone = wait_until(TIMEOUT, DEFAULT_POLL, || {
        server.handle.status().video_clients == 0
    });
    assert!(gone, "{:?}", server.handle.status());
}

#[test]
fn the_single_picture_is_a_png_with_a_length() {
    let server = showing(&Camera::new(), 32, 18);
    let (head, image) = picture(server.handle.local_addr());
    assert!(head.contains("Content-Type: image/png\r\n"), "{head}");
    let length = format!("Content-Length: {}\r\n", image.len());
    assert!(head.contains(&length), "{head}");
    assert_eq!(size_of(&image), (32, 18));
}

#[test]
fn a_still_picture_is_encoded_once_and_repeated() {
    let camera = Camera::new();
    camera.moving.store(false, Relaxed);
    let server = showing(&camera, 32, 18);
    let mut stream = open(server.handle.local_addr(), "/video.mjpg", Some(TOKEN));
    let mut bytes = Vec::new();
    watch(&mut stream, &mut bytes, 2);
    let images = parts(&bytes);
    assert_eq!(images[0], images[1]);
    assert_eq!(camera.taken.load(Relaxed), 1);
}

#[test]
fn a_slow_video_client_skips_frames_and_is_counted() {
    let server = showing(&Camera::new(), 640, 360);
    let addr = server.handle.local_addr();
    // Never read from.
    let _stalled = open(addr, "/video.mjpg", Some(TOKEN));
    let dropped = wait_until(TIMEOUT * 3, DEFAULT_POLL, || {
        server.handle.status().video_drops > 0
    });
    let status = server.handle.status();
    assert!(dropped, "{status:?}");
    assert_eq!(status.video_client_drops.len(), 1);
    assert_eq!(status.audio_drops, 0);
    let (_, body) = get(addr, "/state", Some(TOKEN));
    assert!(body.contains(r#""videoDrops":"#), "{body}");
    assert!(!body.contains(r#""videoDrops":0"#), "{body}");
}

#[test]
fn video_that_is_off_or_not_ready_answers_503() {
    let mixer = mixer();
    let camera = Camera::new();
    camera.on.store(false, Relaxed);
    for video in [None, Some(camera.feed(32, 18))] {
        let server = serve(video, &mixer);
        let addr = server.handle.local_addr();
        let ready = wait_until(TIMEOUT, DEFAULT_POLL, || {
            get(addr, "/state", Some(TOKEN)).0 == 200
        });
        assert!(ready);
        for path in ["/video.mjpg", "/video.jpg"] {
            assert_eq!(get(addr, path, None).0, 401);
            let (status, body) = get(addr, path, Some(TOKEN));
            assert_eq!(status, 503);
            assert!(body.contains(r#""error":"video is off""#), "{body}");
        }
        mixer.lock().unwrap().as_mut().unwrap().engine.video.enabled = true;
        let told = wait_until(TIMEOUT, DEFAULT_POLL, || {
            get(addr, "/video.jpg", Some(TOKEN))
                .1
                .contains("video not ready")
        });
        assert!(told);
        mixer.lock().unwrap().as_mut().unwrap().engine.video.enabled = false;
    }
}

#[test]
fn turning_video_off_drops_the_old_picture_and_stopping_ends_the_stream() {
    let camera = Camera::new();
    let server = showing(&camera, 32, 18);
    let addr = server.handle.local_addr();
    let mut stream = open(addr, "/video.mjpg", Some(TOKEN));
    let mut bytes = Vec::new();
    watch(&mut stream, &mut bytes, 2);

    camera.on.store(false, Relaxed);
    let gone = wait_until(TIMEOUT, DEFAULT_POLL, || {
        picture(addr).0.contains("503 Service Unavailable")
    });
    assert!(gone, "the old picture is still served");
    // The open stream resumes when video returns.
    camera.width.store(16, Relaxed);
    camera.on.store(true, Relaxed);
    read_until(&mut stream, &mut bytes, |b| {
        parts(b).last().is_some_and(|i| size_of(i) == (16, 18))
    });

    server.handle.stop();
    stream.read_to_end(&mut bytes).unwrap();
}
