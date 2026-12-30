//! Incremental Ogg page reader that yields the Opus audio packets of one stream (RFC 3533, 7845).
//! Page checksums are not verified: the source is a loopback TCP stream.

use crate::DiscordError;
use std::collections::VecDeque;
use std::io::{ErrorKind, Read};

const HEADER_LEN: usize = 27;
const CONTINUED: u8 = 0x01;
// An Opus packet is at most a few KiB; anything near this is not our stream.
const MAX_PACKET: usize = 64 * 1024;

pub struct OggPacketReader<R: Read> {
    inner: R,
    partial: Vec<u8>,
    ready: VecDeque<Vec<u8>>,
}

impl<R: Read> OggPacketReader<R> {
    pub fn new(inner: R) -> Self {
        Self {
            inner,
            partial: Vec::new(),
            ready: VecDeque::new(),
        }
    }

    /// The next audio packet, or `None` when the stream ends between pages.
    pub fn next_packet(&mut self) -> Result<Option<Vec<u8>>, DiscordError> {
        loop {
            if let Some(packet) = self.ready.pop_front() {
                return Ok(Some(packet));
            }
            if !self.read_page()? {
                return Ok(None);
            }
        }
    }

    fn read_page(&mut self) -> Result<bool, DiscordError> {
        let mut header = [0; HEADER_LEN];
        if !self.read_start(&mut header)? {
            return Ok(false);
        }
        if &header[..4] != b"OggS" || header[4] != 0 {
            return Err(DiscordError::Protocol("not an Ogg page".into()));
        }
        let mut table = vec![0; usize::from(header[26])];
        self.fill(&mut table)?;
        let mut body = vec![0; table.iter().map(|&n| usize::from(n)).sum()];
        self.fill(&mut body)?;
        self.split(header[5] & CONTINUED != 0, &table, &body)?;
        Ok(true)
    }

    // False on a clean end of stream before any header byte.
    fn read_start(&mut self, header: &mut [u8]) -> Result<bool, DiscordError> {
        loop {
            match self.inner.read(&mut header[..1]) {
                Ok(0) => return Ok(false),
                Ok(_) => break,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(read_error(e)),
            }
        }
        self.fill(&mut header[1..])?;
        Ok(true)
    }

    fn fill(&mut self, buffer: &mut [u8]) -> Result<(), DiscordError> {
        self.inner.read_exact(buffer).map_err(read_error)
    }

    // A lacing value of 255 means the packet goes on in the next segment (or page).
    fn split(&mut self, continued: bool, table: &[u8], body: &[u8]) -> Result<(), DiscordError> {
        // The tail of a packet whose start we never saw cannot be used.
        let mut orphan = continued && self.partial.is_empty();
        if !continued {
            self.partial.clear();
        }
        let mut offset = 0;
        for &lacing in table {
            let end = offset + usize::from(lacing);
            if !orphan {
                self.partial.extend_from_slice(&body[offset..end]);
            }
            offset = end;
            if lacing < 255 {
                self.finish_packet();
                orphan = false;
            }
        }
        if self.partial.len() > MAX_PACKET {
            return Err(DiscordError::Protocol("Ogg packet too large".into()));
        }
        Ok(())
    }

    fn finish_packet(&mut self) {
        let packet = std::mem::take(&mut self.partial);
        let is_header = packet.starts_with(b"OpusHead") || packet.starts_with(b"OpusTags");
        if !packet.is_empty() && !is_header {
            self.ready.push_back(packet);
        }
    }
}

impl<R: Read> Iterator for OggPacketReader<R> {
    type Item = Result<Vec<u8>, DiscordError>;

    fn next(&mut self) -> Option<Self::Item> {
        self.next_packet().transpose()
    }
}

// A quiet source is told apart from a broken one: it can be opened again.
fn read_error(error: std::io::Error) -> DiscordError {
    match error.kind() {
        ErrorKind::TimedOut | ErrorKind::WouldBlock => {
            DiscordError::Timeout("audio from the local connector")
        }
        _ => DiscordError::Network(error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_read_that_times_out_is_told_apart() {
        for kind in [std::io::ErrorKind::TimedOut, std::io::ErrorKind::WouldBlock] {
            assert!(matches!(
                super::read_error(kind.into()),
                crate::DiscordError::Timeout(_)
            ));
        }
        let broken = super::read_error(std::io::ErrorKind::ConnectionReset.into());
        assert!(matches!(broken, crate::DiscordError::Network(_)));
    }
    use super::*;

    fn page(flags: u8, table: &[u8], body: &[u8]) -> Vec<u8> {
        let mut out = b"OggS\0".to_vec();
        out.push(flags);
        out.extend_from_slice(&[0; 20]);
        out.push(table.len() as u8);
        out.extend_from_slice(table);
        out.extend_from_slice(body);
        out
    }

    fn packets(data: &[u8]) -> Vec<Vec<u8>> {
        OggPacketReader::new(data)
            .collect::<Result<_, _>>()
            .unwrap()
    }

    #[test]
    fn headers_are_skipped_and_one_page_can_hold_many_packets() {
        let mut data = page(2, &[8], b"OpusHead");
        data.extend(page(0, &[8], b"OpusTags"));
        data.extend(page(0, &[3, 2], b"abcde"));
        data.extend(page(0, &[1], b"f"));
        assert_eq!(packets(&data), [&b"abc"[..], b"de", b"f"]);
    }

    #[test]
    fn a_packet_can_span_segments_and_pages() {
        let long: Vec<u8> = (0..600).map(|i| i as u8).collect();
        let mut data = page(0, &[255], &long[..255]);
        data.extend(page(CONTINUED, &[255, 90], &long[255..]));
        assert_eq!(packets(&data), [long]);
    }

    #[test]
    fn a_packet_of_exactly_255_bytes_ends_with_a_zero_segment() {
        let data = page(0, &[255, 0], &[7; 255]);
        assert_eq!(packets(&data), [vec![7; 255]]);
    }

    #[test]
    fn the_tail_of_a_missed_packet_is_dropped() {
        let data = page(CONTINUED, &[2, 2], b"xxok");
        assert_eq!(packets(&data), [b"ok".to_vec()]);
    }

    #[test]
    fn garbage_and_truncation_are_errors() {
        let mut reader = OggPacketReader::new(&[b'x'; 40][..]);
        assert!(matches!(
            reader.next_packet(),
            Err(DiscordError::Protocol(_))
        ));
        let cut = page(0, &[5], b"ab");
        let mut reader = OggPacketReader::new(&cut[..]);
        assert!(matches!(
            reader.next_packet(),
            Err(DiscordError::Network(_))
        ));
    }
}
