//! The local connector in the app (issue #261): the `connector.enable` target, the server's
//! lifecycle and what it serves. The server itself is `om_connector`; its audio comes from the
//! engine's connector tap and its pictures from the video service.
//!
//! Starting binds a port and stopping joins threads, and both are asked for from the window and
//! MIDI threads, so a short-lived helper thread does the work and follows the latest request.
//! The access token never reaches a log or an error message.

mod deck_tracks;
#[cfg(test)]
mod tests;
mod video_source;

pub use deck_tracks::{DeckTracks, TrackLookup};
pub use om_connector::ConnectorStatus;
use om_core::EngineSnapshot;
pub use video_source::FrameLookup;

use om_connector::{
    generate_token, AudioFeed, BeatPosition, ConnectorConfig, ConnectorHandle, ConnectorServer,
    SnapshotSource, SourceState, TrackMeta,
};
use om_core::param_id::ConnectorParam;
use om_core::sync::LockExt;
use om_core::{ParamId, ParamTarget};
use om_engine::DjEngine;
use om_ui::preferences::{ConnectorPrefs, Preferences, PreferencesError};
use om_ui::settings::ConnectorHost;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::Duration;

/// Longest wait for the server to close when the app exits.
const SHUTDOWN_WAIT: Duration = Duration::from_secs(5);

/// Stores a newly generated token.
pub type TokenSaver = Box<dyn Fn(&str) -> Result<(), PreferencesError> + Send + Sync>;

/// Writes the token into the preferences file at `path`, leaving the rest as it is. A file that
/// cannot be read (corrupt, or from a newer version) is not written.
pub fn file_token_saver(path: PathBuf) -> TokenSaver {
    Box::new(move |token| {
        Preferences::update_file(&path, |prefs| prefs.connector.token = token.to_owned())
    })
}

struct Running {
    handle: ConnectorHandle,
    /// What it was started with; a difference from the settings restarts it.
    config: ConnectorConfig,
}

#[derive(Default)]
struct State {
    prefs: ConnectorPrefs,
    /// The server should be running.
    wanted: bool,
    running: Option<Running>,
    /// The settings that could not start, so they are not retried until something changes.
    failed: Option<ConnectorConfig>,
    /// A generated token still has to be saved.
    unsaved: bool,
    /// A helper thread is bringing the server in line.
    busy: bool,
    last_error: String,
}

/// One piece of work for the helper thread.
enum Step {
    Save(String),
    Stop(Running),
    Start(ConnectorConfig),
}

impl State {
    fn pending(&self) -> bool {
        let config = self.prefs.config();
        let server = match &self.running {
            Some(running) => !self.wanted || running.config != config,
            None => self.wanted && self.failed.as_ref() != Some(&config),
        };
        self.unsaved || server
    }

    /// A running server that no longer matches is stopped before a new one starts.
    fn next_step(&mut self) -> Option<Step> {
        if !self.pending() {
            return None;
        }
        if std::mem::take(&mut self.unsaved) {
            return Some(Step::Save(self.prefs.token.clone()));
        }
        match self.running.take() {
            Some(running) => Some(Step::Stop(running)),
            None => Some(Step::Start(self.prefs.config())),
        }
    }

    /// The first start needs a token; it is kept from then on.
    fn fill_token(&mut self) {
        if !self.wanted || !self.prefs.token.is_empty() {
            return;
        }
        match generate_token() {
            Ok(token) => {
                self.prefs.token = token;
                self.unsaved = true;
            }
            Err(error) => self.fail(error.to_string()),
        }
    }

    fn fail(&mut self, error: String) {
        tracing::warn!(%error, "connector");
        self.last_error = error;
    }
}

/// The `connector.*` target plus the live settings.
pub struct ConnectorService {
    this: Weak<ConnectorService>,
    feed: AudioFeed,
    engine: Arc<DjEngine>,
    tracks: TrackLookup,
    frames: FrameLookup,
    state: Mutex<State>,
    /// Signalled when the helper thread has nothing left to do.
    settled: Condvar,
    saver: Mutex<Option<TokenSaver>>,
}

impl ConnectorService {
    /// Nothing listens until [`Self::start_if_enabled`] or `connector.enable`.
    pub fn new(
        feed: AudioFeed,
        engine: Arc<DjEngine>,
        tracks: TrackLookup,
        frames: FrameLookup,
        prefs: &ConnectorPrefs,
    ) -> Arc<Self> {
        let state = State {
            prefs: prefs.clone(),
            ..State::default()
        };
        Arc::new_cyclic(|this| Self {
            this: this.clone(),
            feed,
            engine,
            tracks,
            frames,
            state: Mutex::new(state),
            settled: Condvar::new(),
            saver: Mutex::new(None),
        })
    }

    /// Without one a generated token lasts only for the session.
    pub fn set_token_saver(&self, saver: TokenSaver) {
        *self.saver.lock_unpoisoned() = Some(saver);
    }

    /// Call once at start-up, after [`Self::set_token_saver`].
    pub fn start_if_enabled(&self) {
        self.request(|state| state.wanted = state.prefs.enabled);
    }

    /// Turns the server on or off for this session; the stored setting is not changed.
    pub fn set_enabled(&self, on: bool) {
        self.request(|state| {
            state.wanted = on;
            state.failed = None;
        });
    }

    /// Settings edits: a changed `enabled` starts or stops the server, and a changed address,
    /// token or client limit restarts a running one. An empty token keeps the current one.
    pub fn set_prefs(&self, prefs: &ConnectorPrefs) {
        self.request(|state| {
            let mut next = prefs.clone();
            if next.token.is_empty() {
                next.token.clone_from(&state.prefs.token);
            }
            if next.enabled != state.prefs.enabled {
                state.wanted = next.enabled;
            }
            state.failed = None;
            state.prefs = next;
        });
    }

    /// The server was asked to run (it may still be starting, or have failed to).
    pub fn is_enabled(&self) -> bool {
        self.state.lock_unpoisoned().wanted
    }

    /// True while a start or stop is in progress.
    pub fn is_busy(&self) -> bool {
        self.state.lock_unpoisoned().busy
    }

    /// The running server's address, clients and drops; `None` when nothing listens.
    pub fn status(&self) -> Option<ConnectorStatus> {
        let state = self.state.lock_unpoisoned();
        state.running.as_ref().map(|r| r.handle.status())
    }

    /// Why the last start failed; empty when it did not.
    pub fn last_error(&self) -> String {
        self.state.lock_unpoisoned().last_error.clone()
    }

    /// The token clients must send; empty before the first start.
    pub fn token(&self) -> String {
        self.state.lock_unpoisoned().prefs.token.clone()
    }

    /// Fills the token into preferences that do not hold it yet, so saving them keeps it.
    pub fn keep_token(&self, prefs: &mut ConnectorPrefs) {
        if prefs.token.is_empty() {
            prefs.token = self.token();
        }
    }

    /// Waits for starts and stops to finish; false when `timeout` passed first.
    pub fn wait_settled(&self, timeout: Duration) -> bool {
        let state = self.state.lock_unpoisoned();
        let waited = self.settled.wait_timeout_while(state, timeout, |s| s.busy);
        !waited.unwrap_or_else(|p| p.into_inner()).1.timed_out()
    }

    /// Stops the server and waits for it, so clients see their streams end before the app exits.
    pub fn shutdown(&self) {
        self.set_enabled(false);
        if !self.wait_settled(SHUTDOWN_WAIT) {
            tracing::warn!("the connector did not stop in time");
        }
    }

    fn request(&self, change: impl FnOnce(&mut State)) {
        let mut state = self.state.lock_unpoisoned();
        change(&mut state);
        state.fill_token();
        if state.busy || !state.pending() {
            return;
        }
        let Some(service) = self.this.upgrade() else {
            return;
        };
        state.busy = true;
        drop(state);
        let spawned = std::thread::Builder::new()
            .name("om-connector-control".into())
            .spawn(move || service.follow_requests());
        if let Err(error) = spawned {
            let mut state = self.state.lock_unpoisoned();
            state.busy = false;
            state.fail(error.to_string());
        }
    }

    fn follow_requests(&self) {
        loop {
            let step = {
                let mut state = self.state.lock_unpoisoned();
                let step = state.next_step();
                state.busy = step.is_some();
                step
            };
            match step {
                Some(Step::Save(token)) => self.save(&token),
                Some(Step::Stop(running)) => running.handle.stop(),
                Some(Step::Start(config)) => self.start(config),
                None => break,
            }
        }
        self.settled.notify_all();
    }

    fn save(&self, token: &str) {
        if let Some(saver) = self.saver.lock_unpoisoned().as_ref() {
            if let Err(error) = saver(token) {
                tracing::warn!(%error, "connector token not saved");
            }
        }
    }

    fn start(&self, config: ConnectorConfig) {
        let video = video_source::feed(Arc::clone(&self.frames));
        let started = ConnectorServer::start(
            config.clone(),
            self.source(),
            self.feed.clone(),
            Some(video),
        );
        let mut state = self.state.lock_unpoisoned();
        match started {
            Ok(handle) => {
                state.running = Some(Running { handle, config });
                state.failed = None;
                state.last_error.clear();
            }
            Err(error) => {
                state.failed = Some(config);
                state.fail(error.to_string());
            }
        }
    }

    fn source(&self) -> SnapshotSource {
        let engine = Arc::clone(&self.engine);
        let tracks = Arc::clone(&self.tracks);
        Box::new(move || Some(source_state(&engine, &tracks)))
    }
}

/// One reading of the mixer: what the connector serves and the OSC output sends.
pub(crate) fn source_state(engine: &DjEngine, tracks: &TrackLookup) -> SourceState {
    let snapshot = engine.snapshot();
    let tracks = (0..engine.num_decks())
        .map(|d| track_of(engine, tracks, d, &snapshot))
        .collect();
    SourceState {
        engine: snapshot,
        tracks,
    }
}

/// The deck's beat grid wins over the library's BPM, as in the deck header.
fn track_of(
    engine: &DjEngine,
    tracks: &TrackLookup,
    deck: usize,
    snapshot: &EngineSnapshot,
) -> Option<TrackMeta> {
    let mut meta = tracks(deck)?;
    if let Some(grid) = engine.deck_control(deck).grid() {
        meta.bpm = Some(grid.bpm());
        meta.beat = snapshot.decks.get(deck).map(|d| BeatPosition {
            beat: grid.beat_at_frame(d.position_frames),
            beats_per_bar: grid.beats_per_bar().clamp(1, i32::from(u8::MAX)) as u8,
        });
    }
    Some(meta)
}

/// Lets the Connector page push edits into the service.
pub struct AppConnectorHost(pub Arc<ConnectorService>);

impl ConnectorHost for AppConnectorHost {
    fn apply(&mut self, prefs: &ConnectorPrefs) {
        self.0.set_prefs(prefs);
    }

    fn set_enabled(&mut self, on: bool) {
        self.0.set_enabled(on);
    }
}

impl ParamTarget for ConnectorService {
    fn set_param(&self, id: &ParamId, value: f64) -> bool {
        let ParamId::Connector(ConnectorParam::Enable) = id else {
            return false;
        };
        if value.is_finite() {
            self.set_enabled(value >= 0.5);
        }
        true
    }
}
