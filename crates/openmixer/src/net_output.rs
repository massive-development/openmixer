//! The lifecycle shared by the network outputs: a worker thread that runs only while enabled,
//! follows the latest settings and lets go of its receivers when it stops.

use om_core::sync::LockExt;
use std::net::{SocketAddr, ToSocketAddrs, UdpSocket};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Longest wait for an output to stop when the app exits.
const SHUTDOWN_WAIT: Duration = Duration::from_secs(5);
/// How long after a failed name lookup to try again.
const RETRY_LOOKUP: Duration = Duration::from_secs(5);

/// One look at an output, for its settings page.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NetStatus {
    pub running: bool,
    pub packets: u64,
    pub error: Option<String>,
}

/// What a worker does. Lives on its own thread.
pub trait Pump {
    type Config: Clone + Send + 'static;

    /// One round; the packets sent.
    fn tick(&mut self, config: &Self::Config) -> Result<u64, String>;
    /// The time between rounds.
    fn period(&self, config: &Self::Config) -> Duration;
    /// Lets the receivers go, before the thread ends.
    fn finish(&mut self) {}
}

type Factory<C> = dyn Fn() -> Box<dyn Pump<Config = C>> + Send + Sync;

struct Running {
    /// Dropping it stops the worker.
    _stop: Sender<()>,
}

struct Control {
    worker: Option<Running>,
    /// The last worker's thread; the next one waits for it, so goodbyes never follow new data.
    last: Option<JoinHandle<()>>,
}

/// A network output that can be switched on and off.
pub struct NetOutput<C> {
    name: &'static str,
    config: Arc<Mutex<C>>,
    status: Arc<Mutex<NetStatus>>,
    control: Mutex<Control>,
    factory: Arc<Factory<C>>,
}

impl<C: Clone + Send + 'static> NetOutput<C> {
    /// Nothing runs, and `factory` is not called, until [`Self::set_enabled`].
    pub fn new(
        name: &'static str,
        config: C,
        factory: impl Fn() -> Box<dyn Pump<Config = C>> + Send + Sync + 'static,
    ) -> Self {
        Self {
            name,
            config: Arc::new(Mutex::new(config)),
            status: Arc::default(),
            control: Mutex::new(Control {
                worker: None,
                last: None,
            }),
            factory: Arc::new(factory),
        }
    }

    pub fn config(&self) -> C {
        self.config.lock_unpoisoned().clone()
    }

    /// Reaches a running worker on its next round.
    pub fn set_config(&self, config: C) {
        *self.config.lock_unpoisoned() = config;
    }

    pub fn is_enabled(&self) -> bool {
        self.control.lock_unpoisoned().worker.is_some()
    }

    pub fn status(&self) -> NetStatus {
        self.status.lock_unpoisoned().clone()
    }

    /// Never blocks: a stopping worker says goodbye on its own thread.
    pub fn set_enabled(&self, on: bool) {
        let mut control = self.control.lock_unpoisoned();
        if on == control.worker.is_some() {
            return;
        }
        if !on {
            control.worker = None;
            let mut status = self.status.lock_unpoisoned();
            status.running = false;
            status.error = None;
            return;
        }
        let (stop, stopped) = mpsc::channel();
        let previous = control.last.take();
        let (config, status, factory) = (
            Arc::clone(&self.config),
            Arc::clone(&self.status),
            Arc::clone(&self.factory),
        );
        *self.status.lock_unpoisoned() = NetStatus {
            running: true,
            ..NetStatus::default()
        };
        let spawned = std::thread::Builder::new()
            .name(self.name.into())
            .spawn(move || {
                if let Some(previous) = previous {
                    // A panicked worker has nothing left to say.
                    let _ = previous.join();
                }
                let mut pump = factory();
                run(pump.as_mut(), &config, &status, &stopped);
            });
        match spawned {
            Ok(thread) => {
                control.worker = Some(Running { _stop: stop });
                control.last = Some(thread);
            }
            Err(error) => {
                tracing::warn!(%error, output = self.name, "network output thread");
                let mut status = self.status.lock_unpoisoned();
                status.running = false;
                status.error = Some(error.to_string());
            }
        }
    }

    /// Stops and waits, so receivers are released before the app exits.
    pub fn shutdown(&self) {
        self.set_enabled(false);
        let Some(last) = self.control.lock_unpoisoned().last.take() else {
            return;
        };
        let deadline = Instant::now() + SHUTDOWN_WAIT;
        while !last.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        if last.is_finished() {
            let _ = last.join();
        } else {
            tracing::warn!(
                output = self.name,
                "the network output did not stop in time"
            );
        }
    }
}

fn run<C: Clone + Send + 'static>(
    pump: &mut dyn Pump<Config = C>,
    config: &Mutex<C>,
    status: &Mutex<NetStatus>,
    stop: &Receiver<()>,
) {
    let mut next = Instant::now();
    loop {
        let current = config.lock_unpoisoned().clone();
        let result = pump.tick(&current);
        {
            let mut status = status.lock_unpoisoned();
            match result {
                Ok(sent) => {
                    status.packets += sent;
                    status.error = None;
                }
                Err(error) => status.error = Some(error),
            }
        }
        // A late round is skipped, never made up for in a burst.
        next = (next + pump.period(&current)).max(Instant::now());
        let wait = next.saturating_duration_since(Instant::now());
        if stop.recv_timeout(wait) != Err(RecvTimeoutError::Timeout) {
            break;
        }
    }
    pump.finish();
}

/// A UDP socket aimed by name, looked up on the worker thread.
#[derive(Default)]
pub(crate) struct Destination {
    wanted: Option<(String, u16)>,
    found: Option<(UdpSocket, SocketAddr)>,
    failed: Option<(Instant, String)>,
}

impl Destination {
    /// The socket and address for `name:port`, remembered until they change.
    pub(crate) fn resolve(
        &mut self,
        name: &str,
        port: u16,
    ) -> Result<(&UdpSocket, SocketAddr), String> {
        let wanted = (name.to_owned(), port);
        if self.wanted.as_ref() != Some(&wanted) {
            *self = Self {
                wanted: Some(wanted),
                ..Self::default()
            };
        }
        if let Some((at, error)) = &self.failed {
            if at.elapsed() < RETRY_LOOKUP {
                return Err(error.clone());
            }
        }
        if self.found.is_none() {
            match look_up(name, port) {
                Ok(found) => (self.found, self.failed) = (Some(found), None),
                Err(error) => {
                    self.failed = Some((Instant::now(), error.clone()));
                    return Err(error);
                }
            }
        }
        match &self.found {
            Some((socket, address)) => Ok((socket, *address)),
            None => Err(format!("cannot find {name}")),
        }
    }
}

fn look_up(name: &str, port: u16) -> Result<(UdpSocket, SocketAddr), String> {
    let addresses: Vec<SocketAddr> = (name, port)
        .to_socket_addrs()
        .map_err(|error| format!("cannot find {name}: {error}"))?
        .collect();
    let address = addresses
        .iter()
        .find(|a| a.is_ipv4())
        .or_else(|| addresses.first())
        .copied()
        .ok_or_else(|| format!("cannot find {name}"))?;
    let socket = open(address).map_err(|error| format!("cannot open a network socket: {error}"))?;
    Ok((socket, address))
}

fn open(to: SocketAddr) -> std::io::Result<UdpSocket> {
    let socket = match to {
        SocketAddr::V4(_) => UdpSocket::bind("0.0.0.0:0")?,
        SocketAddr::V6(_) => UdpSocket::bind("[::]:0")?,
    };
    // Art-Net may be aimed at a broadcast address.
    if to.is_ipv4() {
        socket.set_broadcast(true)?;
    }
    Ok(socket)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

    struct Counter(Arc<AtomicUsize>);

    impl Pump for Counter {
        type Config = bool;

        fn tick(&mut self, fail: &bool) -> Result<u64, String> {
            match fail {
                true => Err("no".into()),
                false => Ok(1),
            }
        }

        fn period(&self, _: &bool) -> Duration {
            Duration::from_millis(2)
        }

        fn finish(&mut self) {
            self.0.fetch_add(1, SeqCst);
        }
    }

    fn wait_for(what: impl Fn() -> bool) {
        let deadline = Instant::now() + SHUTDOWN_WAIT;
        while !what() {
            assert!(Instant::now() < deadline, "timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn off_by_default_and_says_goodbye_on_each_stop() {
        let built = Arc::new(AtomicUsize::new(0));
        let goodbyes = Arc::new(AtomicUsize::new(0));
        let (b, g) = (Arc::clone(&built), Arc::clone(&goodbyes));
        let output = NetOutput::new("test", false, move || {
            b.fetch_add(1, SeqCst);
            Box::new(Counter(Arc::clone(&g))) as Box<dyn Pump<Config = bool>>
        });
        assert!(!output.is_enabled());
        assert_eq!(built.load(SeqCst), 0);
        output.set_enabled(true);
        output.set_enabled(true);
        wait_for(|| output.status().packets > 2);
        output.set_config(true);
        wait_for(|| output.status().error.as_deref() == Some("no"));
        output.set_enabled(false);
        output.set_config(false);
        output.set_enabled(true);
        wait_for(|| built.load(SeqCst) == 2);
        assert_eq!(goodbyes.load(SeqCst), 1, "the old worker finished first");
        output.shutdown();
        assert_eq!(goodbyes.load(SeqCst), 2);
        assert!(!output.status().running);
    }
}
