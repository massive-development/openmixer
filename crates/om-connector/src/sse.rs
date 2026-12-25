//! `/events`: a `hello` with the full state, then one event per change.

use crate::endpoints::{full_state, not_ready, unix_ms};
use crate::events::Tracker;
use crate::server::{peer_closed, Service};
use crate::{response, SCHEMA_VERSION};
use serde_json::{json, Value};
use std::io::{self, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

const TICK: Duration = Duration::from_millis(50);
/// Keeps idle proxies and clients from giving up.
const PING: Duration = Duration::from_secs(5);

pub(crate) fn serve(service: &Service, stream: &mut TcpStream) -> io::Result<()> {
    let Some(view) = service.view() else {
        return not_ready(stream, "state not ready");
    };
    response::stream_head(stream, "text/event-stream")?;
    send(stream, "hello", full_state(service, &view))?;
    follow(service, stream, Tracker::new(&view))
}

fn follow(service: &Service, stream: &mut TcpStream, mut tracker: Tracker) -> io::Result<()> {
    let mut quiet_since = Instant::now();
    while !service.stopping() && !peer_closed(stream) {
        std::thread::sleep(TICK);
        let now = Instant::now();
        let changes = service.view().map(|v| tracker.changes(&v, now));
        for event in changes.unwrap_or_default() {
            send(stream, event.kind, event.data)?;
            quiet_since = now;
        }
        if now - quiet_since >= PING {
            stream.write_all(b": ping\n\n")?;
            quiet_since = now;
        }
    }
    if service.stopping() {
        if let Some(event) = tracker.set_ended(service.close_set(), Instant::now()) {
            send(stream, event.kind, event.data)?;
        }
    }
    Ok(())
}

fn send(stream: &mut TcpStream, kind: &str, data: Value) -> io::Result<()> {
    let envelope = json!({"v": SCHEMA_VERSION, "type": kind, "atMs": unix_ms(), "data": data});
    // Compact JSON has no newlines, so one `data:` line is enough.
    stream.write_all(format!("event: {kind}\ndata: {envelope}\n\n").as_bytes())
}
