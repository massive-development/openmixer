//! The service against a loopback device: a hand-rolled HTTP server and UDP sockets.

use super::*;
use om_lighting::{DiscoveredDevice, LightingMode, LightingPattern, LightingTap};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, UdpSocket};
use std::sync::atomic::Ordering::Relaxed;
use std::time::Instant;

const WAIT: Duration = Duration::from_secs(10);
/// Long enough for a frame to take in a finished probe.
const SYNC_PERIOD_WAIT: Duration = Duration::from_millis(100);

/// What the fake device says, changeable while it serves.
#[derive(Default)]
struct Device {
    /// The AudioReactive receive port; `None` when the usermod is off.
    receives_on: Option<u16>,
    refuse_writes: bool,
    /// The device's name; "Booth" when unset.
    name: Option<&'static str>,
    /// The notifier port it reports; none when unset.
    udp_port: Option<u16>,
    /// Status and body served instead of the config.
    cfg_fault: Option<(&'static str, &'static str)>,
    /// Request line and body.
    requests: Vec<(String, String)>,
}

fn answer(device: &Device, request: &str) -> (&'static str, String) {
    if request.starts_with("GET /json/info") {
        let info = r#"{"name":"Booth","ver":"0.15.0","leds":{"count":24},"live":true,
            "lm":"DDP","lip":"127.0.0.1","mac":"aabbcc"}"#;
        let mut info = info.replace("Booth", device.name.unwrap_or("Booth"));
        if let Some(port) = device.udp_port {
            info = info.replacen('{', &format!(r#"{{"udpport":{port},"#), 1);
        }
        ("200 OK", info)
    } else if request.starts_with("GET /json/state") {
        ("200 OK", r#"{"on":true,"bri":128}"#.into())
    } else if request.starts_with("GET /json/cfg") {
        if let Some((status, body)) = device.cfg_fault {
            return (status, body.into());
        }
        let (enabled, port) = match device.receives_on {
            Some(port) => (true, port),
            None => (false, 11988),
        };
        let cfg = format!(
            r#"{{"um":{{"AudioReactive":{{"enabled":{enabled},"sync":{{"port":{port},"mode":2}}}}}}}}"#
        );
        ("200 OK", cfg)
    } else if device.refuse_writes {
        ("401 Unauthorized", "{}".into())
    } else {
        ("200 OK", r#"{"success":true}"#.into())
    }
}

/// Serves until the test process ends; returns the `host:port` to configure.
fn fake_wled(ip: &str, receives_on: Option<u16>) -> (String, Arc<Mutex<Device>>) {
    let listener = TcpListener::bind((ip, 0)).unwrap();
    let host = listener.local_addr().unwrap().to_string();
    let device = Arc::new(Mutex::new(Device {
        receives_on,
        ..Device::default()
    }));
    let shared = Arc::clone(&device);
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(&stream);
            let (mut first, mut length) = (String::new(), 0);
            reader.read_line(&mut first).unwrap();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let Some((name, value)) = line.trim().split_once(": ") else {
                    break;
                };
                if name.eq_ignore_ascii_case("content-length") {
                    length = value.parse().unwrap();
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let (status, reply) = {
                let mut device = shared.lock_unpoisoned();
                let answer = answer(&device, &first);
                let body = String::from_utf8(body).unwrap();
                device.requests.push((first.trim().to_owned(), body));
                answer
            };
            let response = format!(
                "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{reply}",
                reply.len()
            );
            let _ = stream.write_all(response.as_bytes());
        }
    });
    (host, device)
}

/// A port nothing listens on, so a probe is refused at once.
fn dead_host() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().to_string()
}

fn receiver() -> (UdpSocket, u16) {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    socket.set_read_timeout(Some(WAIT)).unwrap();
    let port = socket.local_addr().unwrap().port();
    (socket, port)
}

fn receive(socket: &UdpSocket) -> Vec<u8> {
    let mut buffer = [0; 2048];
    let (length, _) = socket.recv_from(&mut buffer).expect("no packet arrived");
    buffer[..length].to_vec()
}

/// Everything already queued, once the sender has stopped.
fn queued(socket: &UdpSocket) -> Vec<Vec<u8>> {
    socket.set_nonblocking(true).unwrap();
    let mut packets = Vec::new();
    let mut buffer = [0; 2048];
    while let Ok((length, _)) = socket.recv_from(&mut buffer) {
        packets.push(buffer[..length].to_vec());
    }
    socket.set_nonblocking(false).unwrap();
    packets
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + WAIT;
    while !done() {
        assert!(Instant::now() < deadline, "never: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Manual levels 254, 127, 0, ... in one colour, drawn one LED per band.
fn manual(host: &str, udp_port: u16) -> LightingPrefs {
    let mut band_levels = [0; BAND_COUNT];
    (band_levels[0], band_levels[1]) = (254, 127);
    LightingPrefs {
        host: host.to_owned(),
        ddp_port: udp_port,
        sync_port: udp_port,
        mode: LightingMode::Pixels,
        pattern: LightingPattern::Spectrum,
        led_count: 16,
        brightness: 255,
        gamma: 1.0,
        sync_multicast: false,
        manual_spectrum: true,
        band_levels,
        band_colors: [[200, 100, 50]; BAND_COUNT],
        ..LightingPrefs::default()
    }
}

struct Rig {
    tap: LightingTap,
    feed: LightingFeed,
    service: Arc<LightingService>,
}

fn rig(prefs: &LightingPrefs) -> Rig {
    let (tap, feed) = LightingTap::channel();
    let service = LightingService::new(feed.clone(), prefs);
    Rig { tap, feed, service }
}

impl Rig {
    fn on(&self) {
        self.service.set_enabled(true);
        assert!(self.service.wait_settled(WAIT));
    }

    fn off(&self) {
        self.service.set_enabled(false);
        assert!(self.service.wait_settled(WAIT));
        assert!(!self.feed.is_enabled());
        let status = self.service.status();
        assert_eq!(
            (status.phase, status.effective_mode),
            (LightingPhase::Stopped, EffectiveLightingMode::Off)
        );
        assert_eq!((status.band_levels, status.level), ([0; BAND_COUNT], 0));
    }
}

/// The RGB bytes of a single DDP datagram, header checked.
fn pixels_of(packet: &[u8]) -> &[u8] {
    assert_eq!(packet[0], 0x41, "version 1 with PUSH");
    assert!((1..=15).contains(&packet[1]), "sequence {}", packet[1]);
    assert_eq!(packet[2..4], [0x0B, 0x01]);
    assert_eq!(packet[4..8], 0u32.to_be_bytes());
    let length = u16::from_be_bytes([packet[8], packet[9]]);
    assert_eq!(usize::from(length), packet.len() - 10);
    &packet[10..]
}

fn drawn(first: [u8; 3], second: [u8; 3], leds: usize) -> Vec<u8> {
    let mut pixels = vec![0; leds * 3];
    pixels[..3].copy_from_slice(&first);
    pixels[3..6].copy_from_slice(&second);
    pixels
}

#[test]
fn nothing_runs_until_the_output_is_on() {
    let (host, device) = fake_wled("127.0.0.1", None);
    let (socket, port) = receiver();
    let rig = rig(&manual(&host, port));
    rig.service.start_if_enabled();
    rig.service.set_prefs(&manual(&host, port));
    assert!(rig.service.wait_settled(WAIT));
    assert!(!rig.service.is_enabled() && !rig.feed.is_enabled());
    assert_eq!(rig.service.status(), LightingStatus::default());
    assert!(queued(&socket).is_empty());
    assert!(device.lock_unpoisoned().requests.is_empty());
    rig.service.shutdown();
    rig.service.shutdown();
}

#[test]
fn a_changed_enabled_setting_starts_and_stops() {
    let (socket, port) = receiver();
    let off = manual(&dead_host(), port);
    let on = LightingPrefs {
        enabled: true,
        ..off.clone()
    };
    let rig = rig(&off);
    rig.service.set_prefs(&on);
    assert!(rig.service.wait_settled(WAIT));
    pixels_of(&receive(&socket));
    rig.service.set_prefs(&off);
    assert!(rig.service.wait_settled(WAIT));
    assert!(!rig.service.is_enabled() && !rig.feed.is_enabled());

    let started = self::rig(&on);
    started.service.start_if_enabled();
    assert!(started.service.wait_settled(WAIT));
    pixels_of(&receive(&socket));
    started.service.shutdown();
    assert!(!started.feed.is_enabled());
}

#[test]
fn pixels_show_the_manual_spectrum_and_follow_edits() {
    let (host, device) = fake_wled("127.0.0.1", None);
    let (socket, port) = receiver();
    let mut prefs = manual(&host, port);
    let rig = rig(&prefs);
    rig.on();
    assert_eq!(
        pixels_of(&receive(&socket)),
        drawn([200, 100, 50], [100, 50, 25], 16)
    );
    until("a sent frame", || rig.service.status().frames_sent > 0);
    until("the probe", || rig.service.status().reachable);
    let status = rig.service.status();
    assert_eq!(status.phase, LightingPhase::Streaming);
    assert_eq!(status.effective_mode, EffectiveLightingMode::Pixels);
    assert_eq!((status.band_levels, status.level), (prefs.band_levels, 254));
    assert_eq!(status.last_error, None);

    prefs.band_levels[0] = 0;
    prefs.band_colors = [[0, 0, 254]; BAND_COUNT];
    rig.service.set_prefs(&prefs);
    let edited = drawn([0, 0, 0], [0, 0, 127], 16);
    until("the edit", || pixels_of(&receive(&socket)) == edited);

    rig.off();
    let requests = &device.lock_unpoisoned().requests;
    assert!(requests.iter().all(|(line, _)| line.starts_with("GET ")));
}

#[test]
fn leaving_pixel_mode_ends_realtime_on_the_notifier_port() {
    let (notifier, notifier_port) = receiver();
    let (data, port) = receiver();
    let prefs = manual(&dead_host(), port);
    assert_eq!(rig(&prefs).service.shared.notifier_port, 21324);
    let (tap, feed) = LightingTap::channel();
    let service = LightingService::with_notifier_port(feed.clone(), &prefs, notifier_port);
    let rig = Rig { tap, feed, service };
    rig.on();
    pixels_of(&receive(&data));
    assert!(queued(&notifier).is_empty(), "only on leaving");
    rig.off();
    assert_eq!(receive(&notifier), [0x02, 0x00]);
}

#[test]
fn wled_effects_get_sound_sync_and_then_silence() {
    let (socket, port) = receiver();
    let (host, _device) = fake_wled("127.0.0.1", Some(port));
    let mut prefs = manual(&host, port);
    prefs.mode = LightingMode::WledEffects;
    let rig = rig(&prefs);
    rig.on();
    let first = receive(&socket);
    let second = receive(&socket);
    assert_eq!(first.len(), 44);
    assert_eq!(&first[..6], b"00002\0");
    assert_eq!(first[8..12], 254f32.to_le_bytes());
    assert_eq!(first[16], 0, "no peak in a manual frame");
    assert_eq!(second[17], first[17].wrapping_add(1));
    assert_eq!(first[18..34], prefs.band_levels);
    let status = rig.service.status();
    assert_eq!(status.effective_mode, EffectiveLightingMode::WledEffects);

    rig.off();
    let packets = queued(&socket);
    let silent = |p: &&Vec<u8>| p[8..16] == [0; 8] && p[18..34] == [0; 16];
    assert_eq!(packets.iter().rev().take_while(silent).count(), 8);
    std::thread::sleep(Duration::from_millis(60));
    assert!(queued(&socket).is_empty(), "the worker is gone");
}

#[test]
fn auto_uses_wled_effects_when_the_device_is_ready() {
    let (socket, port) = receiver();
    let (host, device) = fake_wled("127.0.0.1", Some(port));
    let mut prefs = manual(&host, port);
    prefs.mode = LightingMode::Auto;
    let rig = rig(&prefs);
    rig.on();
    assert_eq!(receive(&socket).len(), 44, "no pixels before the probe");
    until("a sent frame", || rig.service.status().frames_sent > 0);
    let status = rig.service.status();
    assert_eq!(status.effective_mode, EffectiveLightingMode::WledEffects);
    assert!(status.reachable && status.audio_sync_ready && status.live);
    assert_eq!(
        (status.device_name.as_str(), status.firmware.as_str()),
        ("Booth", "0.15.0")
    );
    assert_eq!(status.device_leds, 24);
    assert_eq!(
        (status.live_mode.as_str(), status.live_source.as_str()),
        ("DDP", "127.0.0.1")
    );
    rig.off();
    let requests = &device.lock_unpoisoned().requests;
    assert!(requests.iter().all(|(line, _)| line.starts_with("GET ")));
}

#[test]
fn auto_draws_the_devices_leds_when_it_is_not_ready() {
    let (host, _device) = fake_wled("127.0.0.1", None);
    let (socket, port) = receiver();
    let mut prefs = manual(&host, port);
    (prefs.mode, prefs.led_count) = (LightingMode::Auto, 0);
    let rig = rig(&prefs);
    rig.on();
    assert_eq!(pixels_of(&receive(&socket)).len(), 24 * 3);
    until("a sent frame", || rig.service.status().frames_sent > 0);
    let status = rig.service.status();
    assert_eq!(status.effective_mode, EffectiveLightingMode::Pixels);
    assert!(status.reachable && !status.audio_sync_ready);

    // A fixed mode, set while running, overrides the choice.
    prefs.mode = LightingMode::WledEffects;
    rig.service.set_prefs(&prefs);
    until("sound sync", || receive(&socket).starts_with(b"00002\0"));
    rig.off();
}

#[test]
fn an_unreachable_device_is_reported_and_still_streamed_to() {
    let (socket, port) = receiver();
    let mut prefs = manual(&dead_host(), port);
    (prefs.mode, prefs.led_count) = (LightingMode::Auto, 0);
    let rig = rig(&prefs);
    rig.on();
    let default_leds = usize::from(om_lighting::DEFAULT_LED_COUNT);
    assert_eq!(pixels_of(&receive(&socket)).len(), default_leds * 3);
    until("a sent frame", || rig.service.status().frames_sent > 0);
    let status = rig.service.status();
    assert_eq!(status.phase, LightingPhase::Streaming);
    assert!(!status.reachable);
    assert!(status.last_error.is_some());
    rig.off();
}

#[test]
fn a_missing_host_fails_until_one_is_set() {
    let (socket, port) = receiver();
    let rig = rig(&manual("", port));
    rig.on();
    until("the failure", || {
        rig.service.status().phase == LightingPhase::Failed
    });
    assert!(rig.service.status().last_error.unwrap().contains("host"));
    assert!(queued(&socket).is_empty());
    assert!(rig.service.setup_audio_sync().unwrap_err().contains("host"));

    rig.service.set_prefs(&LightingPrefs {
        enabled: false,
        ..manual(&dead_host(), port)
    });
    pixels_of(&receive(&socket));
    rig.off();
}

#[test]
fn audio_sync_is_set_up_only_on_request() {
    let (host, device) = fake_wled("127.0.0.1", Some(11988));
    let prefs = LightingPrefs {
        host,
        ..LightingPrefs::default()
    };
    let rig = rig(&prefs);
    let status = rig.service.setup_audio_sync().unwrap();
    assert!(status.reachable && status.audio_sync_ready, "{status:?}");
    assert_eq!(status.device_name, "Booth");
    assert_eq!(status.phase, LightingPhase::Stopped);
    assert_eq!(status.setup, LightingSetupState::Succeeded);
    {
        let mut device = device.lock_unpoisoned();
        let (line, body) = device.requests[0].clone();
        assert!(line.starts_with("POST /json/cfg "), "{line}");
        assert_eq!(
            body,
            r#"{"um":{"AudioReactive":{"enabled":true,"sync":{"port":11988,"mode":2}}}}"#
        );
        device.refuse_writes = true;
    }
    assert!(rig.service.setup_audio_sync().unwrap_err().contains("401"));
    assert_eq!(rig.service.status().setup, LightingSetupState::Failed);

    rig.service.set_prefs(&LightingPrefs {
        host: dead_host(),
        ..prefs
    });
    assert!(rig.service.setup_audio_sync().is_err());
}

fn at(host: &str) -> LightingPrefs {
    LightingPrefs {
        host: host.to_owned(),
        ..LightingPrefs::default()
    }
}

/// Every setup thread holds the shared state until it has reported.
fn setup_done(rig: &Rig) {
    until("the setup thread", || {
        Arc::strong_count(&rig.service.shared) == 1
    });
}

fn setup_state(rig: &Rig) -> LightingSetupState {
    rig.service.status().setup
}

/// Has the running worker look at the device again without waiting out the interval.
fn probe_again(rig: &Rig) {
    rig.service.shared.refresh.fetch_add(1, Relaxed);
}

/// Waits until a probe that saw `name` has been acted on.
fn seen(rig: &Rig, device: &Mutex<Device>, name: &'static str) {
    device.lock_unpoisoned().name = Some(name);
    probe_again(rig);
    until("the probe", || rig.service.status().device_name == name);
    let frames = rig.service.status().frames_sent;
    until("more frames", || {
        rig.service.status().frames_sent > frames + 2
    });
}

#[test]
fn a_started_setup_returns_at_once_and_reports_later() {
    let (host, device) = fake_wled("127.0.0.1", Some(11988));
    let rig = rig(&at(&host));
    {
        // The fake device cannot answer while this is held.
        let _silent = device.lock_unpoisoned();
        rig.service.start_setup_audio_sync().unwrap();
        let waiting = LightingStatus {
            setup: LightingSetupState::Running,
            ..LightingStatus::default()
        };
        assert_eq!(rig.service.status(), waiting);
    }
    setup_done(&rig);
    let status = rig.service.status();
    assert!(status.reachable && status.audio_sync_ready, "{status:?}");
    assert_eq!(status.device_name, "Booth");
    assert_eq!(status.setup, LightingSetupState::Succeeded);
    assert_eq!(
        (status.phase, status.last_error),
        (LightingPhase::Stopped, None)
    );
    assert!(device.lock_unpoisoned().requests[0]
        .0
        .starts_with("POST /json/cfg "));
}

#[test]
fn a_started_setup_that_fails_is_shown_while_frames_keep_flowing() {
    let (host, device) = fake_wled("127.0.0.1", None);
    let (_socket, port) = receiver();
    let prefs = manual(&host, port);
    let rig = rig(&prefs);
    rig.on();
    until("a sent frame", || rig.service.status().frames_sent > 0);
    device.lock_unpoisoned().refuse_writes = true;
    rig.service.start_setup_audio_sync().unwrap();
    until("the refusal", || {
        setup_state(&rig) == LightingSetupState::Failed
    });
    seen(&rig, &device, "Still not listening");
    let status = rig.service.status();
    assert_eq!(status.setup, LightingSetupState::Failed);
    assert!(status.last_error.unwrap().contains("401"));
    assert_eq!(status.phase, LightingPhase::Streaming);
    assert_eq!(status.band_levels, prefs.band_levels);

    device.lock_unpoisoned().refuse_writes = false;
    rig.service.start_setup_audio_sync().unwrap();
    until("success", || {
        setup_state(&rig) == LightingSetupState::Succeeded
    });
    assert_eq!(rig.service.status().last_error, None);
    rig.off();

    rig.service.set_prefs(&at(&dead_host()));
    rig.service.start_setup_audio_sync().unwrap();
    until("the closed port", || {
        setup_state(&rig) == LightingSetupState::Failed
    });
    assert!(rig.service.status().last_error.is_some());
}

#[test]
fn a_device_set_up_by_hand_clears_an_old_failure() {
    let (host, device) = fake_wled("127.0.0.1", None);
    let (_socket, port) = receiver();
    let rig = rig(&manual(&host, port));
    rig.on();
    until("the probe", || rig.service.status().reachable);
    device.lock_unpoisoned().refuse_writes = true;
    assert!(rig.service.setup_audio_sync().is_err());
    assert_eq!(setup_state(&rig), LightingSetupState::Failed);

    device.lock_unpoisoned().receives_on = Some(port);
    probe_again(&rig);
    until("the failure to clear", || {
        setup_state(&rig) == LightingSetupState::Idle
    });
    let status = rig.service.status();
    assert!(status.audio_sync_ready);
    assert_eq!(status.last_error, None);

    device.lock_unpoisoned().refuse_writes = false;
    rig.service.setup_audio_sync().unwrap();
    seen(&rig, &device, "Ready");
    assert_eq!(setup_state(&rig), LightingSetupState::Succeeded);
    rig.off();
}

#[test]
fn an_unreadable_config_keeps_the_last_answer_on_audio_sync() {
    let (_socket, port) = receiver();
    let (host, device) = fake_wled("127.0.0.1", Some(port));
    let mut prefs = manual(&host, port);
    prefs.mode = LightingMode::Auto;
    let rig = rig(&prefs);
    rig.on();
    until("sound sync", || {
        rig.service.status().effective_mode == EffectiveLightingMode::WledEffects
    });

    for (name, status, body) in [
        ("Garbled", "200 OK", "not json"),
        ("Broken", "500 Internal Server Error", "{}"),
        ("Gone", "404 Not Found", "{}"),
    ] {
        device.lock_unpoisoned().cfg_fault = Some((status, body));
        seen(&rig, &device, name);
        let status = rig.service.status();
        assert_eq!(
            status.effective_mode,
            EffectiveLightingMode::WledEffects,
            "{name}"
        );
        assert!(status.audio_sync_ready && status.reachable, "{name}");
    }

    // A PIN lock is an answer: the device cannot be shown to listen.
    device.lock_unpoisoned().cfg_fault = Some(("401 Unauthorized", "{}"));
    seen(&rig, &device, "Locked");
    let status = rig.service.status();
    assert_eq!(status.effective_mode, EffectiveLightingMode::Pixels);
    assert!(!status.audio_sync_ready);
    rig.off();
}

#[test]
fn a_config_never_read_means_pixels() {
    let (_socket, port) = receiver();
    let (host, device) = fake_wled("127.0.0.1", Some(port));
    device.lock_unpoisoned().cfg_fault = Some(("500 Internal Server Error", "{}"));
    let mut prefs = manual(&host, port);
    prefs.mode = LightingMode::Auto;
    let rig = rig(&prefs);
    rig.on();
    until("a sent frame", || rig.service.status().frames_sent > 0);
    let status = rig.service.status();
    assert_eq!(status.effective_mode, EffectiveLightingMode::Pixels);
    assert!(status.reachable && !status.audio_sync_ready);
    rig.off();
}

#[test]
fn a_new_host_or_port_forgets_what_was_said_about_the_old_one() {
    let (host, device) = fake_wled("127.0.0.1", Some(11988));
    let prefs = at(&host);
    let rig = rig(&prefs);
    rig.service.setup_audio_sync().unwrap();
    device.lock_unpoisoned().refuse_writes = true;
    assert!(rig.service.setup_audio_sync().is_err());

    let new_port = LightingPrefs {
        sync_port: 12000,
        ..prefs
    };
    rig.service.set_prefs(&new_port);
    let status = rig.service.status();
    assert_eq!(
        (status.setup, status.last_error),
        (LightingSetupState::Idle, None)
    );
    assert_eq!(status.device_name, "Booth", "the same device");

    assert!(rig.service.setup_audio_sync().is_err());
    rig.service.set_prefs(&at("wled.invalid"));
    assert_eq!(rig.service.status(), LightingStatus::default());
}

#[test]
fn a_new_host_while_streaming_drops_the_old_devices_details() {
    let (host, _device) = fake_wled("127.0.0.1", None);
    let (_socket, port) = receiver();
    let rig = rig(&manual(&host, port));
    rig.on();
    until("the device", || {
        let status = rig.service.status();
        status.reachable && status.frames_sent > 20
    });
    let before = rig.service.status().frames_sent;
    rig.service.set_prefs(&LightingPrefs {
        enabled: false,
        ..manual(&dead_host(), port)
    });
    let status = rig.service.status();
    assert_eq!((status.device_name.as_str(), status.device_leds), ("", 0));
    assert_eq!((status.firmware.as_str(), status.reachable), ("", false));
    assert_eq!((status.live_mode.as_str(), status.live), ("", false));
    assert!(status.frames_sent < before, "counted afresh");
    until("streaming to the new host", || {
        let status = rig.service.status();
        status.phase == LightingPhase::Streaming && status.frames_sent > 0
    });
    rig.off();
}

#[test]
fn a_setup_for_a_host_since_changed_is_dropped() {
    let (host, device) = fake_wled("127.0.0.1", Some(11988));
    let rig = rig(&at(&host));
    {
        let mut silent = device.lock_unpoisoned();
        silent.refuse_writes = true;
        rig.service.start_setup_audio_sync().unwrap();
        rig.service.set_prefs(&at("wled.invalid"));
    }
    setup_done(&rig);
    assert_eq!(rig.service.status(), LightingStatus::default());
}

#[test]
fn a_setup_without_a_usable_host_is_refused_at_once() {
    for bad in ["", "  ", "http://wled", "wled:0"] {
        let rig = rig(&at(bad));
        assert!(rig.service.start_setup_audio_sync().is_err(), "{bad:?}");
        assert_eq!(Arc::strong_count(&rig.service.shared), 1, "no thread");
        assert_eq!(rig.service.status(), LightingStatus::default());
    }
}

#[test]
fn live_audio_lights_the_strip() {
    let (socket, port) = receiver();
    let mut prefs = manual(&dead_host(), port);
    prefs.manual_spectrum = false;
    let mut rig = rig(&prefs);
    rig.tap.prepare(48_000.0);
    rig.on();
    until("the tap", || rig.feed.is_enabled());
    let mut at = 0u32;
    let mut block = [0.0f32; 960];
    until("lit pixels and meters", || {
        for sample in &mut block {
            *sample = (at as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin();
            at += 1;
        }
        rig.tap.process(&block, &block);
        let lit = pixels_of(&receive(&socket)).iter().any(|&byte| byte > 0);
        let status = rig.service.status();
        lit && status.level > 0 && status.band_levels[5] > 0
    });
    rig.off();
    let mut left = Vec::new();
    rig.tap.process(&block, &block);
    rig.feed.drain_into(&mut left);
    assert!(left.is_empty());
}

#[test]
fn realtime_is_ended_on_the_port_the_device_reports() {
    let (notifier, notifier_port) = receiver();
    let (data, port) = receiver();
    let (host, device) = fake_wled("127.0.0.1", None);
    device.lock_unpoisoned().udp_port = Some(notifier_port);
    let rig = rig(&manual(&host, port));
    rig.on();
    until("the device is read", || rig.service.status().reachable);
    std::thread::sleep(SYNC_PERIOD_WAIT);
    pixels_of(&receive(&data));
    rig.off();
    assert_eq!(receive(&notifier), [0x02, 0x00]);
}

#[test]
fn ids_change_the_running_output_without_storing_anything() {
    use om_core::param_id::LightingParam;
    use om_core::{ParamId, ParamTarget};
    let (data, port) = receiver();
    let prefs = manual(&dead_host(), port);
    let rig = rig(&prefs);
    let set = |p, value| rig.service.set_param(&ParamId::Lighting(p), value);

    assert!(set(LightingParam::Enable, 1.0));
    assert!(rig.service.wait_settled(WAIT) && rig.service.is_enabled());
    assert!(set(LightingParam::Brightness, 0.0));
    until("dark pixels", || {
        pixels_of(&receive(&data)).iter().all(|&b| b == 0)
    });
    assert!(set(LightingParam::Brightness, 7.0), "clamped to full");
    until("full pixels", || pixels_of(&receive(&data))[0] == 200);
    assert!(set(LightingParam::Pattern, 2.0));
    until("pulse lights the last LED", || {
        pixels_of(&receive(&data))[45] != 0
    });
    assert_eq!(rig.service.shared.prefs.lock_unpoisoned().brightness, 255);
    assert_eq!(
        rig.service.shared.live_prefs().pattern,
        LightingPattern::Pulse
    );

    // A new stored value replaces the override; an untouched one does not.
    let mut edited = prefs.clone();
    edited.pattern = LightingPattern::VuMeter;
    rig.service.set_prefs(&edited);
    let live = rig.service.shared.live_prefs();
    assert_eq!(
        (live.pattern, live.brightness),
        (LightingPattern::VuMeter, 255)
    );
    assert!(set(LightingParam::Brightness, f64::NAN), "ignored");
    assert!(set(LightingParam::Enable, 0.0));
    assert!(rig.service.wait_settled(WAIT) && !rig.service.is_enabled());
}

#[test]
fn devices_are_searched_for_only_when_asked() {
    let (tap, feed) = LightingTap::channel();
    let service = LightingService::new(feed, &LightingPrefs::default());
    let found = DiscoveredDevice {
        name: "Booth".into(),
        host: "192.168.1.20".into(),
    };
    let (answer, wait) = mpsc::channel::<()>();
    let wait = Mutex::new(wait);
    let reply = vec![found.clone()];
    *service.shared.finder.lock_unpoisoned() = Arc::new(move || {
        wait.lock_unpoisoned().recv().map_err(|e| e.to_string())?;
        Ok(reply.clone())
    });
    assert_eq!(service.status().discovery.state, DiscoveryState::Idle);
    service.start_discovery();
    service.start_discovery();
    assert_eq!(service.status().discovery.state, DiscoveryState::Searching);
    answer.send(()).unwrap();
    until("the search ends", || {
        service.status().discovery.state == DiscoveryState::Done
    });
    assert_eq!(service.status().discovery.devices, [found]);
    assert!(!service.is_enabled(), "searching does not start the output");

    drop(answer);
    service.start_discovery();
    until("the failure shows", || {
        service.status().discovery.state == DiscoveryState::Failed
    });
    assert!(service.status().discovery.error.is_some());
    assert!(service.status().discovery.devices.is_empty());
    drop(tap);
}

#[test]
fn the_demo_streams_to_a_stand_in_on_this_machine() {
    let stored = LightingPrefs {
        host: "192.168.1.99".into(),
        ..LightingPrefs::default()
    };
    let rig = rig(&stored);
    let staged = rig.service.stage_demo(&stored).unwrap();
    assert!(staged.host.starts_with("127.0.0.1:"), "{}", staged.host);
    rig.service.set_prefs(&staged);
    rig.on();
    until("the stand-in is streamed to", || {
        let status = rig.service.status();
        status.phase == LightingPhase::Streaming && status.device_name == "Demo strip"
    });
    rig.service.start_discovery();
    until("the stand-in is found", || {
        !rig.service.status().discovery.devices.is_empty()
    });
    assert_eq!(rig.service.status().discovery.devices[0].host, staged.host);
    rig.off();
}
