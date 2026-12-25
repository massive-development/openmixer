//! The WLED client against a loopback stand-in for a device.

use om_lighting::{LightingError, WledClient, WledInfo, WledState};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

const INFO: &str = r#"{"ver":"0.15.0","name":"Booth","leds":{"count":144},"live":true,
    "lm":"DDP","lip":"10.0.0.2","mac":"aabbccddeeff","udpport":21325,"u":{"AudioReactive":["on"]}}"#;
const STATE: &str = r#"{"on":true,"bri":128}"#;
const CFG: &str = r#"{"um":{"AudioReactive":{"enabled":true,"sync":{"port":11988,"mode":2}}}}"#;

#[derive(Clone)]
struct Request {
    line: String,
    headers: String,
    body: String,
}

/// Answers each path with a fixed status and body; unknown paths get 404.
struct Device {
    host: String,
    requests: Arc<Mutex<Vec<Request>>>,
}

type Route = (&'static str, u16, String);

impl Device {
    fn start(routes: Vec<Route>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let host = listener.local_addr().unwrap().to_string();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&requests);
        // The thread ends with the test process.
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { return };
                let mut reader = BufReader::new(stream);
                let request = read_request(&mut reader);
                let path = request.line.split(' ').nth(1).unwrap_or_default();
                let (status, body) = routes
                    .iter()
                    .find(|route| route.0 == path)
                    .map_or((404, ""), |route| (route.1, route.2.as_str()));
                let reply = format!(
                    "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nLocation: /json/info\r\n\
                     Connection: close\r\n\r\n{body}",
                    body.len()
                );
                seen.lock().unwrap().push(request);
                // Status 0 stands for a connection that dies before any reply.
                if status == 0 {
                    continue;
                }
                // A client that stops reading early may close first.
                let _ = reader.get_mut().write_all(reply.as_bytes());
            }
        });
        Self { host, requests }
    }

    fn healthy(cfg: &str) -> Self {
        Self::start(vec![
            ("/json/info", 200, INFO.into()),
            ("/json/state", 200, STATE.into()),
            ("/json/cfg", 200, cfg.into()),
        ])
    }

    fn requests(&self) -> Vec<Request> {
        self.requests.lock().unwrap().clone()
    }
}

fn read_request(reader: &mut impl BufRead) -> Request {
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let mut headers = String::new();
    loop {
        let mut header = String::new();
        reader.read_line(&mut header).unwrap();
        if header.trim().is_empty() {
            break;
        }
        headers.push_str(&header.to_ascii_lowercase());
    }
    let length = headers
        .lines()
        .find_map(|h| h.strip_prefix("content-length:"))
        .map_or(0, |v| v.trim().parse().unwrap());
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    Request {
        line: line.trim().to_string(),
        headers,
        body: String::from_utf8(body).unwrap(),
    }
}

fn probe(device: &Device) -> Result<om_lighting::WledProbe, LightingError> {
    WledClient::new().probe(&device.host, 11988)
}

#[test]
fn a_probe_reads_the_device_without_writing_to_it() {
    let device = Device::healthy(CFG);
    let found = probe(&device).unwrap();
    assert_eq!(
        found.info,
        WledInfo {
            name: "Booth".into(),
            version: "0.15.0".into(),
            led_count: 144,
            live: true,
            live_mode: "DDP".into(),
            live_source: "10.0.0.2".into(),
            mac: "aabbccddeeff".into(),
            udp_port: 21325,
        }
    );
    assert_eq!(
        found.state,
        WledState {
            on: true,
            brightness: 128,
            live: false
        }
    );
    assert!(found.audio_reactive_supported && found.audio_reactive_ready);
    assert!(found.audio_reactive_known);
    let lines: Vec<String> = device.requests().into_iter().map(|r| r.line).collect();
    assert_eq!(
        lines,
        [
            "GET /json/info HTTP/1.1",
            "GET /json/state HTTP/1.1",
            "GET /json/cfg HTTP/1.1"
        ]
    );
}

#[test]
fn audio_sync_is_ready_only_when_enabled_receiving_and_on_the_asked_port() {
    for (cfg, ready) in [
        (CFG.to_string(), true),
        (CFG.replace("true", "false"), false),
        (CFG.replace(r#""mode":2"#, r#""mode":1"#), false),
        (CFG.replace("11988", "12000"), false),
        (CFG.replace(r#""port":11988,"#, ""), true),
    ] {
        let found = probe(&Device::healthy(&cfg)).unwrap();
        assert!(found.audio_reactive_supported, "{cfg}");
        assert_eq!(found.audio_reactive_ready, ready, "{cfg}");
        assert!(found.audio_reactive_known, "{cfg}");
    }
}

#[test]
fn a_device_without_the_usermod_is_neither_supported_nor_ready() {
    let device = Device::start(vec![
        ("/json/info", 200, "{}".into()),
        ("/json/state", 200, r#"{"bri":999,"on":"yes"}"#.into()),
        ("/json/cfg", 200, r#"{"um":{}}"#.into()),
    ]);
    let found = probe(&device).unwrap();
    assert_eq!(found.info, WledInfo::default());
    assert_eq!(found.state.brightness, 255);
    assert!(!found.state.on);
    assert!(!found.audio_reactive_supported && !found.audio_reactive_ready);
    assert!(found.audio_reactive_known);
}

fn probe_with_config(status: u16, body: &str) -> om_lighting::WledProbe {
    let device = Device::start(vec![
        ("/json/info", 200, INFO.into()),
        ("/json/state", 200, STATE.into()),
        ("/json/cfg", status, body.into()),
    ]);
    probe(&device).unwrap()
}

#[test]
fn a_pin_locked_config_is_a_settled_answer() {
    let found = probe_with_config(401, r#"{"error":1}"#);
    assert!(found.audio_reactive_supported);
    assert!(found.audio_reactive_known && !found.audio_reactive_ready);
}

#[test]
fn an_unreadable_config_still_probes_but_leaves_readiness_unknown() {
    let huge = "x".repeat(256 * 1024 + 1);
    for (status, body) in [
        (0, ""),
        (404, ""),
        (500, ""),
        (200, "<html>"),
        (200, "[1]"),
        (200, huge.as_str()),
    ] {
        let found = probe_with_config(status, body);
        assert!(found.audio_reactive_supported, "{status}");
        assert!(!found.audio_reactive_known, "{status}");
        assert!(!found.audio_reactive_ready, "{status}");
    }
}

#[test]
fn bad_replies_are_told_apart() {
    let info_only = |status, body: &str| Device::start(vec![("/json/info", status, body.into())]);
    let huge = format!(r#"{{"name":"{}"}}"#, "x".repeat(64 * 1024));
    for body in ["<html>", "[1]", huge.as_str()] {
        assert!(matches!(
            probe(&info_only(200, body)),
            Err(LightingError::Reply(_))
        ));
    }
    for status in [302, 404, 500] {
        match probe(&info_only(status, "{}")) {
            Err(LightingError::Rejected(why)) => assert!(why.contains(&status.to_string())),
            other => panic!("{status}: {other:?}"),
        }
    }
    let state_too_big = Device::start(vec![
        ("/json/info", 200, INFO.into()),
        ("/json/state", 200, "x".repeat(16 * 1024 + 1)),
    ]);
    assert!(matches!(
        probe(&state_too_big),
        Err(LightingError::Reply(_))
    ));
}

#[test]
fn an_absent_device_is_a_request_error_and_a_bad_host_sends_nothing() {
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let client = WledClient::new();
    let gone = format!("127.0.0.1:{port}");
    assert!(matches!(
        client.probe(&gone, 11988),
        Err(LightingError::Request(_))
    ));
    assert!(matches!(
        client.setup_audio_sync(&gone, 11988),
        Err(LightingError::Request(_))
    ));
    assert!(matches!(
        client.probe("http://127.0.0.1", 11988),
        Err(LightingError::InvalidHost(_))
    ));
}

#[test]
fn setup_posts_exactly_the_audio_sync_settings() {
    let device = Device::start(vec![("/json/cfg", 200, r#"{"success":true}"#.into())]);
    WledClient::new()
        .setup_audio_sync(&device.host, 12000)
        .unwrap();
    let requests = device.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].line, "POST /json/cfg HTTP/1.1");
    assert!(requests[0]
        .headers
        .contains("content-type: application/json"));
    assert_eq!(
        requests[0].body,
        r#"{"um":{"AudioReactive":{"enabled":true,"sync":{"port":12000,"mode":2}}}}"#
    );
}

#[test]
fn a_refused_setup_says_why() {
    let setup = |status, body: &str| {
        let device = Device::start(vec![("/json/cfg", status, body.into())]);
        match WledClient::new().setup_audio_sync(&device.host, 11988) {
            Err(LightingError::Rejected(why)) => why,
            other => panic!("{status}: {other:?}"),
        }
    };
    assert!(setup(401, r#"{"error":1}"#).contains("PIN"));
    assert!(setup(500, "").contains("500"));
    assert!(setup(200, r#"{"success":false}"#).contains("did not save"));
}
