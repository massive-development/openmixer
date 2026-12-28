//! OS media controls (MPRIS on Linux, the system media transport controls on Windows, the remote
//! command centre on macOS) through `souvlaki`: the keyboard's play/pause key and the desktop's
//! media widget drive the lead deck, and the widget shows the track that deck has loaded.
//!
//! The OS backend lives on its own thread ([`MEDIA_THREAD`]): creating or calling it can block on
//! the desktop service, so the control loop only drains queued key commands and hands over the
//! latest now-playing state over channels. Starting is fail-soft: with no session bus (a container,
//! `--smoke`, a bare window manager) the worker logs why and the app runs without media keys. On
//! Linux a bus loss or name race after that can still end souvlaki's service thread, which never
//! reconnects, so the worker checks every [`CHECK_EVERY`] that it answers and attaches again.

use souvlaki::{MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, PlatformConfig};
#[cfg(windows)]
use std::ffi::c_void;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Name of the worker thread that owns the OS media backend.
pub(crate) const MEDIA_THREAD: &str = "om-ui-media";

/// How often the worker checks that the desktop can still reach us.
const CHECK_EVERY: Duration = Duration::from_secs(5);

/// Whether the backend can lose its connection for good: only the D-Bus one.
const CAN_LOSE_BUS: bool = cfg!(all(
    unix,
    not(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "android"
    ))
));

/// What the lead deck should do for a media-key press.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MediaCommand {
    Play,
    Pause,
    PlayPause,
}

/// The command a media event means, or `None` for the ones a DJ deck has no use for (next and
/// previous track would load without asking, seeking is the platter's job). `souvlaki` advertises
/// those controls with no API to disable them, so the events arrive and are ignored here.
pub(crate) fn command_for(event: &MediaControlEvent) -> Option<MediaCommand> {
    match event {
        MediaControlEvent::Play => Some(MediaCommand::Play),
        MediaControlEvent::Pause | MediaControlEvent::Stop => Some(MediaCommand::Pause),
        MediaControlEvent::Toggle => Some(MediaCommand::PlayPause),
        _ => None,
    }
}

/// The MPRIS well-known name `souvlaki` requests from `PlatformConfig::dbus_name`.
#[cfg(all(
    unix,
    not(any(target_os = "macos", target_os = "ios", target_os = "android"))
))]
const MPRIS_BUS_NAME: &str = "org.mpris.MediaPlayer2.openmixer";

/// What the OS widget is showing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NowPlaying {
    pub(crate) title: String,
    pub(crate) artist: String,
    pub(crate) playing: bool,
}

/// The control-loop end of the media session: commands from the OS, and the last state sent.
pub(crate) struct MediaSession {
    commands: Receiver<MediaCommand>,
    /// States whose OS publish failed, so their dedupe entry is cleared for a retry.
    failures: Receiver<NowPlaying>,
    /// `None` once the worker has gone (no desktop service, or the app is closing).
    requests: Option<Sender<NowPlaying>>,
    shown: Option<NowPlaying>,
}

/// The worker end of the media session; spawned once the Tauri window handle exists.
pub(crate) struct MediaWorker {
    pub(crate) requests: Receiver<NowPlaying>,
    pub(crate) commands: Sender<MediaCommand>,
    pub(crate) failures: Sender<NowPlaying>,
}

impl MediaSession {
    /// A session and the worker that serves it, connected by channels only.
    pub(crate) fn split() -> (Self, MediaWorker) {
        let (command_sender, commands) = mpsc::channel();
        let (requests, request_receiver) = mpsc::channel();
        let (failures_sender, failures) = mpsc::channel();
        (
            Self {
                commands,
                failures,
                requests: Some(requests),
                shown: None,
            },
            MediaWorker {
                requests: request_receiver,
                commands: command_sender,
                failures: failures_sender,
            },
        )
    }

    /// The key commands the OS has sent since the last call, in order.
    pub(crate) fn drain(&mut self) -> Vec<MediaCommand> {
        self.commands.try_iter().collect()
    }

    /// Tells the OS widget what is loaded and whether it plays. Sends only on a change; a failed
    /// publish clears its dedupe entry so the next tick tries again.
    pub(crate) fn publish(&mut self, title: &str, artist: &str, playing: bool) {
        while let Ok(failed) = self.failures.try_recv() {
            if self.shown.as_ref() == Some(&failed) {
                self.shown = None;
            }
        }
        let unchanged = self.shown.as_ref().is_some_and(|shown| {
            shown.title == title && shown.artist == artist && shown.playing == playing
        });
        if unchanged {
            return;
        }
        let Some(requests) = self.requests.as_ref() else {
            return;
        };
        let now = NowPlaying {
            title: title.to_owned(),
            artist: artist.to_owned(),
            playing,
        };
        if requests.send(now.clone()).is_ok() {
            self.shown = Some(now);
        } else {
            // The worker is gone; stop trying rather than retrying every tick.
            self.requests = None;
        }
    }

    /// What the widget was last given, as `(title, artist, playing)`.
    #[cfg(test)]
    pub(crate) fn shown(&self) -> Option<(&str, &str, bool)> {
        self.shown
            .as_ref()
            .map(|shown| (shown.title.as_str(), shown.artist.as_str(), shown.playing))
    }
}

impl MediaWorker {
    /// Spawns the media backend thread. `hwnd` is the main window handle Windows needs.
    pub(crate) fn spawn(self, hwnd: Option<usize>) -> std::io::Result<JoinHandle<()>> {
        thread::Builder::new()
            .name(MEDIA_THREAD.into())
            .spawn(move || self.run(hwnd))
    }

    fn run(self, hwnd: Option<usize>) {
        let controls = match attach(hwnd, self.commands.clone()) {
            Ok(controls) => controls,
            Err(reason) => {
                tracing::warn!(%reason, "media keys are off");
                return;
            }
        };
        let backend = SouvlakiBackend {
            controls,
            hwnd,
            commands: self.commands,
            broken: false,
        };
        serve(backend, self.requests, self.failures, CHECK_EVERY);
    }
}

/// The platform calls the worker makes; hidden behind a trait so tests can record them.
trait Backend: Send {
    fn publish(&mut self, now: &NowPlaying) -> Result<(), String>;
    /// Whether key presses can still reach us.
    fn healthy(&mut self) -> bool;
    /// Replaces a dead backend; the widget is empty until the next publish.
    fn reconnect(&mut self) -> Result<(), String>;
}

struct SouvlakiBackend {
    controls: MediaControls,
    hwnd: Option<usize>,
    commands: Sender<MediaCommand>,
    /// The service thread is known to be gone, whoever else may answer to our name.
    broken: bool,
}

impl Backend for SouvlakiBackend {
    fn publish(&mut self, now: &NowPlaying) -> Result<(), String> {
        let metadata = metadata_for(now, cfg!(windows));
        let playback = if now.playing {
            MediaPlayback::Playing { progress: None }
        } else {
            MediaPlayback::Paused { progress: None }
        };
        let mut failure = None;
        if let Err(error) = self.controls.set_metadata(metadata) {
            tracing::debug!(%error, "media metadata not updated");
            failure = Some(format!("metadata: {error}"));
        }
        if let Err(error) = self.controls.set_playback(playback) {
            tracing::debug!(%error, "media playback not updated");
            if failure.is_none() {
                failure = Some(format!("playback: {error}"));
            }
        }
        self.broken = failure.is_some();
        failure.map_or(Ok(()), Err)
    }

    fn healthy(&mut self) -> bool {
        !CAN_LOSE_BUS || (!self.broken && media_service_answers())
    }

    fn reconnect(&mut self) -> Result<(), String> {
        self.broken = true;
        // Dropping without this would leave the old service thread spinning and owning our name. It
        // fails when that thread has already panicked, which is as good.
        let _ = self.controls.detach();
        self.controls = attach(self.hwnd, self.commands.clone())?;
        self.broken = false;
        Ok(())
    }
}

/// The metadata to hand `souvlaki`. Windows leaves an omitted title or artist unchanged, so an
/// empty value must be sent as `Some("")` there to clear the previous track.
fn metadata_for(now: &NowPlaying, clear_empty: bool) -> MediaMetadata<'_> {
    let title = (!now.title.is_empty() || clear_empty).then_some(now.title.as_str());
    let artist = (!now.artist.is_empty() || clear_empty).then_some(now.artist.as_str());
    MediaMetadata {
        title,
        artist,
        ..MediaMetadata::default()
    }
}

/// Applies only the latest queued state, so a slow desktop service never replays stale tracks, and
/// replaces a backend that has stopped answering.
fn serve<B: Backend>(
    mut backend: B,
    requests: Receiver<NowPlaying>,
    failures: Sender<NowPlaying>,
    check_every: Duration,
) {
    let mut was_failing = false;
    let mut was_lost = false;
    let mut last = None;
    let mut check_at = Instant::now() + check_every;
    loop {
        if Instant::now() >= check_at {
            check(&mut backend, last.as_ref(), &mut was_lost);
            check_at = Instant::now() + check_every;
        }
        let wait = check_at.saturating_duration_since(Instant::now());
        let mut now = match requests.recv_timeout(wait) {
            Ok(now) => now,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        while let Ok(newer) = requests.try_recv() {
            now = newer;
        }
        last = Some(now.clone());
        match backend.publish(&now) {
            Ok(()) => {
                if was_failing {
                    tracing::info!("media controls recovered");
                    was_failing = false;
                }
            }
            Err(error) => {
                if was_failing {
                    tracing::debug!(%error, "media controls still unavailable");
                } else {
                    tracing::warn!(%error, "media controls not updated; retrying");
                    was_failing = true;
                }
                // The control loop clears its dedupe entry for this state and retries it.
                let _ = failures.send(now);
            }
        }
    }
}

/// Reconnects a backend that no longer answers and shows it the current track again. A failure is
/// logged once and tried again at the next check.
fn check<B: Backend>(backend: &mut B, last: Option<&NowPlaying>, was_lost: &mut bool) {
    if backend.healthy() {
        return;
    }
    let restored = backend
        .reconnect()
        .and_then(|()| last.map_or(Ok(()), |now| backend.publish(now)));
    match restored {
        Ok(()) => {
            tracing::info!("media keys reconnected");
            *was_lost = false;
        }
        Err(reason) if *was_lost => tracing::debug!(%reason, "media keys still off"),
        Err(reason) => {
            tracing::warn!(%reason, "media keys lost the desktop; retrying");
            *was_lost = true;
        }
    }
}

fn attach(hwnd: Option<usize>, commands: Sender<MediaCommand>) -> Result<MediaControls, String> {
    media_service_ready()?;
    let config = platform_config(hwnd)?;
    let mut controls = MediaControls::new(config).map_err(|error| format!("{error:?}"))?;
    controls
        .attach(move |event| {
            if let Some(command) = command_for(&event) {
                // The control loop is gone when the receiver is: nothing to tell.
                let _ = commands.send(command);
            }
        })
        .map_err(|error| format!("{error:?}"))?;
    Ok(controls)
}

fn platform_config(hwnd: Option<usize>) -> Result<PlatformConfig<'static>, String> {
    #[cfg(windows)]
    let hwnd = Some(
        hwnd.ok_or_else(|| "no window handle for the Windows media controls".to_owned())?
            as *mut c_void,
    );
    #[cfg(not(windows))]
    let hwnd = {
        let _ = hwnd;
        None
    };
    Ok(PlatformConfig {
        display_name: "OpenMixer DJ",
        dbus_name: "openmixer",
        hwnd,
    })
}

/// The Linux media service must exist and have no other `org.mpris.MediaPlayer2.openmixer` owner.
/// `souvlaki`'s zbus backend panics inside its own service thread on either failure, so probe both
/// before attaching. A name race or bus loss after the probe can still hit that upstream panic,
/// which [`check`] then notices.
#[cfg(all(
    unix,
    not(any(target_os = "macos", target_os = "ios", target_os = "android"))
))]
fn media_service_ready() -> Result<(), String> {
    let connection = zbus::blocking::Connection::session()
        .map_err(|error| format!("no session bus: {error}"))?;
    let reply = connection
        .call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "NameHasOwner",
            &MPRIS_BUS_NAME,
        )
        .map_err(|error| format!("could not check {MPRIS_BUS_NAME}: {error}"))?;
    let owned: bool = reply
        .body()
        .deserialize()
        .map_err(|error| format!("bad {MPRIS_BUS_NAME} owner reply: {error}"))?;
    if owned {
        return Err(format!("{MPRIS_BUS_NAME} is already owned"));
    }
    Ok(())
}

#[cfg(not(all(
    unix,
    not(any(target_os = "macos", target_os = "ios", target_os = "android"))
)))]
fn media_service_ready() -> Result<(), String> {
    Ok(())
}

/// Whether our media service answers a ping from a connection of its own. A lost one keeps its name
/// on the bus and only stops answering (RUSTSEC-2026-0724).
#[cfg(all(
    unix,
    not(any(target_os = "macos", target_os = "ios", target_os = "android"))
))]
fn media_service_answers() -> bool {
    let ping = || {
        zbus::blocking::connection::Builder::session()?
            .method_timeout(Duration::from_secs(2))
            .build()?
            .call_method(
                Some(MPRIS_BUS_NAME),
                "/org/mpris/MediaPlayer2",
                Some("org.freedesktop.DBus.Peer"),
                "Ping",
                &(),
            )
    };
    ping().is_ok()
}

#[cfg(not(all(
    unix,
    not(any(target_os = "macos", target_os = "ios", target_os = "android"))
)))]
fn media_service_answers() -> bool {
    true
}

/// The Win32 window handle `souvlaki` needs to attach to, from the Tauri main window. Only Windows
/// needs a handle.
#[cfg(windows)]
pub(crate) fn window_handle_address(
    window: &impl raw_window_handle::HasWindowHandle,
) -> Option<usize> {
    use raw_window_handle::{HasWindowHandle as _, RawWindowHandle};
    match window.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(handle) => Some(handle.hwnd.get() as usize),
        _ => None,
    }
}

#[cfg(not(windows))]
pub(crate) fn window_handle_address(
    _window: &impl raw_window_handle::HasWindowHandle,
) -> Option<usize> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    struct Recorded(Arc<Mutex<Vec<NowPlaying>>>);

    impl Backend for Recorded {
        fn publish(&mut self, now: &NowPlaying) -> Result<(), String> {
            self.0.lock().unwrap().push(now.clone());
            Ok(())
        }

        fn healthy(&mut self) -> bool {
            true
        }

        fn reconnect(&mut self) -> Result<(), String> {
            unreachable!("healthy")
        }
    }

    /// Loses its connection at once and needs two attempts to get it back.
    struct Lossy {
        shown: Arc<Mutex<Vec<NowPlaying>>>,
        attempts: usize,
    }

    impl Backend for Lossy {
        fn publish(&mut self, now: &NowPlaying) -> Result<(), String> {
            self.shown.lock().unwrap().push(now.clone());
            Ok(())
        }

        fn healthy(&mut self) -> bool {
            self.attempts >= 2
        }

        fn reconnect(&mut self) -> Result<(), String> {
            self.attempts += 1;
            if self.attempts < 2 {
                return Err("no session bus".to_owned());
            }
            Ok(())
        }
    }

    struct FailOnce(Arc<Mutex<usize>>);

    impl Backend for FailOnce {
        fn publish(&mut self, _now: &NowPlaying) -> Result<(), String> {
            let mut calls = self.0.lock().unwrap();
            *calls += 1;
            if *calls == 1 {
                Err("busy".to_owned())
            } else {
                Ok(())
            }
        }

        fn healthy(&mut self) -> bool {
            true
        }

        fn reconnect(&mut self) -> Result<(), String> {
            unreachable!("healthy")
        }
    }

    #[test]
    fn play_pause_stop_map_and_the_rest_are_ignored() {
        assert_eq!(
            command_for(&MediaControlEvent::Play),
            Some(MediaCommand::Play)
        );
        assert_eq!(
            command_for(&MediaControlEvent::Pause),
            Some(MediaCommand::Pause)
        );
        assert_eq!(
            command_for(&MediaControlEvent::Stop),
            Some(MediaCommand::Pause)
        );
        assert_eq!(
            command_for(&MediaControlEvent::Toggle),
            Some(MediaCommand::PlayPause)
        );
        assert_eq!(command_for(&MediaControlEvent::Next), None);
        assert_eq!(command_for(&MediaControlEvent::Previous), None);
    }

    #[test]
    fn a_session_drains_commands_in_order_and_stops_at_the_latest_state() {
        let (mut session, worker) = MediaSession::split();
        worker.commands.send(MediaCommand::PlayPause).unwrap();
        worker.commands.send(MediaCommand::Pause).unwrap();
        assert_eq!(
            session.drain(),
            vec![MediaCommand::PlayPause, MediaCommand::Pause]
        );
        assert!(session.drain().is_empty());

        session.publish("First", "Artist", false);
        session.publish("First", "Artist", false);
        session.publish("Second", "Artist", true);
        drop(session);
        let seen = Arc::new(Mutex::new(Vec::new()));
        serve(
            Recorded(Arc::clone(&seen)),
            worker.requests,
            worker.failures,
            CHECK_EVERY,
        );
        assert_eq!(
            *seen.lock().unwrap(),
            vec![NowPlaying {
                title: "Second".to_owned(),
                artist: "Artist".to_owned(),
                playing: true,
            }]
        );
    }

    #[test]
    fn empty_metadata_is_cleared_with_empty_strings_on_windows() {
        let empty = NowPlaying {
            title: String::new(),
            artist: String::new(),
            playing: false,
        };
        let generic = metadata_for(&empty, false);
        assert_eq!((generic.title, generic.artist), (None, None));
        let windows = metadata_for(&empty, true);
        assert_eq!(
            (windows.title, windows.artist),
            (Some(""), Some("")),
            "Windows leaves omitted fields unchanged"
        );
        let full = NowPlaying {
            title: "Title".to_owned(),
            artist: "Artist".to_owned(),
            playing: true,
        };
        let windows = metadata_for(&full, true);
        assert_eq!(
            (windows.title, windows.artist),
            (Some("Title"), Some("Artist"))
        );
    }

    #[test]
    fn a_failed_publish_clears_dedupe_and_is_retried() {
        let (mut session, worker) = MediaSession::split();
        session.publish("Title", "Artist", true);
        let expected = NowPlaying {
            title: "Title".to_owned(),
            artist: "Artist".to_owned(),
            playing: true,
        };
        assert_eq!(worker.requests.try_recv().unwrap(), expected);

        worker.failures.send(expected.clone()).unwrap();
        session.publish("Title", "Artist", true);
        assert_eq!(worker.requests.try_recv().unwrap(), expected);

        worker
            .failures
            .send(NowPlaying {
                title: "Old".to_owned(),
                ..expected
            })
            .unwrap();
        session.publish("Title", "Artist", true);
        assert!(matches!(
            worker.requests.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Empty)
        ));
    }

    #[test]
    fn the_worker_reports_a_publish_failure_for_retry() {
        let (requests_tx, requests) = std::sync::mpsc::channel();
        let (failures, failures_rx) = std::sync::mpsc::channel();
        let state = NowPlaying {
            title: "Title".to_owned(),
            artist: "Artist".to_owned(),
            playing: true,
        };
        requests_tx.send(state.clone()).unwrap();
        drop(requests_tx);
        let calls = Arc::new(Mutex::new(0));
        serve(
            FailOnce(Arc::clone(&calls)),
            requests,
            failures,
            CHECK_EVERY,
        );
        assert_eq!(*calls.lock().unwrap(), 1);
        assert_eq!(failures_rx.try_recv().unwrap(), state);
    }

    #[test]
    fn a_lost_backend_is_replaced_and_shown_the_track_again() {
        let (requests_tx, requests) = std::sync::mpsc::channel();
        let (failures, _failures_rx) = std::sync::mpsc::channel();
        let state = NowPlaying {
            title: "Title".to_owned(),
            artist: "Artist".to_owned(),
            playing: true,
        };
        requests_tx.send(state.clone()).unwrap();
        let shown = Arc::new(Mutex::new(Vec::new()));
        let backend = Lossy {
            shown: Arc::clone(&shown),
            attempts: 0,
        };
        let worker =
            thread::spawn(move || serve(backend, requests, failures, Duration::from_millis(5)));
        let restored = om_testing::wait::wait_until(
            Duration::from_secs(10),
            om_testing::wait::DEFAULT_POLL,
            || shown.lock().unwrap().len() == 2,
        );
        drop(requests_tx);
        worker.join().unwrap();
        assert!(restored);
        assert_eq!(*shown.lock().unwrap(), [state.clone(), state]);
    }

    #[test]
    fn publishing_remembers_the_last_state() {
        let (mut session, _worker) = MediaSession::split();
        session.publish("Title", "Artist", true);
        assert_eq!(session.shown(), Some(("Title", "Artist", true)));
        session.publish("Title", "Artist", false);
        assert_eq!(session.shown(), Some(("Title", "Artist", false)));
    }

    #[test]
    fn a_dead_worker_is_quietly_forgotten() {
        let (mut session, worker) = MediaSession::split();
        drop(worker);
        session.publish("Title", "Artist", true);
        session.publish("Other", "Artist", true);
        assert_eq!(session.shown(), None);
    }

    #[test]
    #[cfg(all(
        unix,
        not(any(target_os = "macos", target_os = "ios", target_os = "android"))
    ))]
    fn a_worker_without_a_session_bus_exits_without_panicking() {
        if zbus::blocking::Connection::session().is_ok() {
            return; // a desktop session bus is present; the no-service path cannot be checked here
        }
        let (session, worker) = MediaSession::split();
        let handle = worker.spawn(None).unwrap();
        drop(session);
        handle.join().unwrap();
    }

    /// Cuts `name` off its bus as RUSTSEC-2026-0724 describes: one message with a header flag that
    /// zbus 5 does not know, from a raw client because zbus will not write one.
    #[cfg(target_os = "linux")]
    fn cut_off(name: &str) {
        use std::io::{Read, Write};
        use std::os::unix::fs::MetadataExt;

        let address = std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap();
        let path = address.strip_prefix("unix:path=").unwrap();
        let mut bus =
            std::os::unix::net::UnixStream::connect(path.split(',').next().unwrap()).unwrap();
        let uid = std::fs::metadata("/proc/self").unwrap().uid().to_string();
        let uid: String = uid.bytes().map(|b| format!("{b:02x}")).collect();
        write!(bus, "\0AUTH EXTERNAL {uid}\r\n").unwrap();
        let mut reply = [0; 256];
        let n = bus.read(&mut reply).unwrap();
        assert!(reply[..n].starts_with(b"OK"));
        bus.write_all(b"BEGIN\r\n").unwrap();

        let call = |path: &'static str, to: &str, interface: &'static str, member: &'static str| {
            zbus::Message::method_call(path, member)
                .unwrap()
                .destination(to.to_owned())
                .unwrap()
                .interface(interface)
                .unwrap()
                .build(&())
                .unwrap()
                .data()
                .to_vec()
        };
        let dbus = "org.freedesktop.DBus";
        bus.write_all(&call("/org/freedesktop/DBus", dbus, dbus, "Hello"))
            .unwrap();
        let peer = "org.freedesktop.DBus.Peer";
        let mut poison = call("/org/mpris/MediaPlayer2", name, peer, "Ping");
        poison[2] |= 0x40;
        bus.write_all(&poison).unwrap();
        // The bus drops what a client that has left sent, so stay until it is delivered.
        thread::sleep(Duration::from_millis(500));
    }

    /// Run with `dbus-run-session -- cargo test -p om-ui-tauri --lib media_keys -- --ignored`.
    #[test]
    #[ignore = "needs a private session bus"]
    #[cfg(target_os = "linux")]
    fn media_keys_come_back_after_the_bus_connection_is_cut() {
        let answers = || {
            om_testing::wait::wait_until(
                Duration::from_secs(20),
                Duration::from_millis(100),
                media_service_answers,
            )
        };
        let (mut session, worker) = MediaSession::split();
        let handle = worker.spawn(None).unwrap();
        session.publish("Title", "Artist", true);
        assert!(answers(), "never attached");

        cut_off(MPRIS_BUS_NAME);
        assert!(!media_service_answers(), "the message did no harm");
        assert!(answers(), "did not come back");

        let bus = zbus::blocking::Connection::session().unwrap();
        let player = (Some(MPRIS_BUS_NAME), "/org/mpris/MediaPlayer2");
        let press = || {
            let interface = Some("org.mpris.MediaPlayer2.Player");
            bus.call_method(player.0, player.1, interface, "PlayPause", &())
                .unwrap();
        };
        press();
        let pressed =
            om_testing::wait::wait_until(Duration::from_secs(5), Duration::from_millis(20), || {
                session.drain() == [MediaCommand::PlayPause]
            });
        assert!(pressed, "the key press was lost");
        drop(session);
        handle.join().unwrap();
    }
}
