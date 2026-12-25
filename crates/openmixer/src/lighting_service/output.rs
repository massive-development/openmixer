//! The UDP side: where frames go, and letting go of the device when that changes or ends.

use super::EffectiveLightingMode;
use om_lighting::{ddp_packets, realtime_exit_packet, sound_sync_packet, SpectrumFrame};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::time::Duration;

/// Zero frames sent on leaving sound sync, so that effects do not freeze on the last sound.
const SILENT_FRAMES: usize = 8;
pub(super) const SYNC_PERIOD: Duration = Duration::from_millis(20);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Target {
    pub mode: EffectiveLightingMode,
    pub destination: SocketAddr,
}

struct Link {
    target: Target,
    socket: UdpSocket,
    /// The device's notifier port, where the realtime exit packet goes.
    exit_port: u16,
    /// Something reached the socket, so the device may have to be let go of.
    used: bool,
}

/// The current destination and the packet counters, which outlive it.
pub(super) struct Output {
    /// Used when the device does not report its own.
    notifier_port: u16,
    link: Option<Link>,
    counter: u8,
    sequence: u8,
}

impl Output {
    pub fn new(notifier_port: u16) -> Self {
        Self {
            notifier_port,
            link: None,
            counter: 0,
            sequence: 0,
        }
    }

    /// Points at `target`, leaving the old destination first when it differs. `reported` is the
    /// device's notifier port, 0 while unknown.
    pub fn aim(&mut self, target: Option<Target>, reported: u16) -> Result<(), String> {
        if self.link.as_ref().map(|link| link.target) == target {
            if let (Some(link), 1..) = (&mut self.link, reported) {
                link.exit_port = reported;
            }
            return Ok(());
        }
        self.leave();
        let Some(target) = target else {
            return Ok(());
        };
        let socket = open(target.destination)
            .map_err(|error| format!("cannot open a network socket: {error}"))?;
        self.link = Some(Link {
            target,
            socket,
            exit_port: match reported {
                0 => self.notifier_port,
                port => port,
            },
            used: false,
        });
        Ok(())
    }

    pub fn is_streaming(&self) -> bool {
        self.link.as_ref().is_some_and(|link| link.used)
    }

    pub fn send_sound(&mut self, frame: &SpectrumFrame) -> Result<(), String> {
        let packet = sound_sync_packet(frame, self.counter);
        self.counter = self.counter.wrapping_add(1);
        self.send(std::iter::once(packet))
    }

    pub fn send_pixels(&mut self, pixels: &[[u8; 3]]) -> Result<(), String> {
        let packets = ddp_packets(pixels, &mut self.sequence);
        self.send(packets)
    }

    fn send<P: AsRef<[u8]>>(&mut self, packets: impl IntoIterator<Item = P>) -> Result<(), String> {
        let Some(link) = &mut self.link else {
            return Ok(());
        };
        for packet in packets {
            link.socket
                .send_to(packet.as_ref(), link.target.destination)
                .map_err(|error| format!("cannot send to the device: {error}"))?;
            link.used = true;
        }
        Ok(())
    }

    /// Tells the device the stream is over. Takes up to 140 ms for sound sync.
    pub fn leave(&mut self) {
        let Some(link) = self.link.take().filter(|link| link.used) else {
            return;
        };
        match link.target.mode {
            EffectiveLightingMode::WledEffects => self.send_silence(&link),
            EffectiveLightingMode::Pixels => {
                let notifier = SocketAddr::new(link.target.destination.ip(), link.exit_port);
                if let Err(error) = link.socket.send_to(&realtime_exit_packet(), notifier) {
                    tracing::debug!(%error, "lighting exit packet not sent");
                }
            }
            EffectiveLightingMode::Off => {}
        }
    }

    fn send_silence(&mut self, link: &Link) {
        for sent in 0..SILENT_FRAMES {
            if sent > 0 {
                std::thread::sleep(SYNC_PERIOD);
            }
            let packet = sound_sync_packet(&SpectrumFrame::silent(), self.counter);
            self.counter = self.counter.wrapping_add(1);
            if let Err(error) = link.socket.send_to(&packet, link.target.destination) {
                tracing::debug!(%error, "lighting silent frame not sent");
                return;
            }
        }
    }
}

fn open(destination: SocketAddr) -> std::io::Result<UdpSocket> {
    let local: SocketAddr = match destination {
        SocketAddr::V4(_) => (Ipv4Addr::UNSPECIFIED, 0).into(),
        SocketAddr::V6(_) => (Ipv6Addr::UNSPECIFIED, 0).into(),
    };
    let socket = UdpSocket::bind(local)?;
    // A full send buffer drops the frame rather than holding up the next.
    socket.set_nonblocking(true)?;
    if destination.ip().is_multicast() {
        socket.set_multicast_ttl_v4(1)?;
        socket.set_multicast_loop_v4(false)?;
    }
    Ok(socket)
}
