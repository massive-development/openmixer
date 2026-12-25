//! ArtDmx (Art-Net 4) and E1.31 data packets (ANSI E1.31, "Streaming ACN").

use super::{MAX_UNIVERSE, UNIVERSE_SIZE};
use std::net::Ipv4Addr;

pub const ARTNET_PORT: u16 = 6454;
pub const SACN_PORT: u16 = 5568;

const ARTNET_ID: &[u8; 8] = b"Art-Net\0";
const OP_DMX: u16 = 0x5000;
const ARTNET_VERSION: u16 = 14;
const ACN_ID: &[u8; 12] = b"ASC-E1.17\0\0\0";
const VECTOR_ROOT_DATA: u32 = 4;
const VECTOR_FRAMING_DATA: u32 = 2;
const VECTOR_DMP_SET: u8 = 2;
const PRIORITY_MAX: u8 = 200;
const OPTION_TERMINATED: u8 = 0x40;
/// A data packet with a full universe.
const SACN_LEN: usize = 638;
const SOURCE_NAME_LEN: usize = 64;

/// One ArtDmx packet with all 512 slots. `universe` counts from 1 and becomes the 15-bit
/// Port-Address `universe - 1`. `sequence` is 1 to 255 (0 turns reordering off).
pub fn artnet_dmx(universe: u16, sequence: u8, slots: &[u8; UNIVERSE_SIZE]) -> Vec<u8> {
    let port = universe.clamp(1, MAX_UNIVERSE) - 1;
    let [sub_uni, net] = port.to_le_bytes();
    let mut packet = Vec::with_capacity(18 + UNIVERSE_SIZE);
    packet.extend_from_slice(ARTNET_ID);
    packet.extend_from_slice(&OP_DMX.to_le_bytes());
    packet.extend_from_slice(&ARTNET_VERSION.to_be_bytes());
    packet.extend_from_slice(&[sequence, 0, sub_uni, net]);
    packet.extend_from_slice(&(UNIVERSE_SIZE as u16).to_be_bytes());
    packet.extend_from_slice(slots);
    packet
}

/// Who is sending sACN. The component id must stay the same for one sender.
#[derive(Debug, Clone)]
pub struct SacnSource {
    pub cid: [u8; 16],
    pub name: String,
    /// 0 to 200; receivers merge the highest.
    pub priority: u8,
}

/// The multicast group of a universe: `239.255.<high>.<low>`.
pub fn sacn_multicast(universe: u16) -> Ipv4Addr {
    let [high, low] = universe.to_be_bytes();
    Ipv4Addr::new(239, 255, high, low)
}

/// One E1.31 data packet; `terminated` ends the stream so receivers let go at once.
pub fn sacn_data(
    source: &SacnSource,
    universe: u16,
    sequence: u8,
    terminated: bool,
    slots: &[u8; UNIVERSE_SIZE],
) -> Vec<u8> {
    let mut p = Vec::with_capacity(SACN_LEN);
    // Root layer: preamble, postamble, identifier, then flags and length to the end.
    p.extend_from_slice(&0x0010_u16.to_be_bytes());
    p.extend_from_slice(&0_u16.to_be_bytes());
    p.extend_from_slice(ACN_ID);
    p.extend_from_slice(&flags_and_length(SACN_LEN - 16));
    p.extend_from_slice(&VECTOR_ROOT_DATA.to_be_bytes());
    p.extend_from_slice(&source.cid);
    // Framing layer.
    p.extend_from_slice(&flags_and_length(SACN_LEN - 38));
    p.extend_from_slice(&VECTOR_FRAMING_DATA.to_be_bytes());
    p.extend_from_slice(&source_name(&source.name));
    p.push(source.priority.min(PRIORITY_MAX));
    p.extend_from_slice(&0_u16.to_be_bytes()); // no synchronisation universe
    p.push(sequence);
    p.push(if terminated { OPTION_TERMINATED } else { 0 });
    p.extend_from_slice(&universe.to_be_bytes());
    // DMP layer: set property, from address 0, step 1, start code then the slots.
    p.extend_from_slice(&flags_and_length(SACN_LEN - 115));
    p.push(VECTOR_DMP_SET);
    p.push(0xA1);
    p.extend_from_slice(&0_u16.to_be_bytes());
    p.extend_from_slice(&1_u16.to_be_bytes());
    p.extend_from_slice(&(UNIVERSE_SIZE as u16 + 1).to_be_bytes());
    p.push(0); // DMX start code
    p.extend_from_slice(slots);
    p
}

fn flags_and_length(length: usize) -> [u8; 2] {
    (0x7000 | length as u16).to_be_bytes()
}

/// UTF-8, cut on a character boundary and NUL terminated.
fn source_name(name: &str) -> [u8; SOURCE_NAME_LEN] {
    let mut out = [0; SOURCE_NAME_LEN];
    let mut end = name.len().min(SOURCE_NAME_LEN - 1);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    out[..end].copy_from_slice(&name.as_bytes()[..end]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slots() -> [u8; UNIVERSE_SIZE] {
        let mut slots = [0; UNIVERSE_SIZE];
        (slots[0], slots[511]) = (1, 255);
        slots
    }

    // Art-Net 4, "ArtDmx packet definition".
    #[test]
    fn artdmx_follows_the_art_net_4_layout() {
        let p = artnet_dmx(0x1235, 9, &slots());
        assert_eq!(p.len(), 530);
        assert_eq!(&p[..8], b"Art-Net\0");
        assert_eq!(&p[8..10], &[0x00, 0x50], "OpDmx, low byte first");
        assert_eq!(&p[10..12], &[0, 14], "protocol revision, high byte first");
        assert_eq!(p[12], 9);
        assert_eq!(p[13], 0);
        assert_eq!(
            &p[14..16],
            &[0x34, 0x12],
            "SubUni then Net of port-address 0x1234"
        );
        assert_eq!(&p[16..18], &[0x02, 0x00]);
        assert_eq!((p[18], p[529]), (1, 255));
        assert_eq!(&artnet_dmx(1, 1, &slots())[14..16], &[0, 0]);
        assert_eq!(
            &artnet_dmx(MAX_UNIVERSE, 1, &slots())[14..16],
            &[0xFF, 0x7F]
        );
    }

    // ANSI E1.31-2018, tables 4-1 to 4-3 and 9.
    #[test]
    fn e131_data_follows_the_standard_layout() {
        let source = SacnSource {
            cid: [7; 16],
            name: "OpenMixer".into(),
            priority: 100,
        };
        let p = sacn_data(&source, 0x0102, 5, false, &slots());
        assert_eq!(p.len(), 638);
        assert_eq!(&p[0..2], &[0x00, 0x10]);
        assert_eq!(&p[2..4], &[0, 0]);
        assert_eq!(&p[4..16], b"ASC-E1.17\0\0\0");
        assert_eq!(&p[16..18], &[0x72, 0x6E], "flags and length 0x26E");
        assert_eq!(&p[18..22], &[0, 0, 0, 4]);
        assert_eq!(&p[22..38], &[7; 16]);
        assert_eq!(&p[38..40], &[0x72, 0x58]);
        assert_eq!(&p[40..44], &[0, 0, 0, 2]);
        assert_eq!(&p[44..54], b"OpenMixer\0");
        assert_eq!(p[108], 100);
        assert_eq!(&p[109..111], &[0, 0]);
        assert_eq!((p[111], p[112]), (5, 0));
        assert_eq!(&p[113..115], &[1, 2]);
        assert_eq!(&p[115..117], &[0x72, 0x0B]);
        assert_eq!(&p[117..119], &[2, 0xA1]);
        assert_eq!(&p[119..123], &[0, 0, 0, 1]);
        assert_eq!(&p[123..125], &[0x02, 0x01]);
        assert_eq!(p[125], 0);
        assert_eq!((p[126], p[637]), (1, 255));
        assert_eq!(sacn_data(&source, 1, 0, true, &slots())[112], 0x40);
    }

    #[test]
    fn sacn_multicast_groups_carry_the_universe() {
        assert_eq!(sacn_multicast(1), Ipv4Addr::new(239, 255, 0, 1));
        assert_eq!(sacn_multicast(63_999), Ipv4Addr::new(239, 255, 249, 255));
    }

    #[test]
    fn a_long_source_name_is_cut_on_a_character() {
        let name = source_name(&"é".repeat(40));
        assert_eq!(name[62], 0);
        assert!(std::str::from_utf8(&name[..62]).is_ok());
    }
}
