//! Lifecycle, authentication, routing, state, events and the client limit.

mod support;

use om_connector::{ConnectorError, ConnectorServer, SetTiming};
use om_testing::wait::{wait_until, DEFAULT_POLL};
use serde_json::Value;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use support::*;

fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

#[test]
fn nothing_listens_until_started_and_after_stop() {
    let mut config = config();
    config.port = free_port();
    let addr = ([127, 0, 0, 1], config.port).into();
    let refused = || TcpStream::connect_timeout(&addr, TIMEOUT).is_err();
    assert!(refused(), "nothing was started");

    let (_tap, feed) = om_connector::ConnectorTap::channel();
    let mixer = mixer();
    let handle =
        ConnectorServer::start(config.clone(), source(&mixer), feed.clone(), None).unwrap();
    assert_eq!(handle.local_addr(), addr);
    assert_eq!(get(addr, "/healthz", None).0, 200);
    handle.stop();
    assert!(refused(), "stopped");

    // The feed is free again.
    let again = ConnectorServer::start(config, source(&mixer), feed, None).unwrap();
    assert_eq!(get(addr, "/healthz", None).0, 200);
    again.stop();
}

#[test]
fn a_feed_serves_one_server_at_a_time() {
    let server = start(config());
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let second =
        ConnectorServer::serve(listener, config(), source(&server.mixer), server.feed, None);
    assert!(matches!(second, Err(ConnectorError::AlreadyActive)));
}

#[test]
fn healthz_needs_no_token_and_everything_else_does() {
    let server = start(config());
    let addr = server.handle.local_addr();
    let (status, body) = get(addr, "/healthz", None);
    assert_eq!((status, body.as_str()), (200, r#"{"ok":true,"v":1}"#));
    for target in ["/state", "/events", "/audio.ogg", "/nope"] {
        for token in [None, Some("wrong-token-0123456789")] {
            let (status, body) = get(addr, target, token);
            assert_eq!(status, 401, "{target} {token:?}");
            assert!(body.contains(r#""error":"unauthorized""#), "{body}");
        }
    }
    let by_query = format!("/state?token={TOKEN}");
    assert_eq!(get(addr, &by_query, None).0, 200);
}

#[test]
fn state_is_versioned_json() {
    let server = start(config());
    let (status, body) = get(server.handle.local_addr(), "/state", Some(TOKEN));
    assert_eq!(status, 200);
    let state: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(state["v"], 1);
    assert_eq!(state["decks"][0]["deck"], "A");
    assert_eq!(state["decks"][0]["state"], "paused");
    assert_eq!(state["decks"][0]["track"]["title"], "First");
    assert_eq!(state["decks"][0]["bpm"], 128.0);
    assert_eq!(state["decks"][0]["key"], "8A");
    assert_eq!(state["decks"][0]["durationSec"], 10.0);
    assert_eq!(state["decks"][1]["state"], "empty");
    assert_eq!(state["mix"]["crossfader"], 0.0);
    assert_eq!(state["video"]["readyA"], false);
    assert_eq!(state["broadcast"]["state"], "off");
    assert_eq!(state["recording"]["active"], false);
    assert_eq!(state["health"]["clients"], 1);
    assert_eq!(state["health"]["audioDrops"], 0);
}

#[test]
fn state_and_events_wait_for_the_source() {
    let server = start_with(config(), Arc::new(Mutex::new(None)));
    let addr = server.handle.local_addr();
    for target in ["/state", "/events"] {
        let (status, body) = get(addr, target, Some(TOKEN));
        assert_eq!(status, 503, "{target}");
        assert!(body.contains("state not ready"), "{body}");
    }
}

#[test]
fn events_greet_with_the_state_then_report_changes() {
    let server = start(config());
    let mut stream = open(server.handle.local_addr(), "/events", Some(TOKEN));
    let mut bytes = Vec::new();
    read_until(&mut stream, &mut bytes, |b| {
        contains(b, "event: hello\n") && b.ends_with(b"\n\n")
    });
    assert!(contains(&bytes, "Content-Type: text/event-stream"));
    assert!(contains(&bytes, r#""type":"hello""#));
    assert!(contains(&bytes, r#""title":"First""#));

    bytes.clear();
    if let Some(state) = server.mixer.lock().unwrap().as_mut() {
        state.engine.decks[0].playing = true;
    }
    read_until(&mut stream, &mut bytes, |b| {
        contains(b, "event: deck\n") && b.ends_with(b"\n\n")
    });
    let text = String::from_utf8(bytes).unwrap();
    let data = text.lines().find_map(|l| l.strip_prefix("data: ")).unwrap();
    let event: Value = serde_json::from_str(data).unwrap();
    assert_eq!(event["v"], 1);
    assert_eq!(event["type"], "deck");
    assert!(event["atMs"].as_u64().unwrap() > 0);
    assert_eq!(event["data"]["deck"], "A");
    assert_eq!(event["data"]["state"], "playing");
}

#[test]
fn the_client_limit_is_enforced_and_freed() {
    let mut config = config();
    config.max_clients = 1;
    let server = start(config);
    let addr = server.handle.local_addr();
    let mut held = open(addr, "/events", Some(TOKEN));
    read_until(&mut held, &mut Vec::new(), |b| contains(b, "event: hello"));
    assert_eq!(server.handle.status().clients, 1);

    let (status, body) = get(addr, "/healthz", None);
    assert_eq!(status, 503);
    assert!(body.contains("client limit reached"), "{body}");

    drop(held);
    let freed = wait_until(TIMEOUT, DEFAULT_POLL, || {
        server.handle.status().clients == 0
    });
    assert!(freed, "the slot was not released");
    assert_eq!(get(addr, "/healthz", None).0, 200);
}

#[test]
fn unknown_paths_methods_and_huge_headers_are_refused() {
    let server = start(config());
    let addr = server.handle.local_addr();
    let (status, body) = get(addr, "/nope", Some(TOKEN));
    assert_eq!(status, 404);
    assert!(body.contains("not found"), "{body}");

    let send = |request: &[u8]| {
        let mut stream = TcpStream::connect_timeout(&addr, TIMEOUT).unwrap();
        stream.set_read_timeout(Some(TIMEOUT)).unwrap();
        stream.write_all(request).unwrap();
        let mut head = [0u8; 12];
        stream.read_exact(&mut head).unwrap();
        String::from_utf8_lossy(&head).into_owned()
    };
    assert_eq!(send(b"POST /state HTTP/1.1\r\n\r\n"), "HTTP/1.1 405");
    assert_eq!(send(b"garbage\r\n\r\n"), "HTTP/1.1 400");
    let huge = format!("GET /state HTTP/1.1\r\nX: {}\r\n", "a".repeat(9_000));
    assert_eq!(send(huge.as_bytes()), "HTTP/1.1 431");
}

#[test]
fn stopping_ends_open_streams() {
    let server = start(config());
    let mut events = open(server.handle.local_addr(), "/events", Some(TOKEN));
    read_until(&mut events, &mut Vec::new(), |b| {
        contains(b, "event: hello")
    });
    server.handle.stop();
    let mut rest = Vec::new();
    events.read_to_end(&mut rest).unwrap();
}

/// The next event of this type, as its JSON envelope.
fn event(stream: &mut TcpStream, bytes: &mut Vec<u8>, kind: &str) -> Value {
    let head = format!("event: {kind}\ndata: ");
    read_until(stream, bytes, |b| {
        let text = String::from_utf8_lossy(b);
        text.split_once(&head)
            .is_some_and(|(_, rest)| rest.contains("\n\n"))
    });
    let text = String::from_utf8_lossy(bytes).into_owned();
    let (_, rest) = text.split_once(&head).unwrap();
    serde_json::from_str(rest.split_once("\n\n").unwrap().0).unwrap()
}

fn set_playing(server: &Server, playing: bool) {
    if let Some(state) = server.mixer.lock().unwrap().as_mut() {
        state.engine.decks[0].playing = playing;
    }
}

fn quick_sets(end_after: Duration) -> Server {
    let mut config = config();
    config.set_timing = SetTiming {
        start_after: Duration::from_millis(100),
        end_after,
    };
    start(config)
}

#[test]
fn a_set_starts_and_ends_on_the_event_stream_and_in_state() {
    let server = quick_sets(Duration::from_millis(300));
    let addr = server.handle.local_addr();
    let mut stream = open(addr, "/events", Some(TOKEN));
    let mut bytes = Vec::new();
    let hello = event(&mut stream, &mut bytes, "hello");
    assert_eq!(hello["data"]["set"]["active"], false);
    assert!(hello["data"]["set"]["startedAtMs"].is_null());

    set_playing(&server, true);
    let started = event(&mut stream, &mut bytes, "setStart");
    assert_eq!(started["type"], "setStart");
    let since = started["data"]["startedAtMs"].as_u64().unwrap();
    assert!(started["data"]["endedAtMs"].is_null());
    let state: Value = serde_json::from_str(&get(addr, "/state", Some(TOKEN)).1).unwrap();
    assert_eq!(state["set"]["active"], true);

    set_playing(&server, false);
    let ended = event(&mut stream, &mut bytes, "setEnd");
    assert_eq!(ended["data"]["active"], false);
    assert_eq!(ended["data"]["startedAtMs"], since);
    assert!(ended["data"]["endedAtMs"].as_u64().unwrap() >= since);
}

#[test]
fn stopping_the_connector_ends_the_running_set() {
    let server = quick_sets(Duration::from_secs(600));
    let mut stream = open(server.handle.local_addr(), "/events", Some(TOKEN));
    let mut bytes = Vec::new();
    event(&mut stream, &mut bytes, "hello");
    set_playing(&server, true);
    event(&mut stream, &mut bytes, "setStart");
    server.handle.stop();
    stream.read_to_end(&mut bytes).unwrap();
    let text = String::from_utf8(bytes).unwrap();
    assert_eq!(text.matches("event: setEnd\n").count(), 1, "{text}");
}
