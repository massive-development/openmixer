//! Ether Dream over TCP, from the public protocol page (little-endian, every command answered).
//! The DAC itself stops output on underflow and on a lost link; we disarm on either.

use crate::{resolve, Dac, LaserError, Point, POINT_RATE};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

pub const PORT: u16 = 7765;
const TIMEOUT: Duration = Duration::from_millis(500);
/// Points kept queued: 40 ms, well inside the smallest DAC buffer.
const TARGET_FULLNESS: usize = 800;
const PLAYING: u8 = 2;
const IDLE: u8 = 0;
const UNDERFLOW: u16 = 1 << 1;

#[derive(Debug, Clone, Copy)]
struct Status {
    light_engine: u8,
    playback: u8,
    playback_flags: u16,
    fullness: usize,
}

pub struct EtherDream {
    stream: TcpStream,
    status: Status,
    playing: bool,
    closed: bool,
}

/// The bytes of one `d` command.
fn data_command(frame: &[Point]) -> Vec<u8> {
    let mut out = Vec::with_capacity(3 + frame.len() * 18);
    out.push(b'd');
    out.extend((frame.len() as u16).to_le_bytes());
    for p in frame {
        let [r, g, b] = p.rgb.map(|c| u16::from(c) * 257);
        out.extend(0u16.to_le_bytes());
        out.extend(p.x.to_le_bytes());
        out.extend(p.y.to_le_bytes());
        for value in [r, g, b, r.max(g).max(b), 0, 0] {
            out.extend(value.to_le_bytes());
        }
    }
    out
}

fn begin_command(rate: u32) -> [u8; 7] {
    let mut out = [b'b', 0, 0, 0, 0, 0, 0];
    out[3..].copy_from_slice(&rate.to_le_bytes());
    out
}

impl EtherDream {
    /// Connects and prepares the stream. An emergency stop is reported, never cleared from here.
    pub fn connect(host: &str) -> Result<Self, LaserError> {
        let stream = TcpStream::connect_timeout(&resolve(host, PORT)?, TIMEOUT)?;
        stream.set_read_timeout(Some(TIMEOUT))?;
        stream.set_write_timeout(Some(TIMEOUT))?;
        stream.set_nodelay(true)?;
        let mut dac = Self {
            stream,
            status: Status {
                light_engine: 0,
                playback: IDLE,
                playback_flags: 0,
                fullness: 0,
            },
            playing: false,
            closed: false,
        };
        dac.response()?;
        if dac.status.light_engine != 0 {
            return Err(LaserError::Refused(
                "it is in emergency stop or not ready; clear it at the projector",
            ));
        }
        if dac.status.playback != IDLE {
            dac.command(b"s", "stop")?;
        }
        dac.command(b"p", "prepare")?;
        Ok(dac)
    }

    /// Reads one `dac_response`; true when it was an ACK.
    fn response(&mut self) -> Result<bool, LaserError> {
        let mut b = [0u8; 22];
        self.stream
            .read_exact(&mut b)
            .map_err(|_| LaserError::Lost)?;
        let word = |at: usize| u16::from_le_bytes([b[at], b[at + 1]]);
        self.status = Status {
            light_engine: b[3],
            playback: b[4],
            playback_flags: word(8),
            fullness: usize::from(word(12)),
        };
        Ok(b[0] == b'a')
    }

    fn command(&mut self, bytes: &[u8], name: &'static str) -> Result<(), LaserError> {
        self.stream.write_all(bytes)?;
        if self.response()? {
            Ok(())
        } else {
            Err(LaserError::Refused(name))
        }
    }

    fn check(&self) -> Result<(), LaserError> {
        if self.status.light_engine != 0 {
            return Err(LaserError::Refused("emergency stop"));
        }
        if self.playing
            && (self.status.playback != PLAYING || self.status.playback_flags & UNDERFLOW != 0)
        {
            return Err(LaserError::Underrun);
        }
        Ok(())
    }
}

impl Dac for EtherDream {
    fn send(&mut self, frame: &[Point]) -> Result<(), LaserError> {
        let waiting = Instant::now();
        while self.playing && self.status.fullness + frame.len() > TARGET_FULLNESS {
            std::thread::sleep(Duration::from_millis(2));
            self.command(b"?", "ping")?;
            self.check()?;
            if waiting.elapsed() > TIMEOUT {
                return Err(LaserError::Lost);
            }
        }
        self.command(&data_command(frame), "data")?;
        self.check()?;
        if !self.playing && self.status.fullness + frame.len() > TARGET_FULLNESS {
            self.command(&begin_command(POINT_RATE), "begin")?;
            self.playing = true;
        }
        Ok(())
    }

    fn close(&mut self) {
        if !std::mem::replace(&mut self.closed, true) {
            // Stop returns the DAC to idle with its outputs at zero; nothing to do if it fails.
            let _ = self.command(b"s", "stop");
        }
    }
}

impl Drop for EtherDream {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread::JoinHandle;

    fn reply(command: u8, playback: u8, flags: u16, fullness: u16) -> [u8; 22] {
        let mut b = [0u8; 22];
        b[0] = b'a';
        b[1] = command;
        b[4] = playback;
        b[8..10].copy_from_slice(&flags.to_le_bytes());
        b[12..14].copy_from_slice(&fullness.to_le_bytes());
        b
    }

    /// A DAC that acknowledges everything and underflows after `good` data commands. Returns the
    /// command bytes it saw.
    fn fake(good: usize) -> (String, JoinHandle<Vec<u8>>) {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let host = server.local_addr().unwrap().to_string();
        let thread = std::thread::spawn(move || {
            let (mut s, _) = server.accept().unwrap();
            s.write_all(&reply(b'?', IDLE, 0, 0)).unwrap();
            let (mut seen, mut playing, mut data) = (Vec::new(), IDLE, 0);
            let mut command = [0u8; 1];
            while s.read_exact(&mut command).is_ok() {
                let c = command[0];
                seen.push(c);
                let mut flags = 0;
                if c == b'd' {
                    let mut n = [0u8; 2];
                    s.read_exact(&mut n).unwrap();
                    let mut points = vec![0; usize::from(u16::from_le_bytes(n)) * 18];
                    s.read_exact(&mut points).unwrap();
                    data += 1;
                    if data > good {
                        flags = UNDERFLOW;
                        playing = IDLE;
                    }
                } else if c == b'b' {
                    s.read_exact(&mut [0u8; 6]).unwrap();
                    playing = PLAYING;
                }
                let full = if playing == PLAYING {
                    0
                } else {
                    (data * 500) as u16
                };
                if s.write_all(&reply(c, playing, flags, full)).is_err() {
                    break;
                }
            }
            seen
        });
        (host, thread)
    }

    #[test]
    fn packets_match_the_protocol_layout() {
        let p = Point {
            x: -2,
            y: 258,
            rgb: [255, 0, 1],
        };
        let bytes = data_command(&[p]);
        assert_eq!(bytes.len(), 3 + 18);
        assert_eq!(&bytes[..9], &[b'd', 1, 0, 0, 0, 0xFE, 0xFF, 2, 1]);
        assert_eq!(&bytes[9..17], &[255, 255, 0, 0, 1, 1, 255, 255]);
        assert_eq!(begin_command(20_000), [b'b', 0, 0, 0x20, 0x4E, 0, 0]);
    }

    #[test]
    fn an_underrun_is_reported_and_the_dac_is_stopped() {
        let (host, thread) = fake(3);
        let mut dac = EtherDream::connect(&host).unwrap();
        let frame = [Point::default(); 500];
        let error = loop {
            if let Err(error) = dac.send(&frame) {
                break error;
            }
        };
        assert!(matches!(error, LaserError::Underrun), "{error}");
        drop(dac);
        let seen = thread.join().unwrap();
        assert_eq!(seen.first(), Some(&b'p'));
        assert_eq!(seen.last(), Some(&b's'));
    }

    #[test]
    fn a_silent_dac_is_a_lost_connection() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let host = server.local_addr().unwrap().to_string();
        assert!(matches!(EtherDream::connect(&host), Err(LaserError::Lost)));
    }
}
