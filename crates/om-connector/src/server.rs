//! Lifecycle: binds, accepts, bounds the connections and stops every thread.

use crate::hub::Hub;
use crate::pump::Pump;
use crate::set::{Moment, SetInfo, SetTracker};
use crate::state::MixerView;
use crate::tap::AudioFeed;
use crate::video::VideoFeed;
use crate::video_hub::VideoHub;
use crate::video_pump::VideoPump;
use crate::{endpoints, response, ConnectorConfig, ConnectorError, SnapshotSource};
use om_core::sync::LockExt;
use std::io::{self, Read};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};
use std::sync::atomic::{AtomicBool, AtomicUsize};
use std::sync::{Arc, Mutex};
use std::thread::{Builder, JoinHandle};
use std::time::{Duration, Instant};

const POLL_STATE: Duration = Duration::from_millis(100);
const POLL_ACCEPT: Duration = Duration::from_millis(20);
const READ_TIMEOUT: Duration = Duration::from_secs(2);
/// A client that accepts nothing for this long is dropped.
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
/// Time for streams to send their tail before their sockets are cut.
const STOP_GRACE: Duration = Duration::from_millis(500);

/// What every connection thread sees.
pub(crate) struct Service {
    pub token: String,
    pub hub: Arc<Hub>,
    pub feed: AudioFeed,
    pub video: Arc<VideoHub>,
    addr: SocketAddr,
    max_clients: usize,
    clients: AtomicUsize,
    stop: Arc<AtomicBool>,
    view: Mutex<Option<Arc<MixerView>>>,
    set: Mutex<SetTracker>,
    started: Instant,
}

impl Service {
    pub fn view(&self) -> Option<Arc<MixerView>> {
        self.view.lock_unpoisoned().clone()
    }

    /// Ends a running set because the server is going away.
    pub fn close_set(&self) -> SetInfo {
        self.set.lock_unpoisoned().close(moment())
    }

    pub fn stopping(&self) -> bool {
        self.stop.load(Relaxed)
    }

    pub fn status(&self) -> ConnectorStatus {
        let client_drops = self.hub.listener_drops();
        let video_client_drops = self.video.listener_drops();
        ConnectorStatus {
            addr: self.addr,
            clients: self.clients.load(Acquire),
            audio_clients: client_drops.len(),
            audio_drops: self.hub.drops(),
            client_drops,
            ring_drops: self.feed.shared.dropped.load(Relaxed),
            video_clients: video_client_drops.len(),
            video_drops: self.video.drops(),
            video_client_drops,
            uptime_ms: self.started.elapsed().as_millis() as u64,
        }
    }
}

/// A snapshot of the running server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectorStatus {
    /// The listening address.
    pub addr: SocketAddr,
    /// Open connections, streams included.
    pub clients: usize,
    pub audio_clients: usize,
    /// Ogg pages lost to slow audio clients since the start.
    pub audio_drops: u64,
    /// Pages lost by each connected audio client.
    pub client_drops: Vec<u64>,
    /// Audio frames the encoder thread did not take in time.
    pub ring_drops: u64,
    pub video_clients: usize,
    /// Frames skipped for slow video clients since the start.
    pub video_drops: u64,
    /// Frames skipped for each connected video client.
    pub video_client_drops: Vec<u64>,
    pub uptime_ms: u64,
}

/// Namespace for starting the service.
pub struct ConnectorServer;

impl ConnectorServer {
    /// Validates the settings, listens and returns at once.
    pub fn start(
        config: ConnectorConfig,
        source: SnapshotSource,
        audio: AudioFeed,
        video: Option<VideoFeed>,
    ) -> Result<ConnectorHandle, ConnectorError> {
        config.validate()?;
        let listener = TcpListener::bind((config.host.as_str(), config.port))
            .map_err(ConnectorError::Listen)?;
        Self::serve(listener, config, source, audio, video)
    }

    /// As [`Self::start`] on a listener the caller bound; `config.host` and `port` are not used.
    pub fn serve(
        listener: TcpListener,
        config: ConnectorConfig,
        source: SnapshotSource,
        audio: AudioFeed,
        video: Option<VideoFeed>,
    ) -> Result<ConnectorHandle, ConnectorError> {
        config.validate_service()?;
        listener
            .set_nonblocking(true)
            .map_err(ConnectorError::Listen)?;
        let addr = listener.local_addr().map_err(ConnectorError::Listen)?;
        if audio.shared.claimed.swap(true, Acquire) {
            return Err(ConnectorError::AlreadyActive);
        }
        audio.shared.dropped.store(0, Relaxed);
        let bitrate = config.bitrate_kbps;
        let mut handle = ConnectorHandle {
            service: service(config, addr, audio),
            threads: Vec::new(),
        };
        handle.spawn_threads(listener, source, bitrate)?;
        if let Some(feed) = video {
            handle.spawn_video(feed)?;
        }
        warn_if_exposed(addr);
        Ok(handle)
    }
}

fn service(config: ConnectorConfig, addr: SocketAddr, feed: AudioFeed) -> Arc<Service> {
    Arc::new(Service {
        token: config.token,
        hub: Arc::default(),
        feed,
        video: Arc::default(),
        addr,
        max_clients: config.max_clients,
        clients: AtomicUsize::new(0),
        stop: Arc::default(),
        view: Mutex::new(None),
        set: Mutex::new(SetTracker::new(config.set_timing)),
        started: Instant::now(),
    })
}

fn warn_if_exposed(addr: SocketAddr) {
    if addr.ip().is_loopback() {
        tracing::info!(%addr, "connector listening");
    } else {
        tracing::warn!(%addr, "connector listening beyond this machine, without TLS");
    }
}

/// A running connector. Dropping it stops the service.
pub struct ConnectorHandle {
    service: Arc<Service>,
    threads: Vec<JoinHandle<()>>,
}

impl ConnectorHandle {
    pub fn local_addr(&self) -> SocketAddr {
        self.service.addr
    }

    pub fn status(&self) -> ConnectorStatus {
        self.service.status()
    }

    /// Ends the streams, closes the port and joins every thread.
    pub fn stop(self) {
        drop(self);
    }

    /// On error the drop of `self` stops the threads already running.
    fn spawn_threads(
        &mut self,
        listener: TcpListener,
        source: SnapshotSource,
        bitrate_kbps: u32,
    ) -> Result<(), ConnectorError> {
        let pump = Pump {
            feed: self.service.feed.clone(),
            hub: Arc::clone(&self.service.hub),
            stop: Arc::clone(&self.service.stop),
            bitrate_kbps,
        };
        self.spawn("om-connector-audio", move || pump.run())?;
        let service = Arc::clone(&self.service);
        self.spawn("om-connector-state", move || poll_state(&service, source))?;
        let service = Arc::clone(&self.service);
        self.spawn("om-connector-http", move || accept(&service, &listener))
    }

    /// Without a feed the video endpoints answer 503.
    fn spawn_video(&mut self, feed: VideoFeed) -> Result<(), ConnectorError> {
        let pump = VideoPump {
            feed,
            hub: Arc::clone(&self.service.video),
            stop: Arc::clone(&self.service.stop),
        };
        self.spawn("om-connector-video", move || pump.run())
    }

    fn spawn(
        &mut self,
        name: &str,
        run: impl FnOnce() + Send + 'static,
    ) -> Result<(), ConnectorError> {
        let thread = Builder::new().name(name.into()).spawn(run);
        self.threads.push(thread.map_err(ConnectorError::Thread)?);
        Ok(())
    }
}

impl Drop for ConnectorHandle {
    fn drop(&mut self) {
        self.service.stop.store(true, Relaxed);
        for thread in self.threads.drain(..) {
            if thread.join().is_err() {
                tracing::warn!("a connector thread panicked");
            }
        }
        self.service.feed.shared.claimed.store(false, Release);
    }
}

fn poll_state(service: &Service, mut source: SnapshotSource) {
    while !service.stopping() {
        let view = source().map(|s| {
            let mut view = MixerView::from(&s);
            view.set = service
                .set
                .lock_unpoisoned()
                .observe(view.playing(), moment());
            Arc::new(view)
        });
        *service.view.lock_unpoisoned() = view;
        std::thread::sleep(POLL_STATE);
    }
}

fn moment() -> Moment {
    Moment {
        at: Instant::now(),
        unix_ms: endpoints::unix_ms(),
    }
}

/// One connection thread, with a second socket handle to cut it at shutdown.
struct Client {
    thread: JoinHandle<()>,
    socket: TcpStream,
}

fn accept(service: &Arc<Service>, listener: &TcpListener) {
    let mut clients: Vec<Client> = Vec::new();
    while !service.stopping() {
        clients.retain(|c| !c.thread.is_finished());
        match listener.accept() {
            Ok((stream, _)) => clients.extend(admit(service, stream)),
            Err(error) => {
                if error.kind() != io::ErrorKind::WouldBlock {
                    tracing::debug!(%error, "connector accept failed");
                }
                std::thread::sleep(POLL_ACCEPT);
            }
        }
    }
    finish(clients);
}

/// Starts a thread for the connection, or turns it away when the service is full.
fn admit(service: &Arc<Service>, mut stream: TcpStream) -> Option<Client> {
    if let Err(error) = configure(&stream) {
        tracing::debug!(%error, "connector socket setup failed");
        return None;
    }
    // Only this thread adds clients, so the check cannot be raced.
    if service.clients.load(Acquire) >= service.max_clients {
        turn_away(&mut stream);
        return None;
    }
    let socket = stream.try_clone().ok()?;
    service.clients.fetch_add(1, Release);
    let shared = Arc::clone(service);
    let thread = Builder::new()
        .name("om-connector-client".into())
        .spawn(move || run_client(&shared, stream));
    match thread {
        Ok(thread) => Some(Client { thread, socket }),
        Err(error) => {
            tracing::warn!(%error, "connector cannot serve a client");
            service.clients.fetch_sub(1, Release);
            None
        }
    }
}

fn configure(stream: &TcpStream) -> io::Result<()> {
    // Some platforms hand accepted sockets the listener's non-blocking mode.
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(READ_TIMEOUT))?;
    stream.set_write_timeout(Some(WRITE_TIMEOUT))?;
    stream.set_nodelay(true)
}

fn run_client(service: &Service, mut stream: TcpStream) {
    if let Err(error) = endpoints::handle(service, &mut stream) {
        tracing::debug!(%error, "connector client left");
    }
    // Freed before the close, so a client that saw the end can reconnect at once.
    service.clients.fetch_sub(1, Release);
    let _ = stream.shutdown(Shutdown::Write);
}

fn turn_away(stream: &mut TcpStream) {
    let answer = response::error(stream, "503 Service Unavailable", "client limit reached");
    if answer.is_ok() {
        drain(stream);
    }
}

/// Reads what the client already sent; closing with unread data would reset the answer away.
pub(crate) fn drain(stream: &mut TcpStream) {
    let _ = stream.shutdown(Shutdown::Write);
    let _ = stream.set_read_timeout(Some(Duration::from_millis(100)));
    let mut sink = [0u8; 1024];
    for _ in 0..64 {
        if !matches!(stream.read(&mut sink), Ok(n) if n > 0) {
            break;
        }
    }
}

/// True once the client has closed its end.
pub(crate) fn peer_closed(stream: &TcpStream) -> bool {
    if stream.set_nonblocking(true).is_err() {
        return true;
    }
    let closed = match stream.peek(&mut [0u8]) {
        Ok(n) => n == 0,
        Err(error) => error.kind() != io::ErrorKind::WouldBlock,
    };
    closed || stream.set_nonblocking(false).is_err()
}

fn finish(clients: Vec<Client>) {
    let deadline = Instant::now() + STOP_GRACE;
    while clients.iter().any(|c| !c.thread.is_finished()) && Instant::now() < deadline {
        std::thread::sleep(POLL_ACCEPT);
    }
    for client in clients {
        let _ = client.socket.shutdown(Shutdown::Both);
        if client.thread.join().is_err() {
            tracing::warn!("a connector client thread panicked");
        }
    }
}
