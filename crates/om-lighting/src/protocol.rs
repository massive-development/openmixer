//! The bytes WLED reads: DDP pixel data and the AudioReactive sound-sync V2 packet.

use crate::{SpectrumFrame, BAND_COUNT};

const DDP_LEDS_PER_PACKET: usize = 480;
const DDP_HEADER: usize = 10;
const DDP_VERSION_1: u8 = 0x40;
const DDP_PUSH: u8 = 0x01;
const DDP_RGB8: u8 = 0x0B;
const DDP_DISPLAY: u8 = 0x01;
const SOUND_SYNC_HEADER: &[u8; 6] = b"00002\0";

/// DDP datagrams for one picture. `sequence` holds the last number sent (start it at 0).
pub fn ddp_packets(pixels: &[[u8; 3]], sequence: &mut u8) -> Vec<Vec<u8>> {
    let packets = pixels.len().div_ceil(DDP_LEDS_PER_PACKET);
    pixels
        .chunks(DDP_LEDS_PER_PACKET)
        .enumerate()
        .map(|(index, chunk)| {
            *sequence = next_sequence(*sequence);
            ddp_packet(chunk, index, index + 1 == packets, *sequence)
        })
        .collect()
}

// DDP reserves sequence 0 for "not used".
fn next_sequence(last: u8) -> u8 {
    if last >= 15 {
        1
    } else {
        last + 1
    }
}

fn ddp_packet(chunk: &[[u8; 3]], index: usize, last: bool, sequence: u8) -> Vec<u8> {
    let data = chunk.as_flattened();
    let offset = (index * DDP_LEDS_PER_PACKET * 3) as u32;
    let flags = DDP_VERSION_1 | if last { DDP_PUSH } else { 0 };
    let mut packet = Vec::with_capacity(DDP_HEADER + data.len());
    packet.extend([flags, sequence, DDP_RGB8, DDP_DISPLAY]);
    packet.extend(offset.to_be_bytes());
    packet.extend((data.len() as u16).to_be_bytes());
    packet.extend_from_slice(data);
    packet
}

/// One AudioReactive V2 packet. Reserved bytes stay zero.
pub fn sound_sync_packet(frame: &SpectrumFrame, counter: u8) -> [u8; 44] {
    let mut packet = [0u8; 44];
    packet[..6].copy_from_slice(SOUND_SYNC_HEADER);
    packet[8..12].copy_from_slice(&f32::from(frame.level).to_le_bytes());
    packet[12..16].copy_from_slice(&f32::from(frame.smoothed_level).to_le_bytes());
    packet[16] = u8::from(frame.peak);
    packet[17] = counter;
    packet[18..18 + BAND_COUNT].copy_from_slice(&frame.bands);
    packet[36..40].copy_from_slice(&frame.magnitude.to_le_bytes());
    packet[40..44].copy_from_slice(&frame.dominant_hz.to_le_bytes());
    packet
}

/// Ends realtime mode at once, DDP included. WLED reads it on its UDP notifier port
/// (21324 by default), not on the DDP port.
pub fn realtime_exit_packet() -> [u8; 2] {
    [0x02, 0x00]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn three_leds_make_one_pushed_packet() {
        let mut sequence = 0;
        let packets = ddp_packets(&[[255, 0, 0], [0, 255, 0], [0, 0, 255]], &mut sequence);
        let golden = vec![
            0x41, 0x01, 0x0b, 0x01, 0, 0, 0, 0, 0x00, 0x09, 0xff, 0, 0, 0, 0xff, 0, 0, 0, 0xff,
        ];
        assert_eq!(packets, [golden]);
        assert_eq!(sequence, 1);
    }

    #[test]
    fn a_long_strip_is_split_with_push_on_the_last_packet() {
        let pixels: Vec<[u8; 3]> = (0..600).map(|i| [(i % 251) as u8, 1, 2]).collect();
        let mut sequence = 0;
        let packets = ddp_packets(&pixels, &mut sequence);
        assert_eq!(packets.len(), 2);
        assert_eq!(packets[0][..10], [0x40, 1, 0x0b, 1, 0, 0, 0, 0, 0x05, 0xa0]);
        assert_eq!(
            packets[1][..10],
            [0x41, 2, 0x0b, 1, 0, 0, 0x05, 0xa0, 0x01, 0x68]
        );
        assert_eq!(packets[0].len(), 10 + 1440);
        assert_eq!(packets[1].len(), 10 + 360);
        assert_eq!(packets[1][10..13], pixels[480]);
    }

    #[test]
    fn an_exact_multiple_has_no_empty_packet_and_no_pixels_send_nothing() {
        let mut sequence = 0;
        let packets = ddp_packets(&vec![[0; 3]; 960], &mut sequence);
        assert_eq!(packets.len(), 2);
        assert_eq!((packets[0][0], packets[1][0]), (0x40, 0x41));
        assert!(ddp_packets(&[], &mut sequence).is_empty());
        assert_eq!(sequence, 2);
    }

    #[test]
    fn the_sequence_wraps_from_fifteen_to_one() {
        let mut sequence = 14;
        let sent: Vec<u8> = (0..3)
            .map(|_| ddp_packets(&[[0; 3]], &mut sequence)[0][1])
            .collect();
        assert_eq!(sent, [15, 1, 2]);
        let mut hostile = 200;
        assert_eq!(ddp_packets(&[[0; 3]], &mut hostile)[0][1], 1);
    }

    #[test]
    fn the_sound_sync_packet_matches_the_v2_layout() {
        let frame = SpectrumFrame {
            bands: [
                200, 180, 150, 120, 100, 90, 80, 70, 60, 55, 50, 45, 40, 30, 20, 10,
            ],
            level: 128,
            smoothed_level: 96,
            peak: true,
            dominant_hz: 440.0,
            magnitude: 1024.0,
        };
        #[rustfmt::skip]
        let golden: [u8; 44] = [
            b'0', b'0', b'0', b'0', b'2', 0, // header
            0, 0, // reserved
            0x00, 0x00, 0x00, 0x43, // level 128.0
            0x00, 0x00, 0xc0, 0x42, // smoothed 96.0
            1, 7, // peak, counter
            200, 180, 150, 120, 100, 90, 80, 70, 60, 55, 50, 45, 40, 30, 20, 10,
            0, 0, // reserved
            0x00, 0x00, 0x80, 0x44, // magnitude 1024.0
            0x00, 0x00, 0xdc, 0x43, // 440.0 Hz
        ];
        assert_eq!(sound_sync_packet(&frame, 7), golden);
        assert_eq!(sound_sync_packet(&frame, u8::MAX)[17], 255);
        assert_eq!(sound_sync_packet(&frame, u8::MAX.wrapping_add(1))[17], 0);
    }

    #[test]
    fn the_exit_packet_is_the_legacy_zero_timeout() {
        assert_eq!(realtime_exit_packet(), [0x02, 0x00]);
    }
}
