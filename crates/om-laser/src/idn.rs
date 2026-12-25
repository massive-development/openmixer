//! IDN over UDP: IDN-Hello realtime packets carrying IDN-Stream discrete-mode frames, from the
//! public ILDA specifications (big-endian). Frames are sent with the `once` flag, so a stream that
//! stops leaves nothing repeating, and the unit is pinged so a lost one disarms the output.

use crate::{resolve, Dac, LaserError, Point, POINT_RATE};
use std::io::ErrorKind;
use std::net::UdpSocket;
use std::time::{Duration, Instant};

pub const PORT: u16 = 7255;
const PING_REQUEST: u8 = 0x08;
const PING_RESPONSE: u8 = 0x09;
const CHANNEL_MESSAGE: u8 = 0x40;
const CLOSE: u8 = 0x44;
const FRAME_CHUNK: u16 = 0x02;
const VOID_CHUNK: u16 = 0x00;
const WITH_CONFIG: u16 = 0xC000;
const ROUTING: u8 = 0x01;
const CLOSE_CHANNEL: u8 = 0x02;
const DISCRETE_MODE: u8 = 0x02;
const ONCE: u32 = 0x01 << 24;
/// X and Y at 16 bit, then red 638 nm, green 532 nm, blue 460 nm; padded to whole 32-bit words.
const TAGS: [u16; 8] = [
    0x4200, 0x4010, 0x4210, 0x4010, 0x527E, 0x5214, 0x51CC, 0x0000,
];
const PING_EVERY: Duration = Duration::from_millis(200);
/// A unit silent for this long is gone.
const LOST_AFTER: Duration = Duration::from_millis(800);

fn hello(command: u8, sequence: u16) -> Vec<u8> {
    let s = sequence.to_be_bytes();
    vec![command, 0, s[0], s[1]]
}

/// One channel message: header, channel configuration, then `data`.
fn message(sequence: u16, chunk: u16, flags: u8, timestamp: u32, data: &[u8]) -> Vec<u8> {
    let size = 8 + 4 + TAGS.len() * 2 + data.len();
    let mut out = hello(CHANNEL_MESSAGE, sequence);
    out.extend((size as u16).to_be_bytes());
    out.extend((WITH_CONFIG | chunk).to_be_bytes());
    out.extend(timestamp.to_be_bytes());
    out.extend([(TAGS.len() / 2) as u8, flags, 0, DISCRETE_MODE]);
    out.extend(TAGS.iter().flat_map(|t| t.to_be_bytes()));
    out.extend_from_slice(data);
    out
}

fn duration_us(points: usize) -> u32 {
    (points as u64 * 1_000_000 / u64::from(POINT_RATE)) as u32
}

fn frame_data(frame: &[Point]) -> Vec<u8> {
    let mut data = Vec::with_capacity(4 + frame.len() * 7);
    data.extend((ONCE | duration_us(frame.len())).to_be_bytes());
    for p in frame {
        data.extend(p.x.to_be_bytes());
        data.extend(p.y.to_be_bytes());
        data.extend(p.rgb);
    }
    data
}

pub struct Idn {
    socket: UdpSocket,
    sequence: u16,
    started: Instant,
    due: Instant,
    pinged: Instant,
    heard: Instant,
    closed: bool,
}

impl Idn {
    /// Sends one ping and waits for the answer, so a wrong address fails before anything is lit.
    pub fn connect(host: &str) -> Result<Self, LaserError> {
        let socket = UdpSocket::bind("0.0.0.0:0")?;
        socket.connect(resolve(host, PORT)?)?;
        socket.set_read_timeout(Some(LOST_AFTER))?;
        socket.send(&hello(PING_REQUEST, 0))?;
        let mut buf = [0u8; 64];
        let answered = socket
            .recv(&mut buf)
            .is_ok_and(|n| n >= 4 && buf[0] == PING_RESPONSE);
        if !answered {
            return Err(LaserError::Lost);
        }
        socket.set_nonblocking(true)?;
        let now = Instant::now();
        Ok(Self {
            socket,
            sequence: 0,
            started: now,
            due: now,
            pinged: now,
            heard: now,
            closed: false,
        })
    }

    fn next(&mut self) -> u16 {
        self.sequence = self.sequence.wrapping_add(1);
        self.sequence
    }

    /// Takes in ping answers, pings again when due, and gives up on a silent unit.
    fn keep_alive(&mut self) -> Result<(), LaserError> {
        let mut buf = [0u8; 64];
        loop {
            match self.socket.recv(&mut buf) {
                Ok(n) if n >= 4 && buf[0] == PING_RESPONSE => self.heard = Instant::now(),
                Ok(_) => {}
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(_) => return Err(LaserError::Lost),
            }
        }
        if self.heard.elapsed() > LOST_AFTER {
            return Err(LaserError::Lost);
        }
        if self.pinged.elapsed() >= PING_EVERY {
            self.pinged = Instant::now();
            let sequence = self.next();
            self.socket.send(&hello(PING_REQUEST, sequence))?;
        }
        Ok(())
    }

    fn put(&mut self, chunk: u16, flags: u8, data: &[u8]) -> Result<(), LaserError> {
        let timestamp = self.started.elapsed().as_micros() as u32;
        let sequence = self.next();
        self.socket
            .send(&message(sequence, chunk, flags, timestamp, data))?;
        Ok(())
    }
}

impl Dac for Idn {
    fn send(&mut self, frame: &[Point]) -> Result<(), LaserError> {
        std::thread::sleep(self.due.saturating_duration_since(Instant::now()));
        self.keep_alive()?;
        self.put(FRAME_CHUNK, ROUTING, &frame_data(frame))?;
        // After a stall, carry on from now rather than sending a burst.
        self.due = self.due.max(Instant::now() - Duration::from_millis(20))
            + Duration::from_micros(u64::from(duration_us(frame.len())));
        Ok(())
    }

    fn close(&mut self) {
        if std::mem::replace(&mut self.closed, true) {
            return;
        }
        // An empty frame voids the frame buffer; then the channel and the link are closed. Sent
        // twice because UDP may drop one, and nothing more can be done if the unit is gone.
        for _ in 0..2 {
            let _ = self.put(FRAME_CHUNK, ROUTING, &frame_data(&[]));
            let _ = self.put(VOID_CHUNK, ROUTING | CLOSE_CHANNEL, &[]);
        }
        let sequence = self.next();
        let _ = self.socket.send(&hello(CLOSE, sequence));
    }
}

impl Drop for Idn {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit() -> (UdpSocket, String) {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let host = socket.local_addr().unwrap().to_string();
        (socket, host)
    }

    fn answer_one_ping(unit: &UdpSocket) {
        let mut buf = [0u8; 2048];
        let (_, from) = unit.recv_from(&mut buf).unwrap();
        assert_eq!(buf[0], PING_REQUEST);
        unit.send_to(&[PING_RESPONSE, 0, buf[2], buf[3]], from)
            .unwrap();
    }

    #[test]
    fn a_frame_message_matches_the_specified_layout() {
        let p = Point {
            x: -2,
            y: 258,
            rgb: [1, 2, 3],
        };
        let m = message(7, FRAME_CHUNK, ROUTING, 0x0102_0304, &frame_data(&[p, p]));
        assert_eq!(&m[..4], &[0x40, 0, 0, 7]);
        // Size, content id (channel 0 with configuration, frame chunk), timestamp.
        assert_eq!(&m[4..12], &[0, 46, 0xC0, 0x02, 1, 2, 3, 4]);
        assert_eq!(&m[12..18], &[4, 0x01, 0, 0x02, 0x42, 0x00]);
        // Once, 100 microseconds, then X, Y, R, G, B.
        assert_eq!(&m[32..36], &[0x01, 0, 0, 100]);
        assert_eq!(&m[36..43], &[0xFF, 0xFE, 1, 2, 1, 2, 3]);
        assert_eq!(m.len(), 4 + 46);
    }

    #[test]
    fn a_silent_unit_is_lost_and_close_blanks_then_closes() {
        let (socket, host) = unit();
        let server = std::thread::spawn(move || {
            answer_one_ping(&socket);
            let mut seen = Vec::new();
            let mut buf = [0u8; 2048];
            while let Ok(n) = socket.recv(&mut buf) {
                seen.push(buf[..n].to_vec());
                if buf[0] == CLOSE {
                    break;
                }
            }
            seen
        });
        let mut dac = Idn::connect(&host).unwrap();
        let frame = [Point::default(); 180];
        let error = loop {
            if let Err(error) = dac.send(&frame) {
                break error;
            }
        };
        assert!(matches!(error, LaserError::Lost));
        drop(dac);
        let seen = server.join().unwrap();
        assert_eq!(seen.last().unwrap()[0], CLOSE);
        let closing = &seen[seen.len() - 2];
        assert_eq!(closing[13], ROUTING | CLOSE_CHANNEL);
        // The last frame before closing is empty: header plus the chunk header only.
        assert_eq!(seen[seen.len() - 3].len(), 4 + 28 + 4);
    }

    #[test]
    fn an_absent_unit_cannot_be_connected() {
        let (_quiet, host) = unit();
        assert!(Idn::connect(&host).is_err());
    }
}
