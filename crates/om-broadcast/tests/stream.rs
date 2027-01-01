//! End to end over loopback: tap, ring, encoder, HTTP source client, then decode what arrived.

mod support;

use om_broadcast::{BroadcastConfig, BroadcastState, BroadcastSummary, Broadcaster};
use om_testing::level::rms;
use support::{decode, feed_tone, frequency, wait_state, Icecast, MockServer};

const OK: &str = "HTTP/1.0 200 OK\r\n\r\n";
const CONTINUE_OK: &str = "HTTP/1.0 100 Continue\r\n\r\nHTTP/1.0 200 OK\r\n\r\n";

fn assert_tone(pcm: &[f32]) {
    assert!(rms(pcm) > 0.25, "rms {}", rms(pcm));
    let (left, right) = (frequency(pcm, 0), frequency(pcm, 1));
    assert!((left - 440.0).abs() < 8.0, "left {left} Hz");
    assert!((right - 1000.0).abs() < 8.0, "right {right} Hz");
}

#[test]
fn streams_a_tone_with_basic_auth_after_100_continue() {
    let server = MockServer::start(CONTINUE_OK);
    let mut config = BroadcastConfig::new(&server.url, "/live");
    config.username = Some("dj".into());
    config.password = Some("hunter2".into());
    config.name = "Night Set".into();
    config.description = "Live from the booth".into();
    config.genre = "House".into();
    let (mut tap, control) = Broadcaster::create();
    tap.prepare(48_000.0);

    control.start(&config).unwrap();
    wait_state(&control, BroadcastState::Streaming);
    server.wait_for("the Ogg headers before any audio", |c| {
        c.body.windows(8).any(|w| w == b"OpusHead")
    });
    feed_tone(&mut tap, 48_000.0, 48_000);
    server.wait_for("audio while still live", |c| c.body.len() > 8_000);
    assert_eq!(control.status().bitrate_kbps, 128);

    let summary = control.stop();
    server.wait_for("the end of the stream", |c| c.closed);
    let captured = server.captured();

    let lines: Vec<&str> = captured.head.split("\r\n").collect();
    assert_eq!(lines[0], "PUT /live HTTP/1.1");
    let host = format!("Host: {}", server.url.trim_start_matches("http://"));
    for expected in [
        host.as_str(),
        "Authorization: Basic ZGo6aHVudGVyMg==",
        "Content-Type: audio/ogg",
        "Ice-Name: Night Set",
        "Ice-Description: Live from the booth",
        "Ice-Genre: House",
        "Ice-Public: 0",
        "User-Agent: OpenMixer",
    ] {
        assert!(lines.contains(&expected), "missing {expected}: {lines:?}");
    }
    assert!(!captured.head.contains("Transfer-Encoding"));

    assert!(captured.body.starts_with(b"OggS"), "raw Ogg body");
    assert_eq!(summary.error, None);
    assert_eq!(summary.frames, 48_000);
    assert_eq!(summary.dropped_frames, 0);
    assert_eq!(summary.bytes_sent, captured.body.len() as u64);
    assert_eq!(control.state(), BroadcastState::Idle);

    let (head, pcm) = decode(&captured.body);
    assert_eq!(head.channel_count, 2);
    assert_eq!(pcm.len() / 2, 48_000, "end trim keeps exactly the input");
    assert_tone(&pcm);
}

#[test]
fn resamples_44100_to_48000_after_a_direct_200() {
    let server = MockServer::start(OK);
    let (mut tap, control) = Broadcaster::create();
    tap.prepare(44_100.0);
    control
        .start(&BroadcastConfig::new(&server.url, "/m"))
        .unwrap();
    wait_state(&control, BroadcastState::Streaming);
    feed_tone(&mut tap, 44_100.0, 44_100);
    let summary = control.stop();
    server.wait_for("the end of the stream", |c| c.closed);
    let captured = server.captured();

    assert!(!captured.head.contains("Authorization"));
    assert_eq!(summary.frames, 44_100);
    let (head, pcm) = decode(&captured.body);
    assert_eq!(head.input_sample_rate, 44_100);
    assert_eq!(pcm.len() / 2, 48_000);
    assert_tone(&pcm);
}

#[test]
fn follows_a_device_rate_change_while_streaming() {
    let server = MockServer::start(OK);
    let (mut tap, control) = Broadcaster::create();
    tap.prepare(48_000.0);
    control
        .start(&BroadcastConfig::new(&server.url, "/m"))
        .unwrap();
    wait_state(&control, BroadcastState::Streaming);
    feed_tone(&mut tap, 48_000.0, 24_000);
    server.wait_for("the first half", |c| c.body.len() > 4_000);
    let drained = om_testing::wait::wait_until(support::TIMEOUT, std::time::Duration::ZERO, || {
        control.status().frames == 24_000
    });
    assert!(drained);
    tap.prepare(96_000.0);
    feed_tone(&mut tap, 96_000.0, 48_000);
    control.stop();
    server.wait_for("the end of the stream", |c| c.closed);

    let (_, pcm) = decode(&server.captured().body);
    assert_eq!(pcm.len() / 2, 48_000);
}

#[test]
fn start_and_stop_are_idempotent_and_restartable() {
    let (mut tap, control) = Broadcaster::create();
    tap.prepare(48_000.0);
    assert_eq!(control.stop(), BroadcastSummary::default());
    for _ in 0..2 {
        let server = MockServer::start(OK);
        let config = BroadcastConfig::new(&server.url, "/m");
        control.start(&config).unwrap();
        wait_state(&control, BroadcastState::Streaming);
        assert!(control.start(&config).is_err(), "second start");
        assert_eq!(control.state(), BroadcastState::Streaming);
        feed_tone(&mut tap, 48_000.0, 4_800);
        assert_eq!(control.stop().frames, 4_800);
        assert_eq!(control.stop(), BroadcastSummary::default());
        server.wait_for("the end of the stream", |c| c.closed);
        assert_eq!(decode(&server.captured().body).1.len() / 2, 4_800);
    }
}

#[test]
fn a_block_larger_than_the_ring_is_dropped_and_counted() {
    let server = MockServer::start(OK);
    let (mut tap, control) = Broadcaster::create();
    tap.prepare(48_000.0);
    control
        .start(&BroadcastConfig::new(&server.url, "/m"))
        .unwrap();
    wait_state(&control, BroadcastState::Streaming);
    let silence = vec![0.0; 200_000];
    tap.process(&silence, &silence);
    assert_eq!(control.status().dropped_frames, 8_000);
    assert_eq!(control.stop().dropped_frames, 8_000);
}

#[test]
fn stop_interrupts_a_server_that_never_answers() {
    let server = MockServer::start("");
    let (mut tap, control) = Broadcaster::create();
    tap.prepare(48_000.0);
    control
        .start(&BroadcastConfig::new(&server.url, "/m"))
        .unwrap();
    server.wait_for("the request", |c| !c.head.is_empty());
    assert_eq!(control.state(), BroadcastState::Connecting);
    let started = std::time::Instant::now();
    let summary = control.stop();
    assert!(started.elapsed() < std::time::Duration::from_secs(3));
    assert_eq!(summary.error, None);
    assert_eq!(control.state(), BroadcastState::Idle);
}

#[test]
fn goes_live_with_every_kind_of_source_handshake() {
    for version in [Icecast::V244, Icecast::V250, Icecast::IgnoresExpect] {
        let server = MockServer::icecast(version);
        let config = BroadcastConfig::new(&server.url, "/live");
        let (mut tap, control) = Broadcaster::create();
        tap.prepare(48_000.0);

        control.start(&config).unwrap();
        wait_state(&control, BroadcastState::Streaming);
        feed_tone(&mut tap, 48_000.0, 48_000);
        server.wait_for("audio", |c| c.body.len() > 8_000);
        let summary = control.stop();
        server.wait_for("the end of the stream", |c| c.closed);

        assert_eq!(summary.error, None, "{version:?}");
        assert_eq!(summary.frames, 48_000, "{version:?}");
        assert_tone(&decode(&server.captured().body).1);
    }
}

#[test]
fn a_mixer_that_delivers_nothing_is_reported_and_covered_with_silence() {
    let server = MockServer::start(OK);
    let config = BroadcastConfig::new(&server.url, "/live");
    let (mut tap, control) = Broadcaster::create();
    tap.prepare(48_000.0);
    control.start(&config).unwrap();
    wait_state(&control, BroadcastState::Streaming);
    server.wait_for("the Ogg headers", |c| {
        c.body.windows(8).any(|w| w == b"OpusTags")
    });
    let headers = server.captured().body.len();
    assert!(!control.status().no_audio);

    server.wait_for("silence", |c| c.body.len() > headers + 500);
    assert!(control.status().no_audio);
    assert_eq!(control.status().state, BroadcastState::Streaming);
    assert_eq!(
        control.status().frames,
        0,
        "silence is not the mixer's audio"
    );

    feed_tone(&mut tap, 48_000.0, 4_800);
    let back =
        om_testing::wait::wait_until(support::TIMEOUT, om_testing::wait::DEFAULT_POLL, || {
            !control.status().no_audio
        });
    assert!(back, "still reported silent once audio returned");
    control.stop();
}
