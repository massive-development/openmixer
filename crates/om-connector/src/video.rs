//! The mixed video output: what the host feeds in, `/video.mjpg` and `/video.png`.
//!
//! The images are PNG, not JPEG (the pure-Rust JPEG encoder's licence is not allowed here), so
//! the stream's parts are `image/png` although its path keeps the usual `.mjpg` name.

use crate::endpoints::not_ready;
use crate::fanout::Page;
use crate::response;
use crate::server::{peer_closed, Service};
use crate::video_hub::VideoHub;
use std::io::{self, Write};
use std::net::TcpStream;
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

const BOUNDARY: &str = "om-frame";
const IMAGE: &str = "image/png";
const QUIET_CHECK: Duration = Duration::from_millis(200);
/// A still picture is sent again this often, so a client does not take the stream for stalled.
const REPEAT: Duration = Duration::from_secs(1);

/// One picture of the mixed output.
#[derive(Clone, PartialEq, Eq)]
pub struct ConnectorVideoFrame {
    pub width: u32,
    pub height: u32,
    /// Row-major RGBA8, `width * height * 4` bytes.
    pub rgba: Vec<u8>,
}

impl std::fmt::Debug for ConnectorVideoFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ConnectorVideoFrame({}x{})", self.width, self.height)
    }
}

/// The answer to one reading of a [`VideoFeed`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VideoPoll {
    /// Video is off or has no picture yet.
    Unavailable,
    /// Nothing new since the number passed in.
    Unchanged,
    /// A picture and the number to pass in next time.
    New(u64, ConnectorVideoFrame),
}

/// Called on the connector's video thread with the number of the last picture it took (`None` at
/// first and after [`VideoPoll::Unavailable`]). It must be quick: copy, never render or encode.
pub type VideoFeed = Box<dyn FnMut(Option<u64>) -> VideoPoll + Send>;

/// Leaves the hub however the handler ends.
struct Subscription<'a> {
    hub: &'a VideoHub,
    id: u64,
}

impl Drop for Subscription<'_> {
    fn drop(&mut self) {
        self.hub.unsubscribe(self.id);
    }
}

/// `/video.mjpg`: a `multipart/x-mixed-replace` stream. It stays open, quiet, while video is off.
pub(crate) fn stream(service: &Service, out: &mut TcpStream) -> io::Result<()> {
    if service.video.latest().is_none() {
        return unavailable(service, out);
    }
    let content_type = format!("multipart/x-mixed-replace; boundary={BOUNDARY}");
    response::stream_head(out, &content_type)?;
    write!(out, "--{BOUNDARY}\r\n")?;
    let (id, frames) = service.video.subscribe();
    let _subscription = Subscription {
        hub: &service.video,
        id,
    };
    let mut sent = Instant::now();
    loop {
        match frames.recv_timeout(QUIET_CHECK) {
            Ok(frame) => part(out, &frame)?,
            Err(RecvTimeoutError::Timeout) if !peer_closed(out) => {
                let again = (sent.elapsed() >= REPEAT).then(|| service.video.latest());
                let Some(frame) = again.flatten() else {
                    continue;
                };
                part(out, &frame)?;
            }
            Err(_) => return Ok(()),
        }
        sent = Instant::now();
    }
}

/// The boundary follows the image, so a client can show the part as soon as it arrives.
fn part(out: &mut impl Write, frame: &Page) -> io::Result<()> {
    write!(
        out,
        "Content-Type: {IMAGE}\r\nContent-Length: {}\r\n\r\n",
        frame.len()
    )?;
    out.write_all(frame)?;
    write!(out, "\r\n--{BOUNDARY}\r\n")
}

/// `/video.png`: the latest picture.
pub(crate) fn snapshot(service: &Service, out: &mut TcpStream) -> io::Result<()> {
    match service.video.request() {
        Some(frame) => response::body(out, "200 OK", IMAGE, &frame),
        None => unavailable(service, out),
    }
}

fn unavailable(service: &Service, out: &mut TcpStream) -> io::Result<()> {
    let enabled = service.view().is_some_and(|v| v.video.enabled);
    let why = if enabled {
        "video not ready"
    } else {
        "video is off"
    };
    not_ready(out, why)
}
