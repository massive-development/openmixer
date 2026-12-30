//! The threads of a running bot: connector audio reader, the Discord client and the "now playing"
//! poster. [`BotStarter`] is the seam that lets the service be tested without them.

use super::announce::{announcement, farewell, Announced};
use om_core::sync::LockExt;
use om_discord::{BotEndpoints, BotStatus, DiscordConfig, DiscordError, OggPacketReader};
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// The connector may have only just started, with no audio yet.
const AUDIO_TRIES: u32 = 10;
const AUDIO_RETRY: Duration = Duration::from_millis(500);
/// The connector's HTTP status while the mixer has no audio device.
const NOT_READY: u16 = 503;
const ANNOUNCE_EVERY: Duration = Duration::from_secs(1);
const AUDIO_ENDED: &str = "the audio from the local connector ended";

/// Where the local connector listens. No `Debug`: it holds the connector's token.
#[derive(Clone)]
pub struct ConnectorEndpoint {
    pub base_url: String,
    pub token: String,
}

/// What one run of the bot needs.
pub struct BotRun {
    pub config: DiscordConfig,
    pub connector: ConnectorEndpoint,
}

/// How a run talks back. Both are called from the bot's own threads.
pub struct BotEvents {
    pub status: Arc<dyn Fn(BotStatus) + Send + Sync>,
    /// Called once, when the bot is over; `Err` holds the reason to show the user.
    pub ended: Box<dyn FnOnce(Result<(), String>) + Send>,
}

pub trait RunningBot: Send {
    /// Stops the bot and waits for it.
    fn stop(self: Box<Self>);
}

pub trait BotStarter: Send + Sync {
    fn start(&self, run: BotRun, events: BotEvents) -> Result<Box<dyn RunningBot>, String>;
}

/// The real bot. The default endpoints are Discord's.
#[derive(Default)]
pub struct NetworkStarter {
    pub endpoints: BotEndpoints,
}

struct Threads {
    stop: Arc<AtomicBool>,
    /// The audio reader is not here: it can sit in a read for seconds and ends on its own.
    joined: Vec<JoinHandle<()>>,
}

impl RunningBot for Threads {
    fn stop(self: Box<Self>) {
        self.stop.store(true, Ordering::Release);
        for thread in self.joined {
            if thread.join().is_err() {
                tracing::warn!("a Discord bot thread panicked");
            }
        }
    }
}

impl BotStarter for NetworkStarter {
    fn start(&self, run: BotRun, events: BotEvents) -> Result<Box<dyn RunningBot>, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let mut threads = Box::new(Threads {
            stop: Arc::clone(&stop),
            joined: Vec::new(),
        });
        match self.spawn_all(run, events, &mut threads.joined, &stop) {
            Ok(()) => Ok(threads),
            Err(error) => {
                threads.stop();
                Err(format!("the bot could not start: {error}"))
            }
        }
    }
}

impl NetworkStarter {
    fn spawn_all(
        &self,
        run: BotRun,
        events: BotEvents,
        joined: &mut Vec<JoinHandle<()>>,
        stop: &Arc<AtomicBool>,
    ) -> std::io::Result<()> {
        let BotRun { config, connector } = run;
        let audio_error = Arc::new(Mutex::new(None));
        let (sender, packets) = mpsc::channel();
        let (source, flag, failure) = (
            connector.clone(),
            Arc::clone(stop),
            Arc::clone(&audio_error),
        );
        spawn("om-discord-audio", move || {
            if let Err(error) = read_audio(&source, &sender, &flag) {
                *failure.lock_unpoisoned() = Some(format!("{AUDIO_ENDED}: {error}"));
            }
        })?;
        if !config.announce_channel_id.is_empty() {
            let (config, flag) = (config.clone(), Arc::clone(stop));
            let api = self.endpoints.api_base.clone();
            joined.push(spawn("om-discord-announce", move || {
                announce(&config, &connector, &api, &flag)
            })?);
        }
        let (endpoints, flag) = (self.endpoints.clone(), Arc::clone(stop));
        joined.push(spawn("om-discord-bot", move || {
            let result =
                om_discord::run_bot(config, packets, Arc::clone(&flag), events.status, endpoints);
            // Ends the other threads when the bot gave up by itself.
            let asked = flag.swap(true, Ordering::AcqRel);
            let audio = audio_error.lock_unpoisoned().take();
            (events.ended)(outcome(result, asked, audio));
        })?);
        Ok(())
    }
}

fn spawn(name: &str, work: impl FnOnce() + Send + 'static) -> std::io::Result<JoinHandle<()>> {
    thread::Builder::new().name(name.into()).spawn(work)
}

/// An audio source that ends while nobody asked to stop is a failure.
fn outcome(
    result: Result<(), DiscordError>,
    asked: bool,
    audio: Option<String>,
) -> Result<(), String> {
    match result {
        Err(error) => Err(error.to_string()),
        Ok(()) if asked => Ok(()),
        Ok(()) => Err(audio.unwrap_or_else(|| AUDIO_ENDED.to_owned())),
    }
}

/// Feeds the connector's Opus packets to the bot until either side is gone. A mix that stops for
/// longer than the connector client waits (no audio device) is opened again.
fn read_audio(
    source: &ConnectorEndpoint,
    packets: &Sender<Vec<u8>>,
    stop: &AtomicBool,
) -> Result<(), DiscordError> {
    let mut audio = open_audio(source, stop, false)?;
    loop {
        match forward(audio, packets, stop) {
            Err(DiscordError::Timeout(_)) if !stop.load(Ordering::Acquire) => {
                tracing::warn!("no audio from the local connector; opening it again");
                audio = open_audio(source, stop, true)?;
            }
            done => return done,
        }
    }
}

fn forward(
    audio: Box<dyn Read + Send>,
    packets: &Sender<Vec<u8>>,
    stop: &AtomicBool,
) -> Result<(), DiscordError> {
    let mut reader = OggPacketReader::new(audio);
    while !stop.load(Ordering::Acquire) {
        let Some(packet) = reader.next_packet()? else {
            break;
        };
        if packets.send(packet).is_err() {
            break;
        }
    }
    Ok(())
}

/// With `patient`, a mixer without audio is waited for as long as the bot is wanted.
fn open_audio(
    source: &ConnectorEndpoint,
    stop: &AtomicBool,
    patient: bool,
) -> Result<Box<dyn Read + Send>, DiscordError> {
    let mut tries = 1;
    loop {
        match om_discord::connector::open_audio(&source.base_url, &source.token) {
            Ok(audio) => return Ok(audio),
            Err(DiscordError::Http { status, .. }) if patient && status == NOT_READY => {}
            Err(error) if tries >= AUDIO_TRIES => return Err(error),
            Err(_) => tries += 1,
        }
        if !pause(stop, AUDIO_RETRY) {
            return Err(DiscordError::Stopped);
        }
    }
}

fn announce(
    config: &DiscordConfig,
    connector: &ConnectorEndpoint,
    api_base: &str,
    stop: &AtomicBool,
) {
    let client = om_discord::rest::Client::new(&config.token, api_base);
    let mut announced = Announced::default();
    let read = || om_discord::connector::open_state(&connector.base_url, &connector.token).ok();
    // Tried twice: once it has been said it is never said again.
    let post = |text: String| {
        let send = || client.create_message(&config.announce_channel_id, &text);
        if let Err(error) = send() {
            tracing::warn!(%error, "discord announcement not sent; trying once more");
            // Returns at once when the bot is stopping.
            pause(stop, ANNOUNCE_EVERY);
            if let Err(error) = send() {
                tracing::warn!(%error, "discord announcement not sent");
            }
        }
    };
    while pause(stop, ANNOUNCE_EVERY) {
        if let Some(text) = read().and_then(|s| announcement(&mut announced, &s)) {
            post(text);
        }
    }
    if let Some(text) = farewell(&mut announced, read().as_ref()) {
        post(text);
    }
}

/// Sleeps in short steps; false as soon as the bot is told to stop.
fn pause(stop: &AtomicBool, length: Duration) -> bool {
    let end = Instant::now() + length;
    while !stop.load(Ordering::Acquire) {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return true;
        }
        thread::sleep(left.min(Duration::from_millis(50)));
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::net::TcpListener;

    /// Answers one request per entry: `Some(body)` is a stream that then stays silent, `None` a
    /// "not ready". The connections are held until the test ends.
    fn connector(answers: Vec<Option<Vec<u8>>>) -> ConnectorEndpoint {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        thread::spawn(move || {
            let mut held = Vec::new();
            for (answer, stream) in answers.into_iter().zip(listener.incoming()) {
                let mut stream = stream.unwrap();
                let _ = stream.read(&mut [0; 1024]);
                match answer {
                    Some(body) => {
                        stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n").unwrap();
                        stream.write_all(&body).unwrap();
                    }
                    None => stream
                        .write_all(b"HTTP/1.1 503 Busy\r\nContent-Length: 0\r\n\r\n")
                        .unwrap(),
                }
                held.push(stream);
            }
            thread::sleep(Duration::from_secs(60));
        });
        ConnectorEndpoint {
            base_url,
            token: "connector-token".into(),
        }
    }

    /// One Ogg page holding one packet.
    fn page(packet: &[u8]) -> Vec<u8> {
        let mut page = b"OggS".to_vec();
        page.extend([0; 22]);
        page.extend([1, packet.len() as u8]);
        page.extend(packet);
        page
    }

    #[test]
    fn a_stream_that_goes_quiet_is_opened_again_once_there_is_audio() {
        let mut answers = vec![Some(page(b"before"))];
        // More "not ready" answers than a first connection would put up with.
        answers.extend((0..AUDIO_TRIES + 2).map(|_| None));
        answers.push(Some(page(b"after")));
        let source = connector(answers);
        let (sender, packets) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let reader = thread::spawn(move || read_audio(&source, &sender, &flag));

        let wait = Duration::from_secs(30);
        assert_eq!(packets.recv_timeout(wait).unwrap(), b"before");
        assert_eq!(packets.recv_timeout(wait).unwrap(), b"after");
        stop.store(true, Ordering::Release);
        // The reader is left in its read; it ends on its own.
        drop(packets);
        drop(reader);
    }

    #[test]
    fn only_a_stop_we_asked_for_is_clean() {
        assert_eq!(outcome(Ok(()), true, None), Ok(()));
        assert_eq!(outcome(Ok(()), false, None), Err(AUDIO_ENDED.to_owned()));
        assert_eq!(
            outcome(Ok(()), false, Some("why".into())),
            Err("why".to_owned())
        );
        let error = outcome(Err(DiscordError::Unauthorized), true, None).unwrap_err();
        assert_eq!(error, DiscordError::Unauthorized.to_string());
    }
}
