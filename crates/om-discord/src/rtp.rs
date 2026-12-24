//! Voice UDP packets: IP discovery and RTP with `aead_xchacha20_poly1305_rtpsize` transport
//! encryption (layout checked against songbird 0.6.1).

use chacha20poly1305::aead::{AeadInPlace, KeyInit};
use chacha20poly1305::{Tag, XChaCha20Poly1305, XNonce};

pub const MODE: &str = "aead_xchacha20_poly1305_rtpsize";
/// 20 ms at 48 kHz.
pub const SAMPLES_PER_FRAME: u32 = 960;
/// An Opus frame of silence, sent before a pause so the far end does not smear the last sound.
pub(crate) const SILENCE: [u8; 3] = [0xF8, 0xFF, 0xFE];
const HEADER_LEN: usize = 12;
const TAG_LEN: usize = 16;
const COUNTER_LEN: usize = 4;
const DISCOVERY_LEN: usize = 74;

/// A decrypted RTP packet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RtpFrame {
    pub counter: u32,
    pub seq: u16,
    pub timestamp: u32,
    pub ssrc: u32,
    pub payload: Vec<u8>,
}

/// Header, encrypted Opus, tag, then the nonce counter. Empty only if the cipher refuses the input,
/// which needs a payload far beyond any datagram.
pub fn encrypt_rtp_frame(
    key: &[u8; 32],
    counter: u32,
    seq: u16,
    timestamp: u32,
    ssrc: u32,
    opus_payload: &[u8],
) -> Vec<u8> {
    let header = rtp_header(seq, timestamp, ssrc);
    let mut body = opus_payload.to_vec();
    let cipher = XChaCha20Poly1305::new(key.into());
    let Ok(tag) = cipher.encrypt_in_place_detached(&nonce(counter), &header, &mut body) else {
        return Vec::new();
    };
    [&header[..], &body, &tag, &counter.to_be_bytes()].concat()
}

/// The inverse of [`encrypt_rtp_frame`]; `None` if the packet is short or fails authentication.
pub fn decrypt_rtp_frame(key: &[u8; 32], packet: &[u8]) -> Option<RtpFrame> {
    let (rest, counter) = packet.split_last_chunk::<COUNTER_LEN>()?;
    let (header, rest) = rest.split_first_chunk::<HEADER_LEN>()?;
    let (body, tag) = rest.split_last_chunk::<TAG_LEN>()?;
    let counter = u32::from_be_bytes(*counter);
    let mut payload = body.to_vec();
    XChaCha20Poly1305::new(key.into())
        .decrypt_in_place_detached(&nonce(counter), header, &mut payload, Tag::from_slice(tag))
        .ok()?;
    Some(RtpFrame {
        counter,
        seq: u16::from_be_bytes([header[2], header[3]]),
        timestamp: u32::from_be_bytes([header[4], header[5], header[6], header[7]]),
        ssrc: u32::from_be_bytes([header[8], header[9], header[10], header[11]]),
        payload,
    })
}

// Version 2, payload type 120 (Opus), no padding, extension or CSRC list.
fn rtp_header(seq: u16, timestamp: u32, ssrc: u32) -> [u8; HEADER_LEN] {
    let mut header = [0; HEADER_LEN];
    header[0] = 0x80;
    header[1] = 0x78;
    header[2..4].copy_from_slice(&seq.to_be_bytes());
    header[4..8].copy_from_slice(&timestamp.to_be_bytes());
    header[8..].copy_from_slice(&ssrc.to_be_bytes());
    header
}

// The counter fills the first four nonce bytes; the other twenty stay zero.
fn nonce(counter: u32) -> XNonce {
    let mut nonce = XNonce::default();
    nonce[..COUNTER_LEN].copy_from_slice(&counter.to_be_bytes());
    nonce
}

/// The running sequence, timestamp and nonce numbers of one voice connection.
pub(crate) struct RtpSender {
    key: [u8; 32],
    ssrc: u32,
    seq: u16,
    timestamp: u32,
    counter: u32,
}

impl RtpSender {
    /// `seed` holds the random starting values.
    pub(crate) fn new(key: [u8; 32], ssrc: u32, seed: [u8; 10]) -> Self {
        let [a, b, c, d, e, f, g, h, i, j] = seed;
        Self {
            key,
            ssrc,
            seq: u16::from_be_bytes([a, b]),
            timestamp: u32::from_be_bytes([c, d, e, f]),
            counter: u32::from_be_bytes([g, h, i, j]),
        }
    }

    pub(crate) fn packet(&mut self, opus: &[u8]) -> Vec<u8> {
        let packet = encrypt_rtp_frame(
            &self.key,
            self.counter,
            self.seq,
            self.timestamp,
            self.ssrc,
            opus,
        );
        self.seq = self.seq.wrapping_add(1);
        self.timestamp = self.timestamp.wrapping_add(SAMPLES_PER_FRAME);
        self.counter = self.counter.wrapping_add(1);
        packet
    }
}

/// Asks the voice server which address and port our packets arrive from.
pub(crate) fn discovery_request(ssrc: u32) -> [u8; DISCOVERY_LEN] {
    let mut request = [0; DISCOVERY_LEN];
    request[..2].copy_from_slice(&1u16.to_be_bytes());
    request[2..4].copy_from_slice(&70u16.to_be_bytes());
    request[4..8].copy_from_slice(&ssrc.to_be_bytes());
    request
}

pub(crate) fn parse_discovery(reply: &[u8], ssrc: u32) -> Option<(String, u16)> {
    let reply: &[u8; DISCOVERY_LEN] = reply.try_into().ok()?;
    if reply[..4] != [0, 2, 0, 70] || reply[4..8] != ssrc.to_be_bytes() {
        return None;
    }
    let address = reply[8..72].split(|&b| b == 0).next()?;
    let address = std::str::from_utf8(address).ok()?.to_string();
    Some((address, u16::from_be_bytes([reply[72], reply[73]])))
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: [u8; 32] = [7; 32];

    #[test]
    fn packet_layout_and_round_trip() {
        let packet = encrypt_rtp_frame(&KEY, 0x01020304, 0xBEEF, 0x0A0B0C0D, 0x11223344, b"opus!");
        assert_eq!(packet.len(), 12 + 5 + 16 + 4);
        assert_eq!(
            packet[..12],
            [0x80, 0x78, 0xBE, 0xEF, 0x0A, 0x0B, 0x0C, 0x0D, 0x11, 0x22, 0x33, 0x44]
        );
        assert_ne!(&packet[12..17], b"opus!");
        assert_eq!(packet[packet.len() - 4..], [1, 2, 3, 4]);
        let frame = decrypt_rtp_frame(&KEY, &packet).unwrap();
        assert_eq!(frame.payload, b"opus!");
        assert_eq!((frame.seq, frame.ssrc), (0xBEEF, 0x11223344));
        assert_eq!((frame.timestamp, frame.counter), (0x0A0B0C0D, 0x01020304));
    }

    #[test]
    fn the_header_is_authenticated() {
        let mut packet = encrypt_rtp_frame(&KEY, 1, 2, 3, 4, b"x");
        packet[3] ^= 1;
        assert_eq!(decrypt_rtp_frame(&KEY, &packet), None);
        assert_eq!(decrypt_rtp_frame(&KEY, &packet[..20]), None);
    }

    #[test]
    fn the_nonce_is_the_counter_followed_by_zeros() {
        let mut expected = [0; 24];
        expected[..4].copy_from_slice(&[0, 0, 1, 2]);
        assert_eq!(nonce(0x0102).as_slice(), expected);
    }

    #[test]
    fn counters_advance_and_wrap_per_packet() {
        let mut sender = RtpSender::new(KEY, 9, [0xFF; 10]);
        let first = decrypt_rtp_frame(&KEY, &sender.packet(b"a")).unwrap();
        let second = decrypt_rtp_frame(&KEY, &sender.packet(b"b")).unwrap();
        assert_eq!(second.seq, first.seq.wrapping_add(1));
        assert_eq!(second.counter, first.counter.wrapping_add(1));
        assert_eq!(second.timestamp, first.timestamp.wrapping_add(960));
    }

    #[test]
    fn discovery_packets() {
        let request = discovery_request(5);
        assert_eq!(request[..8], [0, 1, 0, 70, 0, 0, 0, 5]);
        let mut reply = request;
        reply[1] = 2;
        reply[8..17].copy_from_slice(b"192.0.2.7");
        reply[72..].copy_from_slice(&4000u16.to_be_bytes());
        assert_eq!(parse_discovery(&reply, 5), Some(("192.0.2.7".into(), 4000)));
        assert_eq!(parse_discovery(&reply, 6), None);
        assert_eq!(parse_discovery(&request, 5), None);
        assert_eq!(parse_discovery(&reply[..20], 5), None);
    }
}
