//! The service without Discord: a recording starter stands in for the bot, and the one test that
//! runs the real threads talks to loopback servers only.

use super::*;
use om_connector::AudioFeed;
use om_core::{Namespace, ParameterRouter, ParameterTarget};
use om_engine::{AudioCallback, DjEngine, DjEngineAudio};
use om_ui::preferences::ConnectorPrefs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc;

const WAIT: Duration = Duration::from_secs(20);
// base64("123456789012345678") and a fake timestamp and signature.
const TOKEN: &str = "MTIzNDU2Nzg5MDEyMzQ1Njc4.GaBcDe.not-a-real-signature";

#[derive(Default)]
struct Runs {
    started: Vec<(DiscordConfig, ConnectorEndpoint)>,
    events: Vec<Option<BotEvents>>,
    stopped: usize,
    refuse: Option<String>,
}

#[derive(Clone, Default)]
struct Recorder(Arc<Mutex<Runs>>);

struct Recorded(Recorder);

impl RunningBot for Recorded {
    fn stop(self: Box<Self>) {
        self.0 .0.lock_unpoisoned().stopped += 1;
    }
}

impl BotStarter for Recorder {
    fn start(&self, run: BotRun, events: BotEvents) -> Result<Box<dyn RunningBot>, String> {
        let mut runs = self.0.lock_unpoisoned();
        if let Some(reason) = runs.refuse.clone() {
            return Err(reason);
        }
        runs.started.push((run.config, run.connector));
        runs.events.push(Some(events));
        Ok(Box::new(Recorded(self.clone())))
    }
}

impl Recorder {
    fn counts(&self) -> (usize, usize) {
        let runs = self.0.lock_unpoisoned();
        (runs.started.len(), runs.stopped)
    }

    fn report(&self, run: usize, phase: BotPhase) {
        let status = {
            let runs = self.0.lock_unpoisoned();
            runs.events[run].as_ref().map(|e| Arc::clone(&e.status))
        };
        if let Some(status) = status {
            status(BotStatus {
                phase,
                message: format!("{phase:?}"),
            });
        }
    }

    fn end(&self, run: usize, outcome: Result<(), String>) {
        let events = self.0.lock_unpoisoned().events[run].take();
        if let Some(events) = events {
            (events.ended)(outcome);
        }
    }
}

struct FailingStore;

impl SecretStore for FailingStore {
    fn load(&self, _: &str) -> Result<Option<String>, String> {
        Err("no secret service".into())
    }
    fn save(&self, _: &str, _: &str) -> Result<(), String> {
        Err("no secret service".into())
    }
    fn delete(&self, _: &str) -> Result<(), String> {
        Err("no secret service".into())
    }
}

struct Rig {
    service: Arc<DiscordBotService>,
    connector: Arc<ConnectorService>,
    store: Arc<MemoryStore>,
    bot: Recorder,
    _audio: DjEngineAudio,
}

fn connector() -> (Arc<ConnectorService>, DjEngineAudio) {
    let (engine, mut audio) = DjEngine::new(2);
    audio.prepare(48_000.0, 256);
    let engine = Arc::new(engine);
    let feed: AudioFeed = engine.connector_audio();
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let prefs = ConnectorPrefs {
        port,
        ..ConnectorPrefs::default()
    };
    let service =
        ConnectorService::new(feed, engine, Arc::new(|_| None), Arc::new(|| None), &prefs);
    (service, audio)
}

fn ready() -> DiscordPrefs {
    DiscordPrefs {
        enabled: false,
        consent: true,
        voice_channel_id: "111".into(),
        announce_channel_id: "222".into(),
    }
}

fn rig(prefs: &DiscordPrefs, token: Option<&str>) -> Rig {
    let (connector, audio) = connector();
    let store = Arc::new(MemoryStore::default());
    if let Some(token) = token {
        store.save(TOKEN_KEY, token).unwrap();
    }
    let bot = Recorder::default();
    let service = DiscordBotService::with_starter(
        connector.clone(),
        prefs,
        store.clone(),
        Arc::new(bot.clone()),
    );
    Rig {
        service,
        connector,
        store,
        bot,
        _audio: audio,
    }
}

impl Rig {
    fn switch(&self, on: bool) -> DiscordStatus {
        self.service.set_enabled(on);
        self.settle()
    }

    fn settle(&self) -> DiscordStatus {
        assert!(self.service.wait_settled(WAIT), "never settled");
        self.service.status()
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.service.shutdown();
        self.connector.shutdown();
    }
}

#[test]
fn a_missing_requirement_is_an_error_and_nothing_starts() {
    let no_consent = DiscordPrefs {
        consent: false,
        ..ready()
    };
    let no_channel = DiscordPrefs {
        voice_channel_id: String::new(),
        ..ready()
    };
    for (prefs, token, why) in [
        (no_consent, Some(TOKEN), DISCORD_NEEDS_CONSENT),
        (ready(), None, DISCORD_NEEDS_TOKEN),
        (no_channel, Some(TOKEN), DISCORD_NEEDS_VOICE),
    ] {
        let rig = rig(&prefs, token);
        let status = rig.switch(true);
        assert_eq!(status.phase, DiscordPhase::Error, "{why}");
        assert_eq!((status.last_error.as_str(), status.running), (why, false));
        assert_eq!(rig.bot.counts(), (0, 0));
        assert!(!rig.connector.is_enabled(), "no port for a refused start");
        assert_eq!(rig.switch(false).phase, DiscordPhase::Stopped);
    }
}

#[test]
fn starting_switches_the_connector_on_and_follows_the_bot() {
    let rig = rig(&ready(), Some(TOKEN));
    assert_eq!(rig.service.status().phase, DiscordPhase::Off);
    let status = rig.switch(true);
    assert_eq!(
        (status.phase, status.running),
        (DiscordPhase::Starting, true)
    );
    assert!(rig.connector.is_enabled());
    let addr = rig.connector.status().unwrap().addr;
    {
        let runs = rig.bot.0.lock_unpoisoned();
        let (config, endpoint) = &runs.started[0];
        assert_eq!(config.token, TOKEN);
        assert_eq!(config.voice_channel_id, "111");
        assert_eq!(config.announce_channel_id, "222");
        assert_eq!(endpoint.base_url, format!("http://{addr}"));
        assert_eq!(endpoint.token, rig.connector.token());
    }
    for (reported, shown) in [
        (BotPhase::Connecting, DiscordPhase::Connecting),
        (BotPhase::JoiningVoice, DiscordPhase::Joining),
        (BotPhase::Streaming, DiscordPhase::Streaming),
        (BotPhase::Paused, DiscordPhase::Paused),
        (BotPhase::Waiting, DiscordPhase::Waiting),
        (BotPhase::Reconnecting, DiscordPhase::Reconnecting),
    ] {
        rig.bot.report(0, reported);
        assert_eq!(rig.service.status().phase, shown);
    }
    let status = rig.switch(false);
    assert_eq!(
        (status.phase, status.running),
        (DiscordPhase::Stopped, false)
    );
    assert_eq!(rig.bot.counts(), (1, 1));
    // A stopped run's late words change nothing.
    rig.bot.report(0, BotPhase::Streaming);
    rig.bot.end(0, Err("late".into()));
    assert_eq!(rig.service.status().phase, DiscordPhase::Stopped);
}

#[test]
fn settings_changes_restart_and_a_bot_that_gives_up_stays_off() {
    let prefs = DiscordPrefs {
        enabled: true,
        ..ready()
    };
    let rig = rig(&prefs, Some(TOKEN));
    rig.service.start_if_enabled();
    rig.settle();
    rig.service.set_prefs(&prefs);
    rig.settle();
    assert_eq!(rig.bot.counts(), (1, 0), "nothing changed");
    let moved = DiscordPrefs {
        voice_channel_id: "333".into(),
        ..prefs.clone()
    };
    rig.service.set_prefs(&moved);
    rig.settle();
    assert_eq!(rig.bot.counts(), (2, 1));

    rig.bot.end(1, Err("Discord said no".into()));
    let status = rig.settle();
    assert_eq!((status.phase, status.running), (DiscordPhase::Error, false));
    assert_eq!(status.last_error, "Discord said no");
    assert!(status.enabled);
    assert_eq!(rig.bot.counts(), (2, 1), "no restart loop");
    assert_eq!(rig.switch(true).phase, DiscordPhase::Starting);
    assert_eq!(rig.bot.counts(), (3, 1), "asking again retries");

    let revoked = DiscordPrefs {
        consent: false,
        ..moved
    };
    rig.service.set_prefs(&revoked);
    assert_eq!(rig.settle().last_error, DISCORD_NEEDS_CONSENT);
    assert_eq!(rig.bot.counts(), (3, 2));
}

#[test]
fn a_start_that_fails_is_reported() {
    let rig = rig(&ready(), Some(TOKEN));
    rig.bot.0.lock_unpoisoned().refuse = Some("no threads".into());
    let status = rig.switch(true);
    assert_eq!(
        (status.phase, status.last_error.as_str()),
        (DiscordPhase::Error, "no threads")
    );
}

#[test]
fn the_control_id_toggles_the_session_run() {
    let rig = rig(&ready(), Some(TOKEN));
    let router = ParameterRouter::new();
    router.register_typed(Namespace::Discord, rig.service.clone());
    assert!(router.set_parameter("discord.enable", 1.0));
    assert!(rig.settle().running);
    assert!(router.set_parameter("discord.enable", f64::NAN));
    assert!(rig.service.is_enabled());
    assert!(router.set_parameter("discord.enable", 0.0));
    assert!(!rig.settle().running);
    assert!(!router.set_parameter("discord.bogus", 1.0));
}

#[test]
fn tokens_are_checked_stored_and_forgotten() {
    let rig = rig(&DiscordPrefs::default(), None);
    for bad in [
        "",
        "   ",
        "has space.a.b",
        "nodots",
        "bm90LWFuLWlk.a.b",
        &format!("MTIz.{}", "x".repeat(MAX_TOKEN_LEN)),
    ] {
        let error = rig.service.save_token(bad).unwrap_err();
        assert!(!error.contains("nodots"), "{error}");
    }
    assert!(!rig.service.has_token());
    assert_eq!(rig.service.invite_url(), None);

    rig.service.save_token(&format!("  {TOKEN}\n")).unwrap();
    rig.settle();
    assert_eq!(rig.store.load(TOKEN_KEY), Ok(Some(TOKEN.to_owned())));
    assert!(rig.service.has_token());
    let url = rig.service.invite_url().unwrap();
    assert!(url.contains("client_id=123456789012345678"), "{url}");
    assert!(url.contains("scope=bot%20applications.commands"), "{url}");
    assert!(url.contains("permissions=3148800"), "{url}");
    assert!(!format!("{:?}", rig.service.status()).contains(TOKEN));

    rig.service.clear_token();
    rig.settle();
    assert_eq!(rig.store.load(TOKEN_KEY), Ok(None));
    assert!(!rig.service.has_token());
}

#[test]
fn a_stored_token_is_read_only_when_needed() {
    let rig = rig(&ready(), Some(TOKEN));
    rig.service.start_if_enabled();
    assert!(!rig.service.has_token(), "off: the store is left alone");
    rig.service.load_token(WAIT);
    assert!(rig.service.has_token());
}

#[test]
fn a_keychain_that_fails_is_a_message_not_a_crash() {
    let rig = rig(&ready(), None);
    rig.service.set_store(Arc::new(FailingStore));
    let status = rig.switch(true);
    assert_eq!(status.phase, DiscordPhase::Error);
    assert!(status.last_error.contains("keychain"), "{status:?}");

    // The token still works for this session, and the user is told it was not stored.
    rig.service.save_token(TOKEN).unwrap();
    let status = rig.settle();
    assert!(status.running, "{status:?}");
    assert!(
        status.last_error.contains("this session only"),
        "{status:?}"
    );
    assert!(!status.last_error.contains(TOKEN));

    rig.service.clear_token();
    let error = rig.settle().last_error;
    assert!(error.starts_with(DISCORD_NEEDS_TOKEN), "{error}");
    assert!(error.contains("could not be removed"), "{error}");
}

#[test]
fn listen_everywhere_becomes_loopback() {
    for (bound, url) in [
        ("0.0.0.0:80", "http://127.0.0.1:80"),
        ("[::]:80", "http://[::1]:80"),
        ("192.168.0.2:81", "http://192.168.0.2:81"),
    ] {
        assert_eq!(local_url(bound.parse().unwrap()), url);
    }
}

/// One HTTP request: its request line, `Authorization` value and body.
fn read_request(stream: &mut TcpStream) -> (String, String, String) {
    let mut reader = BufReader::new(stream);
    let (mut first, mut auth, mut length) = (String::new(), String::new(), 0);
    reader.read_line(&mut first).unwrap();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let Some((name, value)) = line.trim().split_once(": ") else {
            break;
        };
        match name.to_ascii_lowercase().as_str() {
            "authorization" => auth = value.into(),
            "content-length" => length = value.parse().unwrap(),
            _ => {}
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    (first, auth, String::from_utf8(body).unwrap())
}

/// Plays both the connector (`/state`, `/audio.ogg`) and Discord's REST API, which only fails for
/// the channel lookup so that the bot keeps retrying, and for the first `refusals` messages. Posted
/// messages come out of the channel.
fn fake_services(
    state: &'static str,
    mut refusals: usize,
) -> (String, mpsc::Receiver<(String, String)>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let (posted, messages) = mpsc::channel();
    std::thread::spawn(move || {
        let mut streams = Vec::new();
        for mut stream in listener.incoming().flatten() {
            let (first, auth, body) = read_request(&mut stream);
            let reply = |status: &str, body: &str| {
                format!(
                    "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                )
            };
            let answer = if first.starts_with("GET /audio.ogg") {
                // Headers only, then silence: a read that is stuck when the bot stops.
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n");
                streams.push(stream);
                continue;
            } else if first.starts_with("GET /state") {
                reply("200 OK", state)
            } else if first.starts_with("POST /channels/222/messages") && refusals > 0 {
                refusals -= 1;
                reply("500 Internal Server Error", "{}")
            } else if first.starts_with("POST /channels/222/messages") {
                let _ = posted.send((auth, body));
                reply("200 OK", "{}")
            } else {
                reply("500 Internal Server Error", "{}")
            };
            let _ = stream.write_all(answer.as_bytes());
        }
    });
    (base, messages)
}

const PLAYING: &str = r#"{"decks":[{"deck":"A","state":"playing",
    "track":{"id":1,"title":"Song","artist":"Someone"}}]}"#;
const SET_PAUSED: &str = r#"{"set":{"active":true,"startedAtMs":1,"endedAtMs":null},
    "decks":[{"deck":"A","state":"paused"}]}"#;

/// The real threads against fake services, announcing to channel 222.
fn real_bot(base: String, events: BotEvents) -> Box<dyn RunningBot> {
    let starter = NetworkStarter {
        endpoints: om_discord::BotEndpoints {
            api_base: base.clone(),
            gateway_url: "ws://127.0.0.1:1".into(),
            voice_ws_override: None,
        },
    };
    let run = BotRun {
        config: DiscordConfig {
            token: TOKEN.into(),
            voice_channel_id: "111".into(),
            announce_channel_id: "222".into(),
        },
        connector: ConnectorEndpoint {
            base_url: base,
            token: "connector-token".into(),
        },
    };
    starter.start(run, events).unwrap()
}

#[test]
fn the_real_threads_post_the_start_and_end_of_a_set() {
    let (base, messages) = fake_services(SET_PAUSED, 0);
    let events = BotEvents {
        status: Arc::new(|_| {}),
        ended: Box::new(|_| {}),
    };
    let bot = real_bot(base, events);
    let (_, body) = messages.recv_timeout(WAIT).unwrap();
    assert!(body.contains("Set started."), "{body}");
    bot.stop();
    let (_, body) = messages.recv_timeout(WAIT).unwrap();
    assert!(body.contains("Set ended."), "{body}");
}

#[test]
fn the_real_threads_announce_and_stop_promptly() {
    let (base, messages) = fake_services(PLAYING, 0);
    let (phases, seen) = mpsc::channel();
    let events = BotEvents {
        status: Arc::new(move |status| {
            let _ = phases.send(status.phase);
        }),
        ended: Box::new(|_| {}),
    };
    let bot = real_bot(base, events);
    let (auth, body) = messages.recv_timeout(WAIT).unwrap();
    assert_eq!(auth, format!("Bot {TOKEN}"));
    assert!(
        body.contains("Now playing on deck A: Song — Someone"),
        "{body}"
    );
    while seen.recv_timeout(WAIT).unwrap() != BotPhase::Reconnecting {}
    let asked = Instant::now();
    bot.stop();
    assert!(asked.elapsed() < Duration::from_secs(5));
    assert_eq!(seen.try_iter().last(), Some(BotPhase::Stopped));
}

#[test]
fn an_announcement_that_fails_is_sent_again() {
    let (base, messages) = fake_services(PLAYING, 1);
    let events = BotEvents {
        status: Arc::new(|_| {}),
        ended: Box::new(|_| {}),
    };
    let bot = real_bot(base, events);
    let (_, body) = messages.recv_timeout(WAIT).unwrap();
    assert!(body.contains("Now playing on deck A"), "{body}");
    bot.stop();
}
