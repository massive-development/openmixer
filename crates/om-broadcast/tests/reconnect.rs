//! Dropped connections, stops that must not wait, and titles, against a loopback mock.

mod support;

use om_broadcast::{
    BroadcastConfig, BroadcastControl, BroadcastState, BroadcastTap, Broadcaster, Reconnect,
    TrackTags,
};
use om_testing::wait::{wait_until, DEFAULT_POLL};
use std::time::{Duration, Instant};
use support::{chains, feed_tone, tags, wait_state, MultiServer, Script, TIMEOUT};

const RATE: f64 = 48_000.0;
/// Well under the network timeouts of five and ten seconds.
const PROMPT: Duration = Duration::from_secs(2);

fn prepared() -> (BroadcastTap, BroadcastControl) {
    let (mut tap, control) = Broadcaster::create();
    tap.prepare(RATE);
    (tap, control)
}

fn config(url: &str, attempts: u32, first_ms: u64) -> BroadcastConfig {
    let mut config = BroadcastConfig::new(url, "/live");
    config.password = Some("hunter2".into());
    config.reconnect = Reconnect {
        attempts,
        first: Duration::from_millis(first_ms),
        max: Duration::from_millis(first_ms),
        stable: Duration::from_secs(60),
    };
    config
}

/// Feeds audio until `done`, so a dead socket is noticed.
fn feed_until(tap: &mut BroadcastTap, done: impl Fn() -> bool) {
    let met = wait_until(TIMEOUT, DEFAULT_POLL, || {
        feed_tone(tap, RATE, 960);
        done()
    });
    assert!(met, "condition never met");
}

#[test]
fn a_dropped_connection_is_set_up_again_and_streams_on() {
    let server = MultiServer::start(&[Script::Drop(600), Script::Serve]);
    let (mut tap, control) = prepared();
    control.start(&config(&server.url, 3, 20)).unwrap();
    wait_state(&control, BroadcastState::Streaming);
    let second = || {
        server
            .connections()
            .get(1)
            .is_some_and(|c| c.body.len() > 600)
    };
    feed_until(&mut tap, second);
    wait_state(&control, BroadcastState::Streaming);
    assert_eq!(control.error_message(), None, "cleared once back on air");
    let summary = control.stop();
    assert_eq!(summary.error, None);
    let connections = server.connections();
    // A fresh connection needs its own headers.
    assert!(connections[1].body.starts_with(b"OggS"));
    assert!(connections[1].head.starts_with("PUT /live "));
    assert!(summary.bytes_sent as usize > connections[1].body.len());
}

#[test]
fn the_wait_is_reported_as_reconnecting_and_a_stop_ends_it_at_once() {
    let server = MultiServer::start(&[Script::Drop(100)]);
    let (mut tap, control) = prepared();
    control.start(&config(&server.url, 3, 60_000)).unwrap();
    feed_until(&mut tap, || control.state() == BroadcastState::Reconnecting);
    assert!(control.error_message().is_some(), "says why");
    let started = Instant::now();
    control.stop();
    assert!(started.elapsed() < PROMPT, "{:?}", started.elapsed());
    assert_eq!(control.state(), BroadcastState::Idle);
}

#[test]
fn giving_up_ends_in_an_error_without_the_password() {
    let server = MultiServer::start(&[Script::Drop(100), Script::Refuse]);
    let (mut tap, control) = prepared();
    control.start(&config(&server.url, 2, 10)).unwrap();
    feed_until(&mut tap, || control.state() == BroadcastState::Error);
    let message = control.error_message().unwrap();
    assert!(message.contains("403"), "{message}");
    assert!(!message.contains("hunter2"));
    assert_eq!(server.connections().len(), 3, "one stream and two tries");
}

#[test]
fn a_server_that_never_took_the_stream_is_not_retried() {
    let server = MultiServer::start(&[Script::Refuse]);
    let (_tap, control) = prepared();
    control.start(&config(&server.url, 5, 10)).unwrap();
    wait_state(&control, BroadcastState::Error);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(server.connections().len(), 1);
}

#[test]
fn a_stop_during_a_silent_handshake_returns_at_once() {
    let server = MultiServer::start(&[Script::Silent]);
    let (_tap, control) = prepared();
    control.start(&config(&server.url, 3, 10)).unwrap();
    server.wait_for("the request", |c| {
        c.first().is_some_and(|c| !c.head.is_empty())
    });
    let started = Instant::now();
    assert_eq!(control.stop().error, None);
    assert!(started.elapsed() < PROMPT, "{:?}", started.elapsed());
}

#[test]
fn titles_travel_in_the_header_of_chained_streams() {
    let server = MultiServer::start(&[Script::Serve]);
    let (mut tap, control) = prepared();
    control.set_track(TrackTags::new("First", "Ann"));
    control.start(&config(&server.url, 0, 10)).unwrap();
    wait_state(&control, BroadcastState::Streaming);
    feed_tone(&mut tap, RATE, 4800);
    server.wait_for("audio", |c| c.first().is_some_and(|c| c.body.len() > 600));
    control.set_track(TrackTags::new("Second", "Bo"));
    // The same tags again must not restart the stream.
    control.set_track(TrackTags::new("Second", "Bo"));
    server.wait_for("the new stream", |c| chains(&c[0].body).len() == 2);
    feed_tone(&mut tap, RATE, 4800);
    control.stop();
    server.wait_for("the end", |c| c.first().is_some_and(|c| c.closed));
    let body = server.connections()[0].body.clone();
    let parts = chains(&body);
    assert_eq!(parts.len(), 2);
    assert_eq!(tags(parts[0]), (Some("First".into()), Some("Ann".into())));
    assert_eq!(tags(parts[1]), (Some("Second".into()), Some("Bo".into())));
    for part in parts {
        let (_, pcm) = support::decode(part);
        assert!(!pcm.is_empty(), "each part decodes by itself");
    }
}
