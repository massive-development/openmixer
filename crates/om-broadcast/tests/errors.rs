//! Failures end in the Error state with a message that never carries the password.

mod support;

use om_broadcast::{
    BroadcastConfig, BroadcastControl, BroadcastError, BroadcastState, Broadcaster,
};
use std::net::TcpListener;
use support::{wait_state, MockServer};

const PASSWORD: &str = "hunter2";

fn config(url: &str) -> BroadcastConfig {
    let mut config = BroadcastConfig::new(url, "/live");
    config.password = Some(PASSWORD.into());
    config
}

fn prepared() -> BroadcastControl {
    let (mut tap, control) = Broadcaster::create();
    tap.prepare(48_000.0);
    control
}

/// Waits for the failure, then checks that `stop` hands it over and clears it.
fn failure(control: &BroadcastControl) -> String {
    wait_state(control, BroadcastState::Error);
    assert!(control.status().has_error);
    let message = control.error_message().unwrap();
    let summary = control.stop();
    assert_eq!(summary.error.as_deref(), Some(message.as_str()));
    assert_eq!(control.state(), BroadcastState::Idle);
    assert!(!control.status().has_error);
    assert!(!message.contains(PASSWORD), "{message}");
    message
}

#[test]
fn a_401_is_reported_with_its_status_line() {
    let server = MockServer::start("HTTP/1.0 401 Unauthorized hunter2\r\n\r\n");
    let control = prepared();
    control.start(&config(&server.url)).unwrap();
    let message = failure(&control);
    assert!(message.contains("401 Unauthorized"), "{message}");
}

#[test]
fn a_refused_connection_is_reported_and_a_new_start_recovers() {
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let control = prepared();
    control
        .start(&config(&format!("http://127.0.0.1:{port}")))
        .unwrap();
    wait_state(&control, BroadcastState::Error);
    let message = control.error_message().unwrap();
    assert!(message.contains("cannot connect"), "{message}");
    assert!(!message.contains(PASSWORD));

    // No stop in between: start replaces the failed worker.
    let server = MockServer::start("HTTP/1.0 200 OK\r\n\r\n");
    control.start(&config(&server.url)).unwrap();
    wait_state(&control, BroadcastState::Streaming);
    assert_eq!(control.stop().error, None);
}

#[test]
fn https_to_a_server_without_tls_fails() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("https://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        let (mut socket, _) = listener.accept().unwrap();
        let _ = socket.read(&mut [0u8; 2048]).unwrap();
        socket.write_all(b"HTTP/1.0 200 OK\r\n\r\n").unwrap();
    });
    let control = prepared();
    control.start(&config(&url)).unwrap();
    failure(&control);
}

#[test]
fn a_server_that_hangs_up_mid_stream_is_reported() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        let (mut socket, _) = listener.accept().unwrap();
        let mut request = [0u8; 2048];
        let _ = socket.read(&mut request).unwrap();
        socket.write_all(b"HTTP/1.0 200 OK\r\n\r\n").unwrap();
    });
    let (mut tap, control) = Broadcaster::create();
    tap.prepare(48_000.0);
    control.start(&config(&url)).unwrap();
    let block = vec![0.1; 960];
    let failed = om_testing::wait::wait_until(
        support::TIMEOUT,
        std::time::Duration::from_millis(5),
        || {
            tap.process(&block, &block);
            control.state() == BroadcastState::Error
        },
    );
    assert!(failed);
    failure(&control);
}

#[test]
fn bad_settings_fail_before_any_thread_starts() {
    let (mut tap, control) = Broadcaster::create();
    let good = config("http://127.0.0.1:9");
    assert!(matches!(
        control.start(&good),
        Err(BroadcastError::NotPrepared)
    ));
    tap.prepare(48_000.0);
    let mut bad = good;
    bad.name = "x\r\nIce-Public: 1".into();
    assert!(matches!(
        control.start(&bad),
        Err(BroadcastError::InvalidConfig(_))
    ));
    assert_eq!(control.state(), BroadcastState::Idle);
}
