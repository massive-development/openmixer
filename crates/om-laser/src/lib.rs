//! Laser output over Ether Dream (TCP) and IDN (UDP): the protocols, a few moving patterns and the
//! safety gate every point passes through. Original code from the public protocol descriptions.
//!
//! This is not a safety system and makes no regulatory claim. A laser rig needs a qualified
//! operator, a hardware emergency stop and a beam path checked by a person.

mod etherdream;
mod gate;
mod idn;
mod pattern;

pub use etherdream::EtherDream;
pub use gate::{Gate, Limits, MIN_EXTENT};
pub use idn::Idn;
pub use pattern::{frame, Pattern, MIN_VISIBLE_SIZE};

use serde::{Deserialize, Serialize};

/// Points per second sent to the scanners.
pub const POINT_RATE: u32 = 20_000;
/// Points in one frame; an IDN frame of this size fits one Ethernet datagram.
pub const FRAME_POINTS: usize = 180;

/// One scanner position. Full scale is the projector's whole field; `y` is up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Point {
    pub x: i16,
    pub y: i16,
    pub rgb: [u8; 3],
}

impl Point {
    pub fn lit(&self) -> bool {
        self.rgb != [0; 3]
    }

    pub fn blanked(self) -> Self {
        Self {
            rgb: [0; 3],
            ..self
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Protocol {
    #[default]
    Idn,
    EtherDream,
}

#[derive(Debug, thiserror::Error)]
pub enum LaserError {
    #[error("laser connection: {0}")]
    Io(#[from] std::io::Error),
    #[error("laser host: {0}")]
    Host(String),
    #[error("the DAC refused: {0}")]
    Refused(&'static str),
    #[error("the DAC ran out of points")]
    Underrun,
    #[error("the laser device stopped answering")]
    Lost,
}

/// An open connection to a DAC. Dropping it closes the connection; [`Dac::close`] blanks first.
pub trait Dac: Send {
    /// Sends one frame, blocking until the device is ready for it (this paces the stream).
    fn send(&mut self, frame: &[Point]) -> Result<(), LaserError>;

    /// Blanks and stops the output, as well as the connection still allows.
    fn close(&mut self);
}

/// Connects to `host` (name or address, optional `:port`). Nothing is lit until [`Dac::send`].
pub fn connect(protocol: Protocol, host: &str) -> Result<Box<dyn Dac>, LaserError> {
    Ok(match protocol {
        Protocol::Idn => Box::new(Idn::connect(host)?),
        Protocol::EtherDream => Box::new(EtherDream::connect(host)?),
    })
}

fn resolve(host: &str, port: u16) -> Result<std::net::SocketAddr, LaserError> {
    use std::net::ToSocketAddrs;
    let host = host.trim();
    let found = if host.contains(':') {
        host.to_socket_addrs()
    } else {
        (host, port).to_socket_addrs()
    };
    found
        .ok()
        .and_then(|mut all| all.find(|a| a.is_ipv4()))
        .ok_or_else(|| LaserError::Host(format!("cannot resolve '{host}'")))
}
