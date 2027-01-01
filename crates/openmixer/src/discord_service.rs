//! The built-in Discord bot in the app: the `discord.enable` target, the bot's lifecycle and its
//! token. The protocol is `om_discord`; the audio and track data come from the local connector,
//! which is switched on for the session when the bot starts.
//!
//! Keychain calls, starting and stopping can all block, so a short-lived helper thread does them
//! and follows the latest request; the window, MIDI and control threads only change flags. The
//! token never reaches preferences, a status, a log or an error message.

pub mod announce;
pub mod starter;
#[cfg(test)]
mod tests;

pub use starter::{BotEvents, BotRun, BotStarter, ConnectorEndpoint, NetworkStarter, RunningBot};

use crate::connector_service::ConnectorService;
use crate::secret_store::{MemoryStore, SecretStore};
use om_core::param_id::DiscordParam;
use om_core::sync::LockExt;
use om_core::{ParamId, ParamTarget};
use om_discord::config::is_snowflake;
use om_discord::{bot_user_id_from_token, invite_url, BotPhase, BotStatus, DiscordConfig};
use om_ui::preferences::DiscordPrefs;
use om_ui::settings::{
    DiscordHost, DISCORD_NEEDS_CONSENT, DISCORD_NEEDS_TOKEN, DISCORD_NEEDS_VOICE,
};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant};

/// The keychain account the bot token is stored under.
pub const TOKEN_KEY: &str = "discord-bot-token";
/// Far above any real token; keeps junk out of the keychain and the request headers.
const MAX_TOKEN_LEN: usize = 256;
const CONNECTOR_WAIT: Duration = Duration::from_secs(10);
const SHUTDOWN_WAIT: Duration = Duration::from_secs(5);

/// What the bot is doing, as the settings page shows it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DiscordPhase {
    /// Never started in this session.
    #[default]
    Off,
    Starting,
    Connecting,
    Joining,
    Streaming,
    Paused,
    Waiting,
    Reconnecting,
    Error,
    Stopped,
}

impl DiscordPhase {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Starting => "starting",
            Self::Connecting => "connecting",
            Self::Joining => "joining",
            Self::Streaming => "streaming",
            Self::Paused => "paused",
            Self::Waiting => "waiting",
            Self::Reconnecting => "reconnecting",
            Self::Error => "error",
            Self::Stopped => "stopped",
        }
    }
}

/// A snapshot for the settings page. Holds no token.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiscordStatus {
    /// Switched on for this session; it may be starting, or have failed.
    pub enabled: bool,
    /// The bot's threads are up.
    pub running: bool,
    /// A start, stop or keychain call is in progress.
    pub busy: bool,
    pub phase: DiscordPhase,
    /// Text for the current phase.
    pub message: String,
    /// Why it last failed (bot or keychain); empty when nothing did.
    pub last_error: String,
}

struct Running {
    handle: Box<dyn RunningBot>,
    /// What it was started with; a difference from the settings restarts it.
    config: DiscordConfig,
}

#[derive(Default)]
struct State {
    prefs: DiscordPrefs,
    wanted: bool,
    /// Something changed; the helper thread has to compare the bot with the settings again.
    dirty: bool,
    /// `None` until read from the store; `Some(None)` when there is none.
    token: Option<Option<String>>,
    read_wanted: bool,
    /// A token still to store (`Some`) or remove (`None`).
    write: Option<Option<String>>,
    running: Option<Running>,
    /// Numbers the runs, so that a stopped bot's last words are ignored.
    generation: u64,
    /// The last run that ended by itself.
    ended: u64,
    busy: bool,
    phase: DiscordPhase,
    message: String,
    error: String,
    keychain_error: String,
}

/// One piece of work for the helper thread.
enum Step {
    Write(Option<String>),
    Read,
    Stop(Box<dyn RunningBot>),
    Start(DiscordConfig, u64),
}

impl State {
    fn has_work(&self) -> bool {
        self.dirty || self.read_wanted || self.write.is_some()
    }

    /// Keychain work first, then a running bot that no longer matches stops before a new one.
    fn next_step(&mut self) -> Option<Step> {
        if let Some(write) = self.write.take() {
            return Some(Step::Write(write));
        }
        if std::mem::take(&mut self.read_wanted) && self.token.is_none() {
            return Some(Step::Read);
        }
        if !std::mem::take(&mut self.dirty) {
            return None;
        }
        let desired = self.wanted.then(|| self.requirements());
        if let Some(running) = &self.running {
            if matches!(&desired, Some(Ok(config)) if *config == running.config) {
                return None;
            }
            self.dirty = true;
            self.generation += 1;
            return self.running.take().map(|r| Step::Stop(r.handle));
        }
        match desired {
            None => self.stopped(),
            Some(Err(reason)) => self.fail(reason),
            Some(Ok(config)) => {
                self.generation += 1;
                self.show(DiscordPhase::Starting, "starting");
                return Some(Step::Start(config, self.generation));
            }
        }
        None
    }

    /// The config to run with, or what is missing.
    fn requirements(&self) -> Result<DiscordConfig, String> {
        if !self.prefs.consent {
            return Err(DISCORD_NEEDS_CONSENT.into());
        }
        let token = match &self.token {
            Some(Some(token)) => token.clone(),
            // Not read: say why rather than asking for a token that may be there.
            None if !self.keychain_error.is_empty() => return Err(self.keychain_error.clone()),
            _ => return Err(DISCORD_NEEDS_TOKEN.into()),
        };
        let config = DiscordConfig {
            token,
            voice_channel_id: self.prefs.voice_channel_id.clone(),
            announce_channel_id: self.prefs.announce_channel_id.clone(),
        };
        if !is_snowflake(&config.voice_channel_id) {
            return Err(DISCORD_NEEDS_VOICE.into());
        }
        config.validate().map_err(|e| e.to_string())?;
        Ok(config)
    }

    fn show(&mut self, phase: DiscordPhase, message: impl Into<String>) {
        self.phase = phase;
        self.message = message.into();
        if phase != DiscordPhase::Error {
            self.error.clear();
        }
    }

    fn fail(&mut self, reason: String) {
        tracing::warn!(%reason, "discord bot");
        self.error.clone_from(&reason);
        self.show(DiscordPhase::Error, reason);
    }

    fn stopped(&mut self) {
        if self.phase != DiscordPhase::Off {
            self.show(DiscordPhase::Stopped, "stopped");
        }
    }

    /// The bot's failure and the keychain's, so that neither hides the other.
    fn last_error(&self) -> String {
        match (self.error.as_str(), self.keychain_error.as_str()) {
            (error, "") => error.to_owned(),
            ("", keychain) => keychain.to_owned(),
            (error, keychain) if error == keychain => error.to_owned(),
            (error, keychain) => format!("{error}; {keychain}"),
        }
    }

    fn change(&mut self) {
        self.dirty = true;
        self.read_wanted |= self.wanted && self.token.is_none();
    }
}

/// The `discord.*` target plus the live settings and token.
pub struct DiscordBotService {
    this: Weak<DiscordBotService>,
    connector: Arc<ConnectorService>,
    store: Mutex<Arc<dyn SecretStore>>,
    starter: Arc<dyn BotStarter>,
    state: Mutex<State>,
    /// Signalled when the helper thread has nothing left to do.
    settled: Condvar,
}

impl DiscordBotService {
    /// Nothing is read or connected until [`Self::start_if_enabled`] or a request.
    pub fn new(
        connector: Arc<ConnectorService>,
        prefs: &DiscordPrefs,
        store: Arc<dyn SecretStore>,
    ) -> Arc<Self> {
        Self::with_starter(connector, prefs, store, Arc::new(NetworkStarter::default()))
    }

    pub fn with_starter(
        connector: Arc<ConnectorService>,
        prefs: &DiscordPrefs,
        store: Arc<dyn SecretStore>,
        starter: Arc<dyn BotStarter>,
    ) -> Arc<Self> {
        let state = State {
            prefs: prefs.clone(),
            ..State::default()
        };
        Arc::new_cyclic(|this| Self {
            this: this.clone(),
            connector,
            store: Mutex::new(store),
            starter,
            state: Mutex::new(state),
            settled: Condvar::new(),
        })
    }

    /// A service for tests and demo runs: the token lasts for the session only.
    pub fn in_memory(connector: Arc<ConnectorService>, prefs: &DiscordPrefs) -> Arc<Self> {
        Self::new(connector, prefs, Arc::new(MemoryStore::default()))
    }

    /// Where the token is kept from now on. Set once at start-up, before any request.
    pub fn set_store(&self, store: Arc<dyn SecretStore>) {
        *self.store.lock_unpoisoned() = store;
        self.state.lock_unpoisoned().token = None;
    }

    /// Call once at start-up. The keychain is only read when the bot is set to run.
    pub fn start_if_enabled(&self) {
        self.request(|state| {
            if state.prefs.enabled {
                state.wanted = true;
                state.change();
            }
        });
    }

    /// Turns the bot on or off for this session; the stored setting is not changed.
    pub fn set_enabled(&self, on: bool) {
        self.request(|state| {
            state.wanted = on;
            state.change();
        });
    }

    /// Settings edits: a changed `enabled` starts or stops the bot, and a changed consent or
    /// channel restarts or stops a running one.
    pub fn set_prefs(&self, prefs: &DiscordPrefs) {
        self.request(|state| {
            if *prefs == state.prefs {
                return;
            }
            if prefs.enabled != state.prefs.enabled {
                state.wanted = prefs.enabled;
            }
            state.prefs = prefs.clone();
            state.change();
        });
    }

    /// The bot was asked to run.
    pub fn is_enabled(&self) -> bool {
        self.state.lock_unpoisoned().wanted
    }

    /// True while a start, stop or keychain call is in progress.
    pub fn is_busy(&self) -> bool {
        self.state.lock_unpoisoned().busy
    }

    pub fn status(&self) -> DiscordStatus {
        let state = self.state.lock_unpoisoned();
        DiscordStatus {
            enabled: state.wanted,
            running: state.running.is_some(),
            busy: state.busy,
            phase: state.phase,
            message: state.message.clone(),
            last_error: state.last_error(),
        }
    }

    /// Reads the token from the store if that has not happened, waiting up to `timeout`.
    pub fn load_token(&self, timeout: Duration) {
        self.request(|state| state.read_wanted |= state.token.is_none());
        self.wait_settled(timeout);
    }

    /// False while the token has not been read yet (see [`Self::load_token`]).
    pub fn has_token(&self) -> bool {
        matches!(self.state.lock_unpoisoned().token, Some(Some(_)))
    }

    /// The page that adds the user's bot to a server; `None` without a token.
    pub fn invite_url(&self) -> Option<String> {
        let token = self.state.lock_unpoisoned().token.clone().flatten()?;
        bot_user_id_from_token(&token).map(|id| invite_url(&id))
    }

    /// Checks the token's shape and keeps it; the store is written by the helper thread, and a
    /// failure there shows in [`Self::status`]. The error never repeats the input.
    pub fn save_token(&self, token: &str) -> Result<(), String> {
        let token = checked_token(token)?;
        self.keep(Some(token.to_owned()));
        Ok(())
    }

    /// Forgets the token and removes it from the store; a running bot stops.
    pub fn clear_token(&self) {
        self.keep(None);
    }

    fn keep(&self, token: Option<String>) {
        self.request(|state| {
            state.token = Some(token.clone());
            state.write = Some(token);
            state.change();
        });
    }

    /// Waits for the helper thread to finish; false when `timeout` passed first.
    pub fn wait_settled(&self, timeout: Duration) -> bool {
        let state = self.state.lock_unpoisoned();
        let waited = self.settled.wait_timeout_while(state, timeout, |s| s.busy);
        !waited.unwrap_or_else(|p| p.into_inner()).1.timed_out()
    }

    /// Stops the bot and waits for it, so it leaves the voice channel before the app exits.
    pub fn shutdown(&self) {
        self.set_enabled(false);
        if !self.wait_settled(SHUTDOWN_WAIT) {
            tracing::warn!("the Discord bot did not stop in time");
        }
    }

    fn request(&self, change: impl FnOnce(&mut State)) {
        let mut state = self.state.lock_unpoisoned();
        change(&mut state);
        if state.busy || !state.has_work() {
            return;
        }
        let Some(service) = self.this.upgrade() else {
            return;
        };
        state.busy = true;
        drop(state);
        let spawned = std::thread::Builder::new()
            .name("om-discord-control".into())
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
                Some(Step::Write(token)) => self.write(token.as_deref()),
                Some(Step::Read) => self.read(),
                Some(Step::Stop(bot)) => bot.stop(),
                Some(Step::Start(config, run)) => self.start(config, run),
                None => break,
            }
        }
        self.settled.notify_all();
    }

    fn store(&self) -> Arc<dyn SecretStore> {
        Arc::clone(&self.store.lock_unpoisoned())
    }

    fn write(&self, token: Option<&str>) {
        let store = self.store();
        let written = match token {
            Some(token) => store.save(TOKEN_KEY, token).map_err(|e| {
                format!("the token is kept for this session only, the keychain refused it: {e}")
            }),
            None => store
                .delete(TOKEN_KEY)
                .map_err(|e| format!("the token could not be removed from the keychain: {e}")),
        };
        self.note_keychain(written.err());
    }

    fn read(&self) {
        let read = self.store().load(TOKEN_KEY);
        let error = match read {
            Ok(token) => {
                let mut state = self.state.lock_unpoisoned();
                // A token entered while we were reading is the newer one.
                state.token.get_or_insert(token);
                None
            }
            Err(e) => Some(format!("the system keychain could not be read: {e}")),
        };
        self.note_keychain(error);
    }

    fn note_keychain(&self, error: Option<String>) {
        if let Some(error) = &error {
            tracing::warn!(%error, "discord bot token");
        }
        self.state.lock_unpoisoned().keychain_error = error.unwrap_or_default();
    }

    fn start(&self, config: DiscordConfig, run: u64) {
        let connector = match self.connector_endpoint() {
            Ok(Some(endpoint)) => endpoint,
            // The request changed while we waited; the next step handles it.
            Ok(None) => return,
            Err(reason) => return self.state.lock_unpoisoned().fail(reason),
        };
        let started = self.starter.start(
            BotRun {
                config: config.clone(),
                connector,
            },
            self.events(run),
        );
        let mut state = self.state.lock_unpoisoned();
        match started {
            Ok(handle) if state.ended != run => state.running = Some(Running { handle, config }),
            Ok(_) => {}
            Err(reason) => state.fail(reason),
        }
    }

    /// Switches the connector on if needed and waits for it to listen. `Ok(None)` when a newer
    /// request arrived in the meantime.
    fn connector_endpoint(&self) -> Result<Option<ConnectorEndpoint>, String> {
        let connector = &self.connector;
        if !connector.is_enabled() || connector.status().is_none() {
            connector.set_enabled(true);
        }
        let deadline = Instant::now() + CONNECTOR_WAIT;
        loop {
            // Read before the status: once it is idle, the status is final.
            let busy = connector.is_busy();
            if let Some(status) = connector.status() {
                return Ok(Some(ConnectorEndpoint {
                    base_url: local_url(status.addr),
                    token: connector.token(),
                }));
            }
            if !busy || Instant::now() >= deadline {
                return Err(format!(
                    "the local connector did not start {}",
                    connector.last_error()
                )
                .trim_end()
                .to_owned());
            }
            if self.state.lock_unpoisoned().dirty {
                return Ok(None);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn events(&self, run: u64) -> BotEvents {
        let service = self.this.clone();
        let status = Arc::new(move |status: BotStatus| {
            if let Some(service) = service.upgrade() {
                service.report(run, status);
            }
        });
        let service = self.this.clone();
        let ended = Box::new(move |outcome: Result<(), String>| {
            if let Some(service) = service.upgrade() {
                service.finished(run, outcome);
            }
        });
        BotEvents { status, ended }
    }

    fn report(&self, run: u64, status: BotStatus) {
        let mut state = self.state.lock_unpoisoned();
        if state.generation != run {
            return;
        }
        let phase = match status.phase {
            BotPhase::Connecting => DiscordPhase::Connecting,
            BotPhase::JoiningVoice => DiscordPhase::Joining,
            BotPhase::Streaming => DiscordPhase::Streaming,
            BotPhase::Paused => DiscordPhase::Paused,
            BotPhase::Waiting => DiscordPhase::Waiting,
            BotPhase::Reconnecting => DiscordPhase::Reconnecting,
            BotPhase::Stopped => DiscordPhase::Stopped,
        };
        state.show(phase, status.message);
    }

    /// The bot ended by itself; it stays off until asked again.
    fn finished(&self, run: u64, outcome: Result<(), String>) {
        let mut state = self.state.lock_unpoisoned();
        if state.generation != run {
            return;
        }
        state.ended = run;
        // Dropped, not joined: this runs on the bot's own thread.
        state.running = None;
        match outcome {
            Ok(()) => state.stopped(),
            Err(reason) => state.fail(reason),
        }
    }
}

fn checked_token(token: &str) -> Result<&str, String> {
    let token = token.trim();
    let shaped = !token.is_empty()
        && token.len() <= MAX_TOKEN_LEN
        && token.chars().all(|c| c.is_ascii_graphic())
        && bot_user_id_from_token(token).is_some();
    if shaped {
        Ok(token)
    } else {
        Err("that is not a bot token; copy it from the Bot page of the Developer Portal".into())
    }
}

/// The connector's address as seen from this machine: "listen everywhere" means loopback.
fn local_url(addr: SocketAddr) -> String {
    let ip = match addr.ip() {
        IpAddr::V4(ip) if ip.is_unspecified() => Ipv4Addr::LOCALHOST.into(),
        IpAddr::V6(ip) if ip.is_unspecified() => Ipv6Addr::LOCALHOST.into(),
        ip => ip,
    };
    format!("http://{}", SocketAddr::new(ip, addr.port()))
}

/// Lets the Discord page push edits into the service.
pub struct AppDiscordHost(pub Arc<DiscordBotService>);

impl DiscordHost for AppDiscordHost {
    fn apply(&mut self, prefs: &DiscordPrefs) {
        self.0.set_prefs(prefs);
    }

    fn set_enabled(&mut self, on: bool) {
        self.0.set_enabled(on);
    }

    fn has_token(&self) -> bool {
        self.0.has_token()
    }

    fn save_token(&mut self, token: &str) -> Result<(), String> {
        self.0.save_token(token)
    }

    fn clear_token(&mut self) {
        self.0.clear_token();
    }
}

impl ParamTarget for DiscordBotService {
    fn set_param(&self, id: &ParamId, value: f64) -> bool {
        let ParamId::Discord(DiscordParam::Enable) = id else {
            return false;
        };
        if value.is_finite() {
            self.set_enabled(value >= 0.5);
        }
        true
    }
}
