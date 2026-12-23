//! The bot's life: log in, join the voice channel, stream, and come back after a dropped link.

use crate::config::DiscordConfig;
use crate::gateway::{GatewayEvent, GatewaySession, DEFAULT_GATEWAY_URL};
use crate::rest::{self, DEFAULT_API_BASE};
use crate::stream::Pacer;
use crate::util::{cancellable, check_stop, wait_for};
use crate::voice::{voice_url, VoiceParams, VoiceSession};
use crate::DiscordError;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

const STEP_TIMEOUT: Duration = Duration::from_secs(10);
const BACKOFF: [u64; 3] = [1, 5, 15];
// A connection that lasted this long starts the backoff over.
const STABLE: Duration = Duration::from_secs(30);
const VOICE_CHANNEL: u8 = 2;
const STAGE_CHANNEL: u8 = 13;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotPhase {
    Connecting,
    JoiningVoice,
    Streaming,
    Reconnecting,
    Stopped,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotStatus {
    pub phase: BotPhase,
    /// Text for the user; never holds a token.
    pub message: String,
}

/// Where the bot connects. The default is Discord itself; tests point it at local mocks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotEndpoints {
    pub api_base: String,
    pub gateway_url: String,
    /// Replaces the endpoint Discord names for the voice server.
    pub voice_ws_override: Option<String>,
}

impl Default for BotEndpoints {
    fn default() -> Self {
        Self {
            api_base: DEFAULT_API_BASE.into(),
            gateway_url: DEFAULT_GATEWAY_URL.into(),
            voice_ws_override: None,
        }
    }
}

/// Runs until `stop` is set or the audio source ends (`Ok`), or until a failure that retrying cannot
/// fix (`Err`). Blocks, so give it its own thread. `packets` are 20 ms Opus packets; while the bot
/// is not streaming they are discarded.
pub fn run_bot(
    config: DiscordConfig,
    packets: Receiver<Vec<u8>>,
    stop: Arc<AtomicBool>,
    status: Arc<dyn Fn(BotStatus) + Send + Sync>,
    endpoints: BotEndpoints,
) -> Result<(), DiscordError> {
    let mut bot = Bot {
        config,
        packets,
        stop,
        status,
        endpoints,
        guild_id: None,
        resume: None,
        joined: false,
        streaming_since: None,
    };
    let result = bot.run();
    let message = match &result {
        Ok(()) => "stopped".to_string(),
        Err(error) => error.to_string(),
    };
    bot.report(BotPhase::Stopped, message);
    result
}

/// What it takes to resume a gateway session.
struct Resume {
    url: String,
    session_id: String,
    user_id: String,
    seq: Option<u64>,
}

struct VoiceServer {
    token: String,
    endpoint: String,
}

/// Why streaming ended without an error.
enum StreamEnd {
    SourceEnded,
    ServerMoved(VoiceServer),
}

struct Bot {
    config: DiscordConfig,
    packets: Receiver<Vec<u8>>,
    stop: Arc<AtomicBool>,
    status: Arc<dyn Fn(BotStatus) + Send + Sync>,
    endpoints: BotEndpoints,
    guild_id: Option<String>,
    resume: Option<Resume>,
    // Set once a voice join was asked for, on any gateway session.
    joined: bool,
    streaming_since: Option<Instant>,
}

impl Bot {
    fn report(&self, phase: BotPhase, message: impl Into<String>) {
        let message = message.into();
        tracing::info!(?phase, %message, "discord bot");
        (self.status)(BotStatus { phase, message });
    }

    fn run(&mut self) -> Result<(), DiscordError> {
        self.config.validate()?;
        let mut failures = 0;
        loop {
            let error = match self.session() {
                Ok(()) | Err(DiscordError::Stopped) => return Ok(()),
                Err(error) if error.is_fatal() => return Err(error),
                Err(error) => error,
            };
            if self
                .streaming_since
                .take()
                .is_some_and(|t| t.elapsed() >= STABLE)
            {
                failures = 0;
            }
            tracing::warn!(%error, "discord connection lost");
            self.report(BotPhase::Reconnecting, error.to_string());
            let delay = BACKOFF[failures.min(BACKOFF.len() - 1)];
            failures += 1;
            if self.back_off(Duration::from_secs(delay)).is_err() {
                return Ok(());
            }
        }
    }

    fn back_off(&self, delay: Duration) -> Result<(), DiscordError> {
        let end = Instant::now() + delay;
        while Instant::now() < end {
            check_stop(&self.stop)?;
            // Old audio is worthless; do not let it pile up.
            while self.packets.try_recv().is_ok() {}
            thread::sleep(Duration::from_millis(50));
        }
        Ok(())
    }

    // One gateway connection, from login until it fails or the bot is told to stop.
    fn session(&mut self) -> Result<(), DiscordError> {
        self.report(BotPhase::Connecting, "connecting to Discord");
        let guild = self.guild()?;
        let (mut gateway, mut identity) = self.log_in()?;
        let result = self.voice_loop(&mut gateway, &identity, &guild);
        identity.seq = gateway.seq();
        match &result {
            // Dropped without a close frame, so the session stays resumable.
            Err(error) if !error.is_fatal() => self.resume = Some(identity),
            // Done for good: leave the channel now, not when Discord notices we are gone.
            _ => {
                let _ = gateway.voice_state_update(&guild, None);
                gateway.close();
            }
        }
        result
    }

    fn guild(&mut self) -> Result<String, DiscordError> {
        if let Some(guild) = &self.guild_id {
            return Ok(guild.clone());
        }
        let client = rest::Client::new(&self.config.token, &self.endpoints.api_base);
        let id = self.config.voice_channel_id.clone();
        let channel = cancellable(&self.stop, move || client.channel(&id))?;
        if channel.kind != VOICE_CHANNEL && channel.kind != STAGE_CHANNEL {
            return Err(DiscordError::InvalidConfig(
                "the voice channel id is not a voice channel",
            ));
        }
        let guild = channel.guild_id.ok_or(DiscordError::InvalidConfig(
            "the voice channel is not in a server",
        ))?;
        self.guild_id = Some(guild.clone());
        Ok(guild)
    }

    fn log_in(&mut self) -> Result<(GatewaySession, Resume), DiscordError> {
        // Taken, so that a failed resume falls back to a fresh login next time.
        let resume = self.resume.take();
        let url = match &resume {
            Some(resume) => resume.url.clone(),
            None => self.endpoints.gateway_url.clone(),
        };
        let mut gateway = cancellable(&self.stop, move || GatewaySession::connect(&url))?;
        self.wait_gateway(&mut gateway, "the gateway greeting", |event| {
            matches!(event, GatewayEvent::Hello { .. }).then_some(())
        })?;
        match resume {
            Some(resume) => self.log_in_again(gateway, resume),
            None => self.identify(gateway),
        }
    }

    fn identify(
        &self,
        mut gateway: GatewaySession,
    ) -> Result<(GatewaySession, Resume), DiscordError> {
        gateway.identify(&self.config.token)?;
        let identity = self.wait_gateway(&mut gateway, "login", |event| match event {
            GatewayEvent::Ready {
                user_id,
                session_id,
                resume_url,
            } => Some(Resume {
                url: resume_url,
                session_id,
                user_id,
                seq: None,
            }),
            _ => None,
        })?;
        Ok((gateway, identity))
    }

    fn log_in_again(
        &self,
        mut gateway: GatewaySession,
        resume: Resume,
    ) -> Result<(GatewaySession, Resume), DiscordError> {
        gateway.resume(&self.config.token, &resume.session_id, resume.seq)?;
        self.wait_gateway(&mut gateway, "the resumed session", |event| {
            (event == GatewayEvent::Resumed).then_some(())
        })?;
        Ok((gateway, resume))
    }

    fn wait_gateway<T>(
        &self,
        gateway: &mut GatewaySession,
        what: &'static str,
        mut wanted: impl FnMut(GatewayEvent) -> Option<T>,
    ) -> Result<T, DiscordError> {
        wait_for(&self.stop, STEP_TIMEOUT, what, || {
            while let Some(event) = gateway.poll()? {
                usable(&event)?;
                if let Some(value) = wanted(event) {
                    return Ok(Some(value));
                }
            }
            Ok(None)
        })
    }

    fn voice_loop(
        &mut self,
        gateway: &mut GatewaySession,
        identity: &Resume,
        guild: &str,
    ) -> Result<(), DiscordError> {
        self.report(BotPhase::JoiningVoice, "joining the voice channel");
        // Discord only sends new voice details when our voice state changes.
        if std::mem::replace(&mut self.joined, true) {
            gateway.voice_state_update(guild, None)?;
        }
        gateway.voice_state_update(guild, Some(&self.config.voice_channel_id))?;
        let (session_id, mut server) = self.await_voice(gateway, &identity.user_id, guild)?;
        loop {
            let params = self.voice_params(identity, guild, &session_id, &server);
            let mut voice = VoiceSession::connect(&params, &self.stop)?;
            self.report(BotPhase::Streaming, "streaming to the voice channel");
            self.streaming_since.get_or_insert_with(Instant::now);
            let end = self.stream(gateway, &mut voice, guild);
            voice.close();
            match end? {
                StreamEnd::SourceEnded => return Ok(()),
                StreamEnd::ServerMoved(next) => server = next,
            }
        }
    }

    // Both updates are needed, in either order.
    fn await_voice(
        &self,
        gateway: &mut GatewaySession,
        user_id: &str,
        guild: &str,
    ) -> Result<(String, VoiceServer), DiscordError> {
        let (mut session, mut server) = (None, None);
        let what = "Discord to let the bot into the voice channel (check its Connect permission)";
        self.wait_gateway(gateway, what, |event| {
            match event {
                GatewayEvent::VoiceState {
                    user_id: user,
                    channel_id,
                    session_id,
                    ..
                } if user == user_id
                    && channel_id.as_deref() == Some(&self.config.voice_channel_id) =>
                {
                    session = Some(session_id);
                }
                other => server = voice_server(other, guild).or(server.take()),
            }
            if session.is_none() || server.is_none() {
                return None;
            }
            session.take().zip(server.take())
        })
    }

    fn voice_params(
        &self,
        identity: &Resume,
        guild: &str,
        session_id: &str,
        server: &VoiceServer,
    ) -> VoiceParams {
        let endpoint = self.endpoints.voice_ws_override.as_ref();
        VoiceParams {
            url: voice_url(endpoint.unwrap_or(&server.endpoint)),
            guild_id: guild.to_string(),
            channel_id: self.config.voice_channel_id.clone(),
            user_id: identity.user_id.clone(),
            session_id: session_id.to_string(),
            token: server.token.clone(),
        }
    }

    fn stream(
        &self,
        gateway: &mut GatewaySession,
        voice: &mut VoiceSession,
        guild: &str,
    ) -> Result<StreamEnd, DiscordError> {
        let mut pacer = Pacer::new();
        loop {
            check_stop(&self.stop)?;
            // Gateway first: a moved server must be seen before the old one's close.
            while let Some(event) = gateway.poll()? {
                usable(&event)?;
                if let Some(server) = voice_server(event, guild) {
                    return Ok(StreamEnd::ServerMoved(server));
                }
            }
            voice.poll()?;
            pacer.tick(&self.packets, voice)?;
            if pacer.finished() {
                return Ok(StreamEnd::SourceEnded);
            }
            thread::sleep(
                pacer
                    .until_next()
                    .clamp(Duration::from_millis(1), Duration::from_millis(5)),
            );
        }
    }
}

// Events that end this connection.
fn usable(event: &GatewayEvent) -> Result<(), DiscordError> {
    match event {
        GatewayEvent::Reconnect => Err(DiscordError::Network(
            "Discord asked the bot to reconnect".into(),
        )),
        GatewayEvent::InvalidSession { .. } => Err(DiscordError::Network(
            "the Discord session is no longer valid".into(),
        )),
        _ => Ok(()),
    }
}

fn voice_server(event: GatewayEvent, guild: &str) -> Option<VoiceServer> {
    match event {
        GatewayEvent::VoiceServer {
            guild_id,
            token,
            endpoint: Some(endpoint),
        } if guild_id == guild => Some(VoiceServer { token, endpoint }),
        _ => None,
    }
}
