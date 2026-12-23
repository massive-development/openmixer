//! OS media controls (MPRIS on Linux, the system media transport controls on Windows, the remote
//! command centre on macOS) through `souvlaki`: the keyboard's play/pause key and the desktop's
//! media widget drive the lead deck, and the widget shows the track that deck has loaded.
//!
//! The OS backend lives on its own thread ([`MEDIA_THREAD`]): creating or calling it can block on
//! the desktop service, so the control loop only drains queued key commands and hands over the
//! latest now-playing state over channels. Starting is fail-soft: with no session bus (a container,
//! `--smoke`, a bare window manager) the worker logs why and the app runs without media keys.

use souvlaki::{MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, PlatformConfig};
#[cfg(windows)]
use std::ffi::c_void;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};

/// Name of the worker thread that owns the OS media backend.
pub(crate) const MEDIA_THREAD: &str = "om-ui-media";

/// What the lead deck should do for a media-key press.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MediaCommand {
    Play,
    Pause,
    PlayPause,
}

/// The command a media event means, or `None` for the ones a DJ deck has no use for (next and
/// previous track would load without asking, seeking is the platter's job).
pub(crate) fn command_for(event: &MediaControlEvent) -> Option<MediaCommand> {
    match event {
        MediaControlEvent::Play => Some(MediaCommand::Play),
        MediaControlEvent::Pause | MediaControlEvent::Stop => Some(MediaCommand::Pause),
        MediaControlEvent::Toggle => Some(MediaCommand::PlayPause),
        _ => None,
    }
}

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
    /// `None` once the worker has gone (no desktop service, or the app is closing).
    requests: Option<Sender<NowPlaying>>,
    shown: Option<NowPlaying>,
}

/// The worker end of the media session; spawned once the Tauri window handle exists.
pub(crate) struct MediaWorker {
    pub(crate) requests: Receiver<NowPlaying>,
    pub(crate) commands: Sender<MediaCommand>,
}

impl MediaSession {
    /// A session and the worker that serves it, connected by channels only.
    pub(crate) fn split() -> (Self, MediaWorker) {
        let (command_sender, commands) = mpsc::channel();
        let (requests, request_receiver) = mpsc::channel();
        (
            Self {
                commands,
                requests: Some(requests),
                shown: None,
            },
            MediaWorker {
                requests: request_receiver,
                commands: command_sender,
            },
        )
    }

    /// The key commands the OS has sent since the last call, in order.
    pub(crate) fn drain(&mut self) -> Vec<MediaCommand> {
        self.commands.try_iter().collect()
    }

    /// Tells the OS widget what is loaded and whether it plays. Sends only on a change.
    pub(crate) fn publish(&mut self, title: &str, artist: &str, playing: bool) {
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
        let controls = match attach(hwnd, self.commands) {
            Ok(controls) => controls,
            Err(reason) => {
                tracing::warn!(%reason, "media keys are off");
                return;
            }
        };
        serve(SouvlakiBackend { controls }, self.requests);
    }
}

/// The one platform call the worker makes; hidden behind a trait so tests can record it.
trait Backend: Send {
    fn publish(&mut self, now: &NowPlaying);
}

struct SouvlakiBackend {
    controls: MediaControls,
}

impl Backend for SouvlakiBackend {
    fn publish(&mut self, now: &NowPlaying) {
        let metadata = MediaMetadata {
            title: (!now.title.is_empty()).then_some(now.title.as_str()),
            artist: (!now.artist.is_empty()).then_some(now.artist.as_str()),
            ..MediaMetadata::default()
        };
        let playback = if now.playing {
            MediaPlayback::Playing { progress: None }
        } else {
            MediaPlayback::Paused { progress: None }
        };
        // A failure here costs a stale widget, not the show.
        if let Err(error) = self.controls.set_metadata(metadata) {
            tracing::debug!(%error, "media metadata not updated");
        }
        if let Err(error) = self.controls.set_playback(playback) {
            tracing::debug!(%error, "media playback not updated");
        }
    }
}

/// Applies only the latest queued state, so a slow desktop service never replays stale tracks.
fn serve<B: Backend>(mut backend: B, requests: Receiver<NowPlaying>) {
    while let Ok(mut now) = requests.recv() {
        while let Ok(newer) = requests.try_recv() {
            now = newer;
        }
        backend.publish(&now);
    }
}

fn attach(hwnd: Option<usize>, commands: Sender<MediaCommand>) -> Result<MediaControls, String> {
    session_bus_ready()?;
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

/// `souvlaki`'s zbus backend panics inside its own service thread when the session bus cannot be
/// reached; probe it here so headless runs and Xvfb fail softly instead.
#[cfg(all(
    unix,
    not(any(target_os = "macos", target_os = "ios", target_os = "android"))
))]
fn session_bus_ready() -> Result<(), String> {
    zbus::blocking::Connection::session()
        .map(drop)
        .map_err(|error| format!("no session bus: {error}"))
}

#[cfg(not(all(
    unix,
    not(any(target_os = "macos", target_os = "ios", target_os = "android"))
)))]
fn session_bus_ready() -> Result<(), String> {
    Ok(())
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
        fn publish(&mut self, now: &NowPlaying) {
            self.0.lock().unwrap().push(now.clone());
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
        serve(Recorded(Arc::clone(&seen)), worker.requests);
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
    fn a_worker_without_a_session_bus_exits_without_panicking() {
        if session_bus_ready().is_ok() {
            return; // a desktop session bus is present; the no-service path cannot be checked here
        }
        let (session, worker) = MediaSession::split();
        let handle = worker.spawn(None).unwrap();
        drop(session);
        handle.join().unwrap();
    }
}
