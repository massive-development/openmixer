//! Live broadcast in the app: the `broadcast.*` target and the settings the Broadcast page edits.
//!
//! The broadcaster itself lives in the engine (`om_broadcast`, tapped from the master output); it
//! owns a sender thread and the socket, so the app composition holds the settings and turns
//! `broadcast.start | stop | toggle` into calls on it. A value of 0.5 or more triggers. The password
//! never reaches a log or an error message. The sender reconnects by itself; this only tells it
//! what is playing.

mod now_playing;

use crate::connector_service::TrackLookup;
use om_broadcast::{BroadcastConfig, BroadcastControl, BroadcastError, BroadcastState, TrackTags};
use om_core::param_id::BroadcastParam;
use om_core::sync::LockExt;
use om_core::{EngineSnapshot, ParamId, ParamTarget};
use om_ui::preferences::BroadcastPrefs;
use om_ui::settings::BroadcastHost;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

const NOT_SET_UP: &str = "no broadcast server is set in Settings";

/// The `broadcast.*` target plus the live settings.
pub struct BroadcastService {
    control: Arc<BroadcastControl>,
    config: Mutex<BroadcastConfig>,
    /// Why the last start or stop failed; a running broadcast's own failure wins over it.
    last_error: Arc<Mutex<String>>,
    /// A helper thread is joining the sender; presses are ignored until it is done.
    stopping: Arc<AtomicBool>,
    /// The deck whose title the server has.
    on_air: Mutex<Option<usize>>,
}

fn report(last_error: &Mutex<String>, error: String) {
    if !error.is_empty() {
        tracing::warn!(%error, "broadcast");
    }
    *last_error.lock_unpoisoned() = error;
}

impl BroadcastService {
    pub fn new(control: Arc<BroadcastControl>, prefs: &BroadcastPrefs) -> Arc<Self> {
        Arc::new(Self {
            control,
            config: Mutex::new(prefs.config()),
            last_error: Arc::default(),
            stopping: Arc::default(),
            on_air: Mutex::default(),
        })
    }

    pub fn control(&self) -> &BroadcastControl {
        &self.control
    }

    /// The last failure, for the header; empty when none.
    pub fn last_error(&self) -> String {
        self.control
            .error_message()
            .unwrap_or_else(|| self.last_error.lock_unpoisoned().clone())
    }

    /// Keeps the server's title on the deck the audience hears; call it every control tick.
    /// With nothing audible the last title stays.
    pub fn follow(&self, engine: &EngineSnapshot, tracks: &TrackLookup) {
        let mut on_air = self.on_air.lock_unpoisoned();
        let Some(deck) = now_playing::on_air(engine, *on_air) else {
            return;
        };
        *on_air = Some(deck);
        let tags = tracks(deck)
            .filter(|_| engine.decks.get(deck).is_some_and(|d| d.loaded))
            .map(|meta| TrackTags::new(&meta.title, &meta.artist))
            .unwrap_or_default();
        self.control.set_track(tags);
    }

    /// New settings take effect at the next start; a running broadcast keeps its own.
    pub fn set_prefs(&self, prefs: &BroadcastPrefs) {
        *self.config.lock_unpoisoned() = prefs.config();
    }

    /// Connects in the background. A second start while on air changes nothing.
    pub fn start(&self) {
        // The broadcaster's start would wait for the stop in progress.
        if self.is_stopping() {
            return;
        }
        let config = self.config.lock_unpoisoned().clone();
        if config.server.is_empty() {
            report(&self.last_error, NOT_SET_UP.to_owned());
            return;
        }
        match self.control.start(&config) {
            Ok(()) => report(&self.last_error, String::new()),
            Err(BroadcastError::AlreadyActive) => {}
            Err(error) => report(&self.last_error, error.to_string()),
        }
    }

    /// Ends the stream on a helper thread: joining the sender may wait for a network timeout, and
    /// this is called from the window and MIDI threads.
    pub fn stop(&self) {
        if self.stopping.swap(true, Ordering::AcqRel) {
            return;
        }
        let control = Arc::clone(&self.control);
        let last_error = Arc::clone(&self.last_error);
        let stopping = Arc::clone(&self.stopping);
        let spawned = std::thread::Builder::new()
            .name("om-broadcast-stop".into())
            .spawn(move || {
                let summary = control.stop();
                report(&last_error, summary.error.unwrap_or_default());
                stopping.store(false, Ordering::Release);
            });
        if let Err(error) = spawned {
            self.stopping.store(false, Ordering::Release);
            report(&self.last_error, error.to_string());
        }
    }

    /// True while a stop is still ending the stream.
    pub fn is_stopping(&self) -> bool {
        self.stopping.load(Ordering::Acquire)
    }

    pub fn toggle(&self) {
        // Error means the sender gave up; a toggle collects it rather than reconnecting.
        match self.control.state() {
            BroadcastState::Idle => self.start(),
            BroadcastState::Connecting
            | BroadcastState::Streaming
            | BroadcastState::Reconnecting
            | BroadcastState::Error => self.stop(),
        }
    }
}

impl ParamTarget for BroadcastService {
    fn set_param(&self, id: &ParamId, value: f64) -> bool {
        let ParamId::Broadcast(p) = id else {
            return false;
        };
        if value >= 0.5 {
            match p {
                BroadcastParam::Start => self.start(),
                BroadcastParam::Stop => self.stop(),
                BroadcastParam::Toggle => self.toggle(),
            }
        }
        true
    }
}

/// Lets the Broadcast page push edits into the service.
pub struct AppBroadcastHost(pub Arc<BroadcastService>);

impl BroadcastHost for AppBroadcastHost {
    fn apply(&mut self, prefs: &BroadcastPrefs) {
        self.0.set_prefs(prefs);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use om_core::{Namespace, ParameterRouter, ParameterTarget};
    use om_engine::{AudioCallback, DjEngine, DjEngineAudio};
    use om_testing::wait::{wait_until, DEFAULT_POLL};
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::time::Duration;

    fn prepared() -> (DjEngine, DjEngineAudio) {
        let (engine, mut audio) = DjEngine::new(2);
        audio.prepare(48_000.0, 256);
        (engine, audio)
    }

    fn prefs(server: &str) -> BroadcastPrefs {
        BroadcastPrefs {
            server: server.to_owned(),
            password: "hunter2".to_owned(),
            ..BroadcastPrefs::default()
        }
    }

    fn wait_for(engine: &DjEngine, state: BroadcastState) {
        let reached = wait_until(Duration::from_secs(20), DEFAULT_POLL, || {
            engine.broadcast().state() == state
        });
        assert!(
            reached,
            "{state:?}: {:?}",
            engine.broadcast().error_message()
        );
    }

    fn wait_stopped(service: &BroadcastService) {
        let done = wait_until(Duration::from_secs(20), DEFAULT_POLL, || {
            !service.is_stopping()
        });
        assert!(done, "stop did not finish");
    }

    /// A loopback source server: accepts one client, says OK and drains until the client leaves.
    fn server() -> (String, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let thread = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut buf = [0_u8; 4096];
            let mut request = Vec::new();
            while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = socket.read(&mut buf).unwrap();
                assert!(n > 0, "request ended early");
                request.extend_from_slice(&buf[..n]);
            }
            socket.write_all(b"HTTP/1.0 200 OK\r\n\r\n").unwrap();
            while socket.read(&mut buf).is_ok_and(|n| n > 0) {}
        });
        (url, thread)
    }

    #[test]
    fn ids_start_toggle_and_stop_a_broadcast_to_a_loopback_server() {
        let (url, thread) = server();
        let (engine, _audio) = prepared();
        let service = BroadcastService::new(engine.broadcast_handle(), &prefs(&url));
        let router = ParameterRouter::new();
        router.register_typed(Namespace::Broadcast, service.clone());

        assert!(router.set_parameter("broadcast.start", 0.2), "routed");
        assert_eq!(
            engine.broadcast().state(),
            BroadcastState::Idle,
            "below 0.5"
        );
        assert!(router.set_parameter("broadcast.start", 1.0));
        wait_for(&engine, BroadcastState::Streaming);
        assert!(engine.snapshot().broadcast.live);
        assert!(router.set_parameter("broadcast.start", 1.0), "harmless");
        assert_eq!(service.last_error(), "");
        assert!(router.set_parameter("broadcast.toggle", 1.0));
        wait_stopped(&service);
        assert_eq!(engine.broadcast().state(), BroadcastState::Idle);
        assert_eq!(service.last_error(), "");
        assert!(router.set_parameter("broadcast.stop", 1.0), "idle stop");
        wait_stopped(&service);
        thread.join().unwrap();
    }

    #[test]
    fn the_audible_decks_title_goes_to_the_server() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let body = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket.write_all(b"HTTP/1.0 200 OK\r\n\r\n").unwrap();
            let mut body = Vec::new();
            socket.read_to_end(&mut body).unwrap();
            String::from_utf8_lossy(&body).into_owned()
        });
        let (engine, _audio) = prepared();
        let service = BroadcastService::new(engine.broadcast_handle(), &prefs(&url));
        let mut mix = engine.snapshot();
        mix.decks[1].loaded = true;
        mix.decks[1].playing = true;
        mix.mixer.channels[1].fader = 1.0;
        let tracks: TrackLookup = Arc::new(|deck| {
            (deck == 1).then(|| om_connector::TrackMeta {
                title: "Song".into(),
                artist: "Ann".into(),
                ..Default::default()
            })
        });
        service.follow(&mix, &tracks);
        service.start();
        wait_for(&engine, BroadcastState::Streaming);
        service.stop();
        wait_stopped(&service);
        let body = body.join().unwrap();
        assert!(body.contains("TITLE=Song") && body.contains("ARTIST=Ann"));
    }

    #[test]
    fn hostile_values_and_foreign_ids_do_not_start_anything() {
        let (engine, _audio) = prepared();
        let service =
            BroadcastService::new(engine.broadcast_handle(), &prefs("http://127.0.0.1:1"));
        for v in [f64::NAN, -1.0, 0.0, 0.49] {
            service.set_param(&ParamId::Broadcast(BroadcastParam::Start), v);
            service.set_param(&ParamId::Broadcast(BroadcastParam::Toggle), v);
        }
        assert_eq!(engine.broadcast().state(), BroadcastState::Idle);
        assert!(!service.set_param(&"record.start".parse().unwrap(), 1.0));
    }

    #[test]
    fn a_missing_or_invalid_server_reports_and_stays_idle() {
        let (engine, _audio) = prepared();
        let service = BroadcastService::new(engine.broadcast_handle(), &prefs(""));
        service.toggle();
        assert_eq!(engine.broadcast().state(), BroadcastState::Idle);
        assert_eq!(service.last_error(), NOT_SET_UP);
        service.set_prefs(&prefs("ftp://nowhere"));
        service.start();
        assert_eq!(engine.broadcast().state(), BroadcastState::Idle);
        assert!(service.last_error().contains("http://"));
        assert!(!service.last_error().contains("hunter2"));
    }

    #[test]
    fn a_refused_connection_shows_as_an_error_that_a_toggle_clears() {
        // A port that was just free and has no listener.
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let (engine, _audio) = prepared();
        let url = format!("http://127.0.0.1:{port}");
        let service = BroadcastService::new(engine.broadcast_handle(), &prefs(&url));
        service.start();
        wait_for(&engine, BroadcastState::Error);
        assert!(engine.snapshot().broadcast.failed);
        let error = service.last_error();
        assert!(!error.is_empty() && !error.contains("hunter2"), "{error}");
        service.toggle();
        wait_stopped(&service);
        assert_eq!(engine.broadcast().state(), BroadcastState::Idle);
        assert_eq!(service.last_error(), error, "kept for the header");
    }
}
