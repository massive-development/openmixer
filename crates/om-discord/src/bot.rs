//! The bot's life: log in, join the voice channel, stream, and come back after a dropped link. A
//! dropped voice or gateway link is resumed, and a bot moved to another channel carries on there.

use crate::commands::{definitions, Interaction};
use crate::config::{is_snowflake, DiscordConfig};
use crate::gateway::{GatewayEvent, GatewaySession, DEFAULT_GATEWAY_URL};
use crate::link::{await_event, GatewayLink, Ticket, STEP_TIMEOUT};
use crate::rest::{self, DEFAULT_API_BASE};
use crate::stream::Pacer;
use crate::util::{cancellable, check_stop, pause, wait_for};
use crate::voice::{resumable, unexplained, voice_url, VoiceParams, VoiceSession, DISCONNECTED};
use crate::DiscordError;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

const BACKOFF: [u64; 3] = [1, 5, 15];
// A connection that lasted this long starts the backoff over.
const STABLE: Duration = Duration::from_secs(30);
// How long Discord has to say where a moved bot went.
const MOVE_TIMEOUT: Duration = Duration::from_secs(3);
// Resumes in a row before joining afresh, in case the link "resumes" without ever working.
const MAX_RESUMES: u32 = 3;
const VOICE_CHANNEL: u8 = 2;
const STAGE_CHANNEL: u8 = 13;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotPhase {
    Connecting,
    JoiningVoice,
    Streaming,
    Paused,
    Waiting,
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
        channel: config.voice_channel_id.clone(),
        config,
        packets,
        stop,
        status,
        endpoints,
        guild_id: None,
        resume: None,
        joined: false,
        want_voice: true,
        paused: false,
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
    /// Someone moved the bot to another voice channel.
    Moved(Place),
    /// An admin asked the bot to leave voice.
    Left,
    /// The voice connection failed; the gateway is still fine.
    VoiceLost(DiscordError),
    /// Discord closed the voice connection and the gateway said nothing about why.
    Unexplained(DiscordError),
}

/// How the bot's time in voice ended.
enum VoiceLoopEnd {
    SourceEnded,
    Left,
}

/// What `await_voice` learned.
enum AwaitVoice {
    Ready {
        session: String,
        server: VoiceServer,
    },
    Left,
}

/// A voice channel and the voice session the bot has in it.
struct Place {
    channel: String,
    session_id: String,
}

/// Where the bot's own voice state went.
enum Whereabouts {
    Moved(Place),
    Removed,
}

/// What the gateway said after the voice connection closed.
enum Departure {
    Voice(Whereabouts),
    NewServer(VoiceServer),
}

/// Allows `limit` tries in a row; a stable stretch starts the count again.
struct Budget {
    limit: u32,
    count: u32,
    last: Option<Instant>,
}

impl Budget {
    fn new(limit: u32) -> Self {
        Self {
            limit,
            count: 0,
            last: None,
        }
    }

    fn allow(&mut self) -> bool {
        if self.last.is_some_and(|t| t.elapsed() >= STABLE) {
            self.count = 0;
        }
        self.count += 1;
        self.last = Some(Instant::now());
        self.count <= self.limit
    }
}

struct Bot {
    config: DiscordConfig,
    packets: Receiver<Vec<u8>>,
    stop: Arc<AtomicBool>,
    status: Arc<dyn Fn(BotStatus) + Send + Sync>,
    endpoints: BotEndpoints,
    guild_id: Option<String>,
    // The configured voice channel until someone moves or redirects the bot.
    channel: String,
    resume: Option<Resume>,
    // Set once a voice join was asked for, on any gateway session.
    joined: bool,
    // Whether the bot should be in voice; /leave clears it until /join sets it again.
    want_voice: bool,
    // Whether an admin paused the audio with /stream off.
    paused: bool,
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
            // Old audio is worthless; do not let it pile up.
            while self.packets.try_recv().is_ok() {}
            pause(&self.stop, Duration::from_millis(50))?;
        }
        Ok(())
    }

    // One gateway session, from login until it fails or the bot is told to stop.
    fn session(&mut self) -> Result<(), DiscordError> {
        self.report(BotPhase::Connecting, "connecting to Discord");
        let guild = self.guild()?;
        let (gateway, mut identity) = self.log_in()?;
        let ticket = Ticket {
            url: identity.url.clone(),
            token: self.config.token.clone(),
            session_id: identity.session_id.clone(),
        };
        let mut link = GatewayLink::new(gateway, ticket);
        self.register_commands(&identity.user_id, &guild);
        let result = self.control_loop(&mut link, &identity, &guild);
        identity.seq = link.session.seq();
        match &result {
            // Discord will not take this session back: log in afresh.
            Err(DiscordError::SessionEnded) => {}
            // Dropped without a close frame, so the session stays resumable.
            Err(error) if !error.is_fatal() => self.resume = Some(identity),
            // Done for good: leave the channel now, not when Discord notices we are gone.
            _ => {
                let _ = link.session.voice_state_update(&guild, None);
                link.session.close();
            }
        }
        result
    }

    // Registers the admin slash commands on the bot's single server; a failure is not fatal.
    fn register_commands(&self, application_id: &str, guild: &str) {
        let client = rest::Client::new(&self.config.token, &self.endpoints.api_base);
        let (application_id, guild) = (application_id.to_string(), guild.to_string());
        let result = cancellable(&self.stop, move || {
            client.register_commands(&application_id, &guild, &definitions())
        });
        match result {
            Ok(()) => tracing::info!("discord slash commands registered"),
            Err(DiscordError::Stopped) => {}
            Err(error) => tracing::warn!(%error, "discord slash commands not registered"),
        }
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

    // Stays on the gateway while in voice and after /leave, waiting for the next command.
    fn control_loop(
        &mut self,
        link: &mut GatewayLink,
        identity: &Resume,
        guild: &str,
    ) -> Result<(), DiscordError> {
        loop {
            if self.want_voice {
                match self.voice_loop(link, identity, guild)? {
                    VoiceLoopEnd::SourceEnded => return Ok(()),
                    VoiceLoopEnd::Left => {}
                }
            }
            if !self.want_voice {
                self.report(
                    BotPhase::Waiting,
                    "left the voice channel; use /join to come back",
                );
                self.await_commands(link, guild)?;
            }
        }
    }

    // Connected but out of voice: handles commands and heartbeats until /join.
    fn await_commands(&mut self, link: &mut GatewayLink, guild: &str) -> Result<(), DiscordError> {
        while !self.want_voice {
            check_stop(&self.stop)?;
            // Audio from while the bot was away is stale.
            while self.packets.try_recv().is_ok() {}
            if self.poll_gateway(link, guild)?.is_some() {
                continue;
            }
            thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    }

    // The next gateway event, answering any slash commands that arrive before it.
    fn poll_gateway(
        &mut self,
        link: &mut GatewayLink,
        guild: &str,
    ) -> Result<Option<GatewayEvent>, DiscordError> {
        loop {
            let Some(event) = link.poll()? else {
                return Ok(None);
            };
            match event {
                GatewayEvent::Interaction(interaction) => {
                    self.on_interaction(interaction, link, guild);
                }
                other => return Ok(Some(other)),
            }
        }
    }

    fn on_interaction(&mut self, interaction: Interaction, link: &mut GatewayLink, guild: &str) {
        let reply = self.command_reply(&interaction, link, guild);
        self.reply(&interaction, &reply);
    }

    fn command_reply(
        &mut self,
        interaction: &Interaction,
        link: &mut GatewayLink,
        guild: &str,
    ) -> String {
        if !interaction.is_admin() {
            return "Only server managers can use this command.".into();
        }
        if interaction.guild_id.as_deref() != Some(guild) {
            return "This bot is set up for a different server.".into();
        }
        match interaction.command.as_str() {
            "join" => self.join_command(interaction, link, guild),
            "leave" => {
                if !self.want_voice {
                    "The bot is not in a voice channel.".into()
                } else {
                    self.want_voice = false;
                    self.paused = false;
                    "Leaving the voice channel.".into()
                }
            }
            "stream" => {
                if !self.want_voice {
                    return "The bot is not in a voice channel. Use /join first.".into();
                }
                match interaction.stream_state.as_deref().unwrap_or("on") {
                    "on" => {
                        if self.paused {
                            self.paused = false;
                            self.report(BotPhase::Streaming, "streaming to the voice channel");
                        }
                        "Streaming the mix.".into()
                    }
                    "off" => {
                        if !self.paused {
                            self.paused = true;
                            self.report(BotPhase::Paused, "streaming paused");
                        }
                        "Streaming paused.".into()
                    }
                    _ => "Use /stream on or /stream off.".into(),
                }
            }
            "status" => {
                if !self.want_voice {
                    format!(
                        "Not in a voice channel (default <#{}>). Use /join.",
                        self.config.voice_channel_id
                    )
                } else if self.paused {
                    format!(
                        "Streaming is paused in <#{}>. Use /stream on to resume.",
                        self.channel
                    )
                } else {
                    format!("Streaming to <#{}>.", self.channel)
                }
            }
            _ => "Unknown command.".into(),
        }
    }

    fn join_command(
        &mut self,
        interaction: &Interaction,
        link: &mut GatewayLink,
        guild: &str,
    ) -> String {
        let target = match &interaction.channel {
            Some(channel) if is_snowflake(channel) => channel.clone(),
            Some(_) => return "That is not a valid voice channel ID.".into(),
            None => self.config.voice_channel_id.clone(),
        };
        if !self.want_voice {
            self.channel = target.clone();
            self.paused = false;
            self.want_voice = true;
            return format!("Joining <#{target}>.");
        }
        if target == self.channel {
            return format!("Already in <#{target}>.");
        }
        self.channel = target.clone();
        self.paused = false;
        if let Err(error) = link.session.voice_state_update(guild, Some(&target)) {
            tracing::warn!(%error, "discord voice move failed");
            return "Could not ask Discord to switch channels.".into();
        }
        format!("Switching to <#{target}>.")
    }

    fn reply(&self, interaction: &Interaction, content: &str) {
        let client = rest::Client::new(&self.config.token, &self.endpoints.api_base);
        let (id, token, content) = (
            interaction.id.clone(),
            interaction.token.clone(),
            content.to_owned(),
        );
        let spawned = thread::Builder::new()
            .name("om-discord-reply".into())
            .spawn(move || {
                if let Err(error) = client.respond_interaction(&id, &token, &content) {
                    tracing::warn!(%error, "Discord command reply not sent");
                }
            });
        if let Err(error) = spawned {
            tracing::warn!(%error, "Discord command reply thread failed");
        }
    }

    fn wait_gateway<T>(
        &self,
        gateway: &mut GatewaySession,
        what: &'static str,
        wanted: impl FnMut(GatewayEvent) -> Option<T>,
    ) -> Result<T, DiscordError> {
        await_event(&self.stop, gateway, what, wanted)
    }

    fn voice_loop(
        &mut self,
        link: &mut GatewayLink,
        identity: &Resume,
        guild: &str,
    ) -> Result<VoiceLoopEnd, DiscordError> {
        self.report(BotPhase::JoiningVoice, "joining the voice channel");
        // Discord only sends new voice details when our voice state changes.
        let rejoin = std::mem::replace(&mut self.joined, true);
        let (mut session_id, mut server) = match self.join_voice(link, identity, guild, rejoin)? {
            AwaitVoice::Ready { session, server } => (session, server),
            AwaitVoice::Left => {
                self.leave_voice(link, guild)?;
                return Ok(VoiceLoopEnd::Left);
            }
        };
        let mut rejoins = Budget::new(1);
        loop {
            if !self.want_voice {
                self.leave_voice(link, guild)?;
                return Ok(VoiceLoopEnd::Left);
            }
            let params = self.voice_params(identity, guild, &session_id, &server);
            let mut voice = VoiceSession::connect(&params, &self.stop)?;
            if self.paused {
                self.report(BotPhase::Paused, "streaming paused");
            } else {
                self.report(BotPhase::Streaming, "streaming to the voice channel");
                self.streaming_since.get_or_insert_with(Instant::now);
            }
            let end = self.stream_resuming(link, &mut voice, &params)?;
            voice.close();
            match end {
                StreamEnd::SourceEnded => return Ok(VoiceLoopEnd::SourceEnded),
                StreamEnd::Left => {
                    self.leave_voice(link, guild)?;
                    return Ok(VoiceLoopEnd::Left);
                }
                StreamEnd::ServerMoved(next) => server = next,
                StreamEnd::Moved(place) => {
                    let message = "moved to another voice channel; following";
                    self.report(BotPhase::JoiningVoice, message);
                    self.channel = place.channel;
                    session_id = place.session_id;
                    server = self.server_after_move(link, guild)?.unwrap_or(server);
                }
                StreamEnd::VoiceLost(error) => return Err(error),
                StreamEnd::Unexplained(error) if !rejoins.allow() => return Err(error),
                StreamEnd::Unexplained(error) => {
                    let message = "the voice connection closed; joining again";
                    self.report(BotPhase::JoiningVoice, message);
                    (session_id, server) = match self.join_voice(link, identity, guild, true) {
                        // Discord does not let the bot back in: the close meant it.
                        Ok(AwaitVoice::Ready { session, server }) => (session, server),
                        Ok(AwaitVoice::Left) => {
                            self.leave_voice(link, guild)?;
                            return Ok(VoiceLoopEnd::Left);
                        }
                        Err(DiscordError::Timeout(_)) => return Err(error),
                        Err(other) => return Err(other),
                    };
                }
            }
        }
    }

    fn join_voice(
        &mut self,
        link: &mut GatewayLink,
        identity: &Resume,
        guild: &str,
        leave_first: bool,
    ) -> Result<AwaitVoice, DiscordError> {
        if leave_first {
            link.session.voice_state_update(guild, None)?;
        }
        link.session
            .voice_state_update(guild, Some(&self.channel))?;
        self.await_voice(link, &identity.user_id, guild)
    }

    // Leaves voice at the bot's request, staying on the gateway for the next command.
    fn leave_voice(&mut self, link: &mut GatewayLink, guild: &str) -> Result<(), DiscordError> {
        link.session.voice_state_update(guild, None)?;
        self.joined = false;
        self.paused = false;
        self.streaming_since = None;
        Ok(())
    }

    // Streams, resuming the voice connection when only its link was lost.
    fn stream_resuming(
        &mut self,
        link: &mut GatewayLink,
        voice: &mut VoiceSession,
        params: &VoiceParams,
    ) -> Result<StreamEnd, DiscordError> {
        let mut resumes = Budget::new(MAX_RESUMES);
        loop {
            let error = match self.stream(link, voice, params)? {
                StreamEnd::VoiceLost(error) => error,
                end => return Ok(end),
            };
            if unexplained(&error) {
                return self.after_disconnect(link, params, error);
            }
            if !resumable(&error) || !resumes.allow() {
                return Ok(StreamEnd::VoiceLost(error));
            }
            tracing::warn!(%error, "discord voice link lost");
            self.report(BotPhase::Reconnecting, "resuming the voice connection");
            match voice.resume(params, &self.stop) {
                Ok(()) => {
                    if self.paused {
                        self.report(BotPhase::Paused, "streaming paused");
                    } else {
                        self.report(BotPhase::Streaming, "streaming to the voice channel");
                    }
                }
                Err(failed) if unexplained(&failed) => {
                    return self.after_disconnect(link, params, failed);
                }
                Err(failed) if failed.is_fatal() => return Err(failed),
                // Discord would not take the session back: join afresh.
                Err(failed) => return Ok(StreamEnd::VoiceLost(failed)),
            }
        }
    }

    // A move, a new voice server and a kick all close the link the same way; ask the gateway.
    fn after_disconnect(
        &mut self,
        link: &mut GatewayLink,
        params: &VoiceParams,
        error: DiscordError,
    ) -> Result<StreamEnd, DiscordError> {
        let found = loop {
            let found =
                self.wait_briefly(link, &params.guild_id, "the bot's voice state", |event| {
                    whereabouts(&event, params)
                        .map(Departure::Voice)
                        .or_else(|| voice_server(event, &params.guild_id).map(Departure::NewServer))
                })?;
            // A gateway that is away replays the answer once it is back.
            if found.is_some() || !link.is_down() {
                break found;
            }
        };
        match found {
            Some(Departure::NewServer(server)) => Ok(StreamEnd::ServerMoved(server)),
            Some(Departure::Voice(Whereabouts::Moved(place))) => Ok(StreamEnd::Moved(place)),
            Some(Departure::Voice(Whereabouts::Removed)) => Err(removed()),
            None => Ok(StreamEnd::Unexplained(error)),
        }
    }

    // Discord names the voice server again after a move; without that the old one still serves.
    fn server_after_move(
        &mut self,
        link: &mut GatewayLink,
        guild: &str,
    ) -> Result<Option<VoiceServer>, DiscordError> {
        self.wait_briefly(link, guild, "the new voice server", |event| {
            voice_server(event, guild)
        })
    }

    // Like `wait_gateway`, but silence is an answer rather than a failure.
    fn wait_briefly<T>(
        &mut self,
        link: &mut GatewayLink,
        guild: &str,
        what: &'static str,
        mut wanted: impl FnMut(GatewayEvent) -> Option<T>,
    ) -> Result<Option<T>, DiscordError> {
        let stop = Arc::clone(&self.stop);
        let found = wait_for(&stop, MOVE_TIMEOUT, what, || {
            while let Some(event) = self.poll_gateway(link, guild)? {
                if let Some(value) = wanted(event) {
                    return Ok(Some(value));
                }
            }
            Ok(None)
        });
        match found {
            Ok(value) => Ok(Some(value)),
            Err(DiscordError::Timeout(_)) => Ok(None),
            Err(other) => Err(other),
        }
    }

    // Both updates are needed, in either order.
    fn await_voice(
        &mut self,
        link: &mut GatewayLink,
        user_id: &str,
        guild: &str,
    ) -> Result<AwaitVoice, DiscordError> {
        let stop = Arc::clone(&self.stop);
        let what = "Discord to let the bot into the voice channel (check its Connect permission)";
        let mut session = None;
        let mut server = None;
        wait_for(&stop, STEP_TIMEOUT, what, || {
            while let Some(event) = self.poll_gateway(link, guild)? {
                if !self.want_voice {
                    return Ok(Some(AwaitVoice::Left));
                }
                match event {
                    GatewayEvent::VoiceState {
                        user_id: user,
                        channel_id,
                        session_id,
                        ..
                    } if user == user_id && channel_id.as_deref() == Some(&self.channel) => {
                        session = Some(session_id);
                    }
                    other => {
                        if let Some(found) = voice_server(other, guild) {
                            server = Some(found);
                        }
                    }
                }
                if session.is_some() && server.is_some() {
                    if let (Some(session), Some(server)) = (session.take(), server.take()) {
                        return Ok(Some(AwaitVoice::Ready { session, server }));
                    }
                }
            }
            if !self.want_voice {
                return Ok(Some(AwaitVoice::Left));
            }
            Ok(None)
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
            channel_id: self.channel.clone(),
            user_id: identity.user_id.clone(),
            session_id: session_id.to_string(),
            token: server.token.clone(),
        }
    }

    fn stream(
        &mut self,
        link: &mut GatewayLink,
        voice: &mut VoiceSession,
        params: &VoiceParams,
    ) -> Result<StreamEnd, DiscordError> {
        let mut pacer = Pacer::new();
        loop {
            check_stop(&self.stop)?;
            // Gateway first: a moved bot or server must be seen before the old link's close.
            while let Some(event) = self.poll_gateway(link, &params.guild_id)? {
                if !self.want_voice {
                    return Ok(StreamEnd::Left);
                }
                match whereabouts(&event, params) {
                    Some(Whereabouts::Moved(place)) => return Ok(StreamEnd::Moved(place)),
                    Some(Whereabouts::Removed) => return Err(removed()),
                    None => {}
                }
                if let Some(server) = voice_server(event, &params.guild_id) {
                    return Ok(StreamEnd::ServerMoved(server));
                }
            }
            if !self.want_voice {
                return Ok(StreamEnd::Left);
            }
            let ticked = if self.paused {
                voice
                    .poll()
                    .and_then(|()| pacer.pause(&self.packets, voice))
            } else {
                voice.poll().and_then(|()| pacer.tick(&self.packets, voice))
            };
            if let Err(error) = ticked {
                return Ok(StreamEnd::VoiceLost(error));
            }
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

fn removed() -> DiscordError {
    DiscordError::Rejected {
        code: DISCONNECTED,
        reason: "removed from the voice channel",
    }
}

// What a voice state says about the bot, relative to the channel it is streaming to.
fn whereabouts(event: &GatewayEvent, params: &VoiceParams) -> Option<Whereabouts> {
    let GatewayEvent::VoiceState {
        guild_id,
        channel_id,
        user_id,
        session_id,
    } = event
    else {
        return None;
    };
    if *guild_id != params.guild_id || *user_id != params.user_id {
        return None;
    }
    match channel_id {
        None => Some(Whereabouts::Removed),
        Some(channel) if *channel != params.channel_id => Some(Whereabouts::Moved(Place {
            channel: channel.clone(),
            session_id: session_id.clone(),
        })),
        Some(_) => None,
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
