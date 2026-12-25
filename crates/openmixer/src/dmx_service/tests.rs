use super::*;
use om_core::{ChannelSnapshot, DeckSnapshot, MixerSnapshot};
use om_lighting::dmx::{Fixture, FixtureProfile};
use std::time::Instant;

fn node() -> (UdpSocket, String) {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let host = socket.local_addr().unwrap().to_string();
    (socket, host)
}

fn receive(socket: &UdpSocket) -> Vec<u8> {
    let mut buffer = [0; 700];
    let length = socket.recv(&mut buffer).unwrap();
    buffer[..length].to_vec()
}

fn prefs(protocol: DmxProtocol, host: String) -> DmxPrefs {
    DmxPrefs {
        enabled: true,
        protocol,
        host,
        multicast: false,
        cid: "000102030405060708090a0b0c0d0e0f".into(),
        fixtures: vec![Fixture {
            universe: 3,
            profile: FixtureProfile::Dimmer,
            ..Fixture::default()
        }],
        ..DmxPrefs::default()
    }
}

#[test]
fn art_net_frames_reach_the_node_and_end_dark() {
    let (socket, host) = node();
    let (engine, _audio) = DjEngine::new(2);
    let service = DmxService::new(Arc::new(engine), &prefs(DmxProtocol::ArtNet, host));
    assert!(!service.is_enabled());
    service.start_if_enabled();
    let packet = receive(&socket);
    assert_eq!(&packet[..8], b"Art-Net\0");
    assert_eq!(packet[14], 2, "universe 3 is port-address 2");
    assert_eq!(packet.len(), 530);
    service.shutdown();
    socket.set_nonblocking(true).unwrap();
    let mut buffer = [0; 700];
    let mut last = 0;
    while let Ok(length) = socket.recv(&mut buffer) {
        last = length;
    }
    assert_eq!(last, 530);
    assert!(buffer[18..530].iter().all(|&v| v == 0));
}

#[test]
fn sacn_unicast_terminates_its_stream() {
    let (socket, host) = node();
    let (engine, _audio) = DjEngine::new(2);
    let service = DmxService::new(Arc::new(engine), &prefs(DmxProtocol::Sacn, host));
    service.start_if_enabled();
    let packet = receive(&socket);
    assert_eq!(&packet[4..16], b"ASC-E1.17\0\0\0");
    assert_eq!(&packet[22..38], &(0..16).collect::<Vec<u8>>()[..]);
    assert_eq!(packet[112], 0);
    service.shutdown();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut terminated = 0;
    while terminated < GOODBYES {
        assert!(Instant::now() < deadline);
        terminated += usize::from(receive(&socket)[112] == 0x40);
    }
}

#[test]
fn a_new_priority_keeps_the_stream() {
    let (socket, host) = node();
    let (engine, _audio) = DjEngine::new(2);
    let mut settings = prefs(DmxProtocol::Sacn, host);
    let service = DmxService::new(Arc::new(engine), &settings);
    service.start_if_enabled();
    assert_eq!(receive(&socket)[108], 100);
    settings.priority = 150;
    service.set_prefs(&settings);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        assert!(Instant::now() < deadline);
        let packet = receive(&socket);
        assert_eq!(packet[112], 0, "not terminated");
        if packet[108] == 150 {
            break;
        }
    }
    service.shutdown();
}

#[test]
fn only_audible_decks_colour_the_show() {
    let channel = |fader, assign| ChannelSnapshot {
        fader,
        assign,
        ..ChannelSnapshot::default()
    };
    let deck = DeckSnapshot {
        loaded: true,
        playing: true,
        ..DeckSnapshot::default()
    };
    let (engine, _audio) = DjEngine::new(2);
    let mut snapshot = engine.snapshot();
    snapshot.decks = vec![deck, deck];
    snapshot.mixer = MixerSnapshot {
        channels: vec![
            channel(1.0, XfaderAssign::Left),
            channel(1.0, XfaderAssign::Right),
        ],
        crossfader: 0.0,
        ..MixerSnapshot::default()
    };
    let weights = deck_weights(&snapshot);
    assert_eq!(weights, [1.0, 0.0]);
    let colors = [[10, 20, 30], [200, 0, 0], [0; 3], [0; 3]];
    assert_eq!(mix_colors(&colors, &weights), [10, 20, 30]);
    assert_eq!(mix_colors(&colors, &[1.0, 1.0]), [105, 10, 15]);
    assert_eq!(mix_colors(&colors, &[]), [255; 3]);
}

#[test]
fn a_host_may_carry_its_own_port() {
    assert_eq!(split_port("node", 1), Ok(("node".into(), 1)));
    assert_eq!(split_port("10.0.0.1:9", 1), Ok(("10.0.0.1".into(), 9)));
    assert_eq!(split_port("[::1]:9", 1), Ok(("::1".into(), 9)));
}
