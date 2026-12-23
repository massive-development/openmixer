//! Routing, authentication and the two one-shot answers.

use crate::request::{self, BadRequest, Request};
use crate::server::Service;
use crate::state::MixerView;
use crate::{audio, response, token, video, SCHEMA_VERSION};
use serde_json::{json, Value};
use std::io;
use std::net::TcpStream;
use std::time::{SystemTime, UNIX_EPOCH};

/// Serves one connection; returns when its response or stream is over.
pub(crate) fn handle(service: &Service, stream: &mut TcpStream) -> io::Result<()> {
    match request::read(stream) {
        Ok(request) => route(service, stream, &request),
        Err(BadRequest::TooLarge) => {
            response::error(
                stream,
                "431 Request Header Fields Too Large",
                "headers too large",
            )?;
            crate::server::drain(stream);
            Ok(())
        }
        Err(BadRequest::Malformed) => response::error(stream, "400 Bad Request", "bad request"),
        Err(BadRequest::Gone) => Ok(()),
    }
}

fn route(service: &Service, stream: &mut TcpStream, request: &Request) -> io::Result<()> {
    if request.method != "GET" {
        return response::error(stream, "405 Method Not Allowed", "only GET is supported");
    }
    if request.path == "/healthz" {
        return response::json_body(stream, "200 OK", &json!({"ok": true, "v": SCHEMA_VERSION}));
    }
    // Checked before the path, so unauthenticated callers learn nothing about it.
    if !authorized(service, request) {
        return response::error(stream, "401 Unauthorized", "unauthorized");
    }
    match request.path.as_str() {
        "/state" => state(service, stream),
        "/events" => crate::sse::serve(service, stream),
        "/audio.ogg" => audio::serve(service, stream),
        "/video.mjpg" => video::stream(service, stream),
        "/video.png" => video::snapshot(service, stream),
        _ => response::error(stream, "404 Not Found", "not found"),
    }
}

fn authorized(service: &Service, request: &Request) -> bool {
    let given = request.token.as_deref();
    given.is_some_and(|given| token::matches(&service.token, given))
}

fn state(service: &Service, stream: &mut TcpStream) -> io::Result<()> {
    match service.view() {
        Some(view) => response::json_body(stream, "200 OK", &full_state(service, &view)),
        None => not_ready(stream, "state not ready"),
    }
}

pub(crate) fn not_ready(stream: &mut TcpStream, why: &str) -> io::Result<()> {
    response::error(stream, "503 Service Unavailable", why)
}

/// The mixer view plus the connector's health.
pub(crate) fn full_state(service: &Service, view: &MixerView) -> Value {
    let status = service.status();
    let mut state = json!(view);
    state["v"] = json!(SCHEMA_VERSION);
    state["atMs"] = json!(unix_ms());
    state["health"] = json!({
        "uptimeMs": status.uptime_ms,
        "clients": status.clients,
        "audioDrops": status.audio_drops,
        "ringDrops": status.ring_drops,
        "videoDrops": status.video_drops,
    });
    state
}

pub(crate) fn unix_ms() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |d| d.as_millis() as u64)
}
