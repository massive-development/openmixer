use super::*;
use crate::video_service::VideoService;
use om_core::{Namespace, ParameterRouter, ParameterTarget};
use om_engine::grid::FixedTempoGrid;
use om_engine::{AudioCallback, DjEngineAudio};
use om_library::TrackRecord;
use om_ui::preferences::VideoPrefs;
use om_video::VideoFrame;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};

const WAIT: Duration = Duration::from_secs(20);

struct Rig {
    service: Arc<ConnectorService>,
    router: ParameterRouter,
    engine: Arc<DjEngine>,
    tracks: Arc<DeckTracks>,
    saved: Arc<Mutex<Vec<String>>>,
    prefs: ConnectorPrefs,
    video: Arc<VideoService>,
    _audio: DjEngineAudio,
}

fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

fn prefs() -> ConnectorPrefs {
    ConnectorPrefs {
        port: free_port(),
        ..ConnectorPrefs::default()
    }
}

/// Video off until a test switches it on.
fn small_video() -> VideoPrefs {
    VideoPrefs {
        width: 160,
        height: 120,
        ..VideoPrefs::default()
    }
}

fn rig(prefs: ConnectorPrefs) -> Rig {
    let (engine, mut audio) = DjEngine::new(2);
    audio.prepare(48_000.0, 256);
    let engine = Arc::new(engine);
    let tracks = Arc::new(DeckTracks::default());
    let feed = engine.connector_audio();
    let video = VideoService::new(&engine, &small_video());
    let frames = Arc::clone(&video);
    let service = ConnectorService::new(
        feed,
        Arc::clone(&engine),
        tracks.lookup(),
        Arc::new(move || frames.frame_raw()),
        &prefs,
    );
    let saved = Arc::new(Mutex::new(Vec::new()));
    let store = Arc::clone(&saved);
    service.set_token_saver(Box::new(move |token| {
        store.lock_unpoisoned().push(token.to_owned());
        Ok(())
    }));
    let router = ParameterRouter::new();
    router.register_typed(Namespace::Connector, service.clone());
    Rig {
        service,
        router,
        engine,
        tracks,
        saved,
        prefs,
        video,
        _audio: audio,
    }
}

impl Rig {
    fn enable(&self, value: f64) {
        assert!(
            self.router.set_parameter("connector.enable", value),
            "routed"
        );
        assert!(self.service.wait_settled(WAIT), "never settled");
    }

    fn apply(&self, prefs: &ConnectorPrefs) {
        self.service.set_prefs(prefs);
        assert!(self.service.wait_settled(WAIT), "never settled");
    }
}

fn address(port: u16) -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], port))
}

fn refused(port: u16) -> bool {
    TcpStream::connect_timeout(&address(port), WAIT).is_err()
}

fn get(port: u16, target: &str, token: Option<&str>) -> (u16, String) {
    let (status, body) = get_bytes(port, target, token);
    (status, String::from_utf8(body).unwrap())
}

fn get_bytes(port: u16, target: &str, token: Option<&str>) -> (u16, Vec<u8>) {
    let mut stream = TcpStream::connect_timeout(&address(port), WAIT).unwrap();
    stream.set_read_timeout(Some(WAIT)).unwrap();
    let auth = token.map_or(String::new(), |t| format!("Authorization: Bearer {t}\r\n"));
    let request = format!("GET {target} HTTP/1.1\r\n{auth}\r\n");
    stream.write_all(request.as_bytes()).unwrap();
    let mut bytes = Vec::new();
    stream.read_to_end(&mut bytes).unwrap();
    let head = bytes.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let body = bytes.split_off(head + 4);
    let head = String::from_utf8(bytes).unwrap();
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    (status, body)
}

/// `/state` once the first snapshot has been taken.
fn state(port: u16, token: &str) -> String {
    let mut body = String::new();
    let ready = om_testing::wait::wait_until(WAIT, om_testing::wait::DEFAULT_POLL, || {
        let (status, text) = get(port, "/state", Some(token));
        body = text;
        status == 200
    });
    assert!(ready, "state never ready: {body}");
    body
}

#[test]
fn nothing_listens_before_it_is_enabled() {
    let rig = rig(prefs());
    rig.service.start_if_enabled();
    assert!(rig.service.wait_settled(WAIT));
    for value in [f64::NAN, -1.0, 0.0, 0.49] {
        rig.enable(value);
    }
    assert!(refused(rig.prefs.port));
    assert_eq!(rig.service.status(), None);
    assert_eq!(rig.service.token(), "", "no token before the first start");
    assert!(rig.saved.lock_unpoisoned().is_empty());
    assert!(!rig.service.set_param(&"record.start".parse().unwrap(), 1.0));
}

#[test]
fn enabling_serves_the_configured_port_with_a_saved_token_and_disabling_stops() {
    let rig = rig(prefs());
    rig.enable(1.0);
    let port = rig.prefs.port;
    assert_eq!(rig.service.status().unwrap().addr, address(port));
    assert_eq!(rig.service.last_error(), "");
    let token = rig.service.token();
    assert_eq!(*rig.saved.lock_unpoisoned(), std::slice::from_ref(&token));
    assert_eq!(get(port, "/healthz", None).0, 200);
    assert_eq!(get(port, "/state", None).0, 401);
    state(port, &token);

    // Enabling again is a no-op: no restart, no second token.
    rig.service.set_enabled(true);
    assert!(!rig.service.is_busy());
    assert_eq!(rig.saved.lock_unpoisoned().len(), 1);

    rig.enable(0.0);
    assert!(refused(port));
    assert_eq!(rig.service.status(), None);
    rig.enable(1.0);
    assert_eq!(rig.service.token(), token, "the token is kept");
    rig.service.shutdown();
    assert!(refused(port));
}

#[test]
fn state_carries_the_loaded_tracks_text_and_grid_tempo() {
    let rig = rig(prefs());
    let dir = om_testing::fs::TempDir::new("om_connector_service");
    let wav = dir.file("track.wav");
    om_testing::wav::write_float_wav(&wav, 2, 48_000, &[0.0; 9_600]);
    rig.engine.deck(0).load(&wav).unwrap();
    let mut record = TrackRecord {
        id: 5,
        title: "Song".into(),
        artist: "Artist".into(),
        key: "Am".into(),
        bpm: Some(100.0),
        ..TrackRecord::default()
    };
    rig.tracks.set(0, Some(&record));
    rig.enable(1.0);
    let body = state(rig.prefs.port, &rig.service.token());
    for part in [
        r#""title":"Song""#,
        r#""artist":"Artist""#,
        r#""bpm":100.0"#,
        r#""key":"Am""#,
    ] {
        assert!(body.contains(part), "{part}: {body}");
    }

    record.camelot = "8A".into();
    rig.tracks.set(0, Some(&record));
    let grid = FixedTempoGrid::new(128.0, 48_000.0, 0);
    rig.engine.set_grid(0, Some(Arc::new(grid)));
    let updated = om_testing::wait::wait_until(WAIT, om_testing::wait::DEFAULT_POLL, || {
        let body = state(rig.prefs.port, &rig.service.token());
        body.contains(r#""bpm":128.0"#) && body.contains(r#""key":"8A""#)
    });
    assert!(updated);
    // Five and a half beats into the grid, from the deck's own position.
    let grid = FixedTempoGrid::new(128.0, 48_000.0, -123_750);
    rig.engine.set_grid(0, Some(Arc::new(grid)));
    let placed = om_testing::wait::wait_until(WAIT, om_testing::wait::DEFAULT_POLL, || {
        state(rig.prefs.port, &rig.service.token()).contains(r#""beat":5.5,"bar":2,"beatInBar":2"#)
    });
    assert!(placed, "{}", state(rig.prefs.port, &rig.service.token()));
    rig.tracks.set(0, None);
    assert_eq!(rig.tracks.get(0), None);
    rig.service.shutdown();
}

#[test]
fn the_mixed_video_is_served_while_video_is_on() {
    let rig = rig(prefs());
    rig.enable(1.0);
    let (port, token) = (rig.prefs.port, rig.service.token());
    let picture = || get_bytes(port, "/video.png", Some(&token));
    assert_eq!(picture().0, 503);

    rig.video.set_enabled(true);
    rig.video.step();
    let mut image = Vec::new();
    let served = om_testing::wait::wait_until(WAIT, om_testing::wait::DEFAULT_POLL, || {
        let (status, body) = picture();
        image = body;
        status == 200
    });
    assert!(served);
    let frame = VideoFrame::from_png(&image).unwrap();
    assert_eq!(Some(&frame), rig.video.frame_raw().map(|f| f.0).as_ref());

    rig.video.set_enabled(false);
    let gone =
        om_testing::wait::wait_until(WAIT, om_testing::wait::DEFAULT_POLL, || picture().0 == 503);
    assert!(gone);
    rig.service.shutdown();
}

#[test]
fn settings_start_restart_and_stop_the_server() {
    let rig = rig(prefs());
    let mut edited = rig.prefs.clone();
    edited.enabled = true;
    rig.apply(&edited);
    let token = rig.service.token();
    assert_eq!(get(edited.port, "/healthz", None).0, 200);

    // A moved port restarts with the same token.
    let old_port = edited.port;
    edited.port = free_port();
    rig.apply(&edited);
    assert!(refused(old_port));
    state(edited.port, &token);

    // A rotated token shuts the old one out.
    edited.token = "rotated-token-0123456789".into();
    rig.apply(&edited);
    assert_eq!(get(edited.port, "/state", Some(&token)).0, 401);
    state(edited.port, &edited.token);

    edited.enabled = false;
    rig.apply(&edited);
    assert!(refused(edited.port));
}

#[test]
fn a_taken_port_is_reported_and_a_new_one_retries() {
    let blocker = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut taken = prefs();
    taken.enabled = true;
    taken.port = blocker.local_addr().unwrap().port();
    let rig = rig(taken.clone());
    rig.service.start_if_enabled();
    assert!(rig.service.wait_settled(WAIT));
    assert_eq!(rig.service.status(), None);
    assert!(rig.service.is_enabled());
    assert!(rig.service.last_error().starts_with("cannot listen"));

    taken.port = free_port();
    rig.apply(&taken);
    assert_eq!(get(taken.port, "/healthz", None).0, 200);
    assert_eq!(rig.service.last_error(), "");
    rig.service.shutdown();
}

#[test]
fn saving_preferences_keeps_the_generated_token() {
    let rig = rig(prefs());
    rig.enable(1.0);
    let mut stored = rig.prefs.clone();
    rig.service.keep_token(&mut stored);
    assert_eq!(stored.token, rig.service.token());
    stored.token = "chosen-token-0123456789".into();
    rig.service.keep_token(&mut stored);
    assert_eq!(stored.token, "chosen-token-0123456789");
    rig.service.shutdown();
}

#[test]
fn the_file_saver_changes_only_the_token_and_leaves_unreadable_files() {
    let dir = om_testing::fs::TempDir::new("om_connector_prefs");
    let path = dir.file("preferences.json");
    let stored = Preferences {
        theme: "kept".into(),
        ..Preferences::default()
    };
    stored.save(&path).unwrap();
    let save = file_token_saver(path.clone());
    save("saved-token-0123456789").unwrap();
    let read = Preferences::load(&path).unwrap();
    assert_eq!(read.theme, "kept");
    assert_eq!(read.connector.token, "saved-token-0123456789");

    let newer = r#"{"version":999}"#;
    std::fs::write(&path, newer).unwrap();
    assert!(save("saved-token-0123456789").is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), newer);
}
