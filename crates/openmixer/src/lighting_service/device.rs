//! Watching the device. Name lookups (slow for some `.local` names) and the HTTP probe run on a
//! short-lived thread, so frames keep their pace while the device is slow or gone.

use super::LightingStatus;
use om_lighting::{udp_host, WledClient, WledProbe};
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

const PROBE_INTERVAL: Duration = Duration::from_secs(5);

enum Report {
    Address(Result<IpAddr, String>),
    Probe(Result<WledProbe, String>),
}

/// What is known about the configured device.
pub(super) struct Watch {
    host: String,
    sync_port: u16,
    refresh: u64,
    pending: Option<Receiver<Report>>,
    due: Instant,
    /// The last address the host name gave.
    pub address: Option<IpAddr>,
    pub address_error: Option<String>,
    /// At least one probe has finished, well or not.
    pub probed: bool,
    /// The last probe that answered, kept through later failures.
    pub known: Option<WledProbe>,
    /// The last settled answer on whether the device takes sound sync.
    pub sound_sync: bool,
    pub probe_error: Option<String>,
}

impl Watch {
    pub fn new() -> Self {
        Self {
            host: String::new(),
            sync_port: 0,
            refresh: 0,
            pending: None,
            due: Instant::now(),
            address: None,
            address_error: None,
            probed: false,
            known: None,
            sound_sync: false,
            probe_error: None,
        }
    }

    /// Follows the settings, takes in what a lookup reported and starts the next one when due.
    pub fn poll(&mut self, host: &str, sync_port: u16, refresh: u64) -> Polled {
        let moved = host != self.host;
        if moved {
            *self = Self {
                host: host.to_owned(),
                sync_port,
                refresh,
                ..Self::new()
            };
        } else if (sync_port, refresh) != (self.sync_port, self.refresh) {
            (self.sync_port, self.refresh) = (sync_port, refresh);
            self.pending = None;
            self.due = Instant::now();
        }
        let probe = self.take_reports();
        self.look_up_when_due();
        Polled { moved, probe }
    }

    fn take_reports(&mut self) -> Option<Result<WledProbe, String>> {
        let mut probe = None;
        while let Some(pending) = &self.pending {
            match pending.try_recv() {
                Ok(Report::Address(Ok(address))) => {
                    self.address = Some(address);
                    self.address_error = None;
                }
                Ok(Report::Address(Err(error))) => self.address_error = Some(error),
                Ok(Report::Probe(result)) => {
                    self.probed = true;
                    self.probe_error = result.as_ref().err().cloned();
                    if let Ok(found) = &result {
                        if found.audio_reactive_known {
                            self.sound_sync =
                                found.audio_reactive_supported && found.audio_reactive_ready;
                        }
                        self.known = Some(found.clone());
                    }
                    probe = Some(result);
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => self.pending = None,
            }
        }
        probe
    }

    fn look_up_when_due(&mut self) {
        if self.pending.is_some() || Instant::now() < self.due {
            return;
        }
        self.due = Instant::now() + PROBE_INTERVAL;
        let (report, pending) = mpsc::channel();
        let (host, sync_port) = (self.host.clone(), self.sync_port);
        // Detached: each request is bounded, and a stopped worker just drops the receiver.
        let spawned = std::thread::Builder::new()
            .name("om-lighting-probe".into())
            .spawn(move || {
                let _ = report.send(Report::Address(resolve(&host)));
                let probe = WledClient::new()
                    .probe(&host, sync_port)
                    .map_err(|error| error.to_string());
                let _ = report.send(Report::Probe(probe));
            });
        match spawned {
            Ok(_) => self.pending = Some(pending),
            Err(error) => self.probe_error = Some(error.to_string()),
        }
    }
}

pub(super) struct Polled {
    /// The host changed, so what the status says about the device is stale.
    pub moved: bool,
    /// A probe that just finished.
    pub probe: Option<Result<WledProbe, String>>,
}

/// Why `host` cannot be used, in the user's words.
pub(super) fn check_host(host: &str) -> Result<(), String> {
    if host.is_empty() {
        return Err("set the WLED device's host first".into());
    }
    udp_host(host).map(drop).map_err(|error| error.to_string())
}

// IPv4 first: WLED speaks it, and `.local` names may also give a link-local IPv6 address.
fn resolve(host: &str) -> Result<IpAddr, String> {
    let name = udp_host(host).map_err(|error| error.to_string())?;
    let addresses: Vec<SocketAddr> = (name.as_str(), 0)
        .to_socket_addrs()
        .map_err(|error| format!("cannot find {name}: {error}"))?
        .collect();
    addresses
        .iter()
        .find(|address| address.is_ipv4())
        .or_else(|| addresses.first())
        .map(SocketAddr::ip)
        .ok_or_else(|| format!("cannot find {name}"))
}

pub(super) fn forget_device(status: &mut LightingStatus) {
    status.device_name.clear();
    status.firmware.clear();
    status.device_leds = 0;
    status.reachable = false;
    status.audio_sync_ready = false;
    status.live = false;
    status.live_mode.clear();
    status.live_source.clear();
    status.frames_sent = 0;
    status.last_error = None;
}

/// A failed probe keeps the device's name and size, which have not changed, and an unreadable
/// config keeps the last answer on audio sync.
pub(super) fn apply_probe(status: &mut LightingStatus, probe: &Result<WledProbe, String>) {
    status.reachable = probe.is_ok();
    let Ok(probe) = probe else {
        status.audio_sync_ready = false;
        status.live = false;
        return;
    };
    let info = &probe.info;
    status.device_name.clone_from(&info.name);
    status.firmware.clone_from(&info.version);
    status.device_leds = info.led_count;
    if probe.audio_reactive_known {
        status.audio_sync_ready = probe.audio_reactive_ready;
    }
    status.live = info.live;
    status.live_mode.clone_from(&info.live_mode);
    status.live_source.clone_from(&info.live_source);
}
