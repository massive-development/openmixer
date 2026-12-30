//! Small, hand-written audio files in the containers the app offers besides WAV, so decode tests
//! need no encoder or binary fixture. Like [`crate::wav`], every writer panics on I/O failure.

use std::path::Path;

/// Sample rate of the AAC and MP3 writers.
pub const CODED_RATE: u32 = 44_100;
/// Frames one AAC packet decodes to.
pub const AAC_FRAMES: usize = 1024;
/// Frames one MPEG-1 Layer III frame decodes to.
pub const MP3_FRAMES: usize = 1152;
/// Frames each Vorbis audio packet after the first decodes to.
pub const VORBIS_FRAMES: usize = 128;

fn save(path: &Path, bytes: &[u8]) {
    std::fs::write(path, bytes).expect("write audio fixture");
}

/// Big-endian (MSB first) bit packer, the order AAC, ALAC and FLAC use.
#[derive(Default)]
struct Bits {
    bytes: Vec<u8>,
    used: u32,
}

impl Bits {
    fn put(&mut self, value: u32, width: u32) {
        for i in (0..width).rev() {
            if self.used.is_multiple_of(8) {
                self.bytes.push(0);
            }
            if let Some(last) = self.bytes.last_mut() {
                *last |= (((value >> i) & 1) as u8) << (7 - self.used % 8);
            }
            self.used += 1;
        }
    }
}

/// Writes an AIFF file of interleaved 16-bit samples.
pub fn write_aiff_pcm16(path: &Path, channels: u16, sample_rate: u32, samples: &[i16]) {
    let frames = (samples.len() / usize::from(channels)) as u32;
    let mut common = channels.to_be_bytes().to_vec();
    common.extend(frames.to_be_bytes());
    common.extend(16u16.to_be_bytes());
    // The rate is an 80-bit extended float.
    let exponent = sample_rate.ilog2();
    common.extend((16_383 + exponent as u16).to_be_bytes());
    common.extend((u64::from(sample_rate) << (63 - exponent)).to_be_bytes());
    let mut sound = vec![0u8; 8];
    sound.extend(samples.iter().flat_map(|s| s.to_be_bytes()));
    let mut body = b"AIFF".to_vec();
    for (id, data) in [(b"COMM", common), (b"SSND", sound)] {
        body.extend_from_slice(id);
        body.extend((data.len() as u32).to_be_bytes());
        body.extend(data);
    }
    let mut file = b"FORM".to_vec();
    file.extend((body.len() as u32).to_be_bytes());
    file.extend(body);
    save(path, &file);
}

fn crc(data: &[u8], width: u32, poly: u32) -> u32 {
    let top = 1u32 << (width - 1);
    let mask = u32::MAX >> (32 - width);
    data.iter().fold(0u32, |acc, &byte| {
        (0..8).fold(acc ^ (u32::from(byte) << (width - 8)), |c, _| {
            let next = c << 1;
            (if c & top != 0 { next ^ poly } else { next }) & mask
        })
    })
}

/// Writes a stereo 16-bit FLAC file holding one value per channel for `frames` frames
/// (16 to 65,536).
pub fn write_flac(path: &Path, sample_rate: u32, values: [i16; 2], frames: u32) {
    let mut info = Bits::default();
    info.put(frames, 16);
    info.put(frames, 16);
    info.put(0, 24);
    info.put(0, 24);
    info.put(sample_rate, 20);
    info.put(1, 3);
    info.put(15, 5);
    info.put(0, 4);
    info.put(frames, 32);
    let mut file = b"fLaC\x80\x00\x00\x22".to_vec();
    file.extend(info.bytes);
    file.extend([0u8; 16]);

    // Sync, explicit 16-bit block size, rate and depth from the stream info, frame number 0.
    let mut frame = vec![0xFF, 0xF8, 0x70, 0x10, 0x00];
    frame.extend(((frames - 1) as u16).to_be_bytes());
    frame.push(crc(&frame, 8, 0x07) as u8);
    for value in values {
        frame.push(0); // constant subframe
        frame.extend(value.to_be_bytes());
    }
    let check = crc(&frame, 16, 0x8005) as u16;
    frame.extend(check.to_be_bytes());
    file.extend(frame);
    save(path, &file);
}

/// Writes `frames` silent stereo MPEG-1 Layer III frames (128 kbps, 44.1 kHz).
pub fn write_mp3(path: &Path, frames: usize) {
    let mut frame = vec![0u8; 417];
    frame[..4].copy_from_slice(&[0xFF, 0xFB, 0x90, 0x00]);
    save(path, &frame.repeat(frames));
}

/// Little-endian (LSB first) bit packer, the order Vorbis uses.
#[derive(Default)]
struct LsbBits {
    bytes: Vec<u8>,
    used: u32,
}

impl LsbBits {
    fn put(&mut self, value: u32, width: u32) {
        for i in 0..width {
            if self.used.is_multiple_of(8) {
                self.bytes.push(0);
            }
            if let Some(last) = self.bytes.last_mut() {
                *last |= (((value >> i) & 1) as u8) << (self.used % 8);
            }
            self.used += 1;
        }
    }
}

/// The smallest Vorbis setup header: one codebook, floor, residue, mapping and mode.
fn vorbis_setup() -> Vec<u8> {
    let mut b = LsbBits::default();
    b.put(0, 8); // one codebook
    b.put(0x56_4342, 24);
    b.put(1, 16); // dimensions
    b.put(2, 24); // entries
    b.put(0, 2); // neither ordered nor sparse
    b.put(0, 10); // two codewords of length 1
    b.put(0, 4); // no lookup
    b.put(0, 6);
    b.put(0, 16); // one placeholder time transform
    b.put(0, 6);
    b.put(1, 16); // one floor, type 1
    b.put(0, 5); // no partitions
    b.put(0, 2); // multiplier 1
    b.put(7, 4); // range bits
    b.put(0, 6);
    b.put(0, 16); // one residue, type 0
    b.put(0, 24);
    b.put(0, 24); // begin = end: nothing coded
    b.put(0, 24); // partition size 1
    b.put(0, 6); // one classification
    b.put(0, 8); // class book
    b.put(0, 4); // no cascade
    b.put(0, 6);
    b.put(0, 16); // one mapping
    b.put(0, 4); // one submap, no coupling, reserved
    b.put(0, 24); // time, floor, residue
    b.put(0, 6); // one mode
    b.put(0, 1);
    b.put(0, 32);
    b.put(0, 8);
    b.put(1, 1); // framing
    [&b"\x05vorbis"[..], &b.bytes].concat()
}

/// One Ogg page holding whole packets, each shorter than 255 bytes.
fn ogg_page(kind: u8, granule: u64, sequence: u32, packets: &[&[u8]]) -> Vec<u8> {
    let mut page = b"OggS\x00".to_vec();
    page.push(kind);
    page.extend(granule.to_le_bytes());
    page.extend(1u32.to_le_bytes()); // stream serial
    page.extend(sequence.to_le_bytes());
    page.extend(0u32.to_le_bytes());
    page.push(packets.len() as u8);
    page.extend(packets.iter().map(|p| p.len() as u8));
    packets.iter().for_each(|p| page.extend_from_slice(p));
    let check = crc(&page, 32, 0x04C1_1DB7);
    page[22..26].copy_from_slice(&check.to_le_bytes());
    page
}

/// Writes a silent Ogg Vorbis file of `packets` audio packets (at most 200).
pub fn write_ogg_vorbis(path: &Path, channels: u8, sample_rate: u32, packets: u8) {
    let mut ident = b"\x01vorbis\x00\x00\x00\x00".to_vec();
    ident.push(channels);
    ident.extend(sample_rate.to_le_bytes());
    ident.extend([0u8; 12]); // bitrates
    ident.extend([0x88, 1]); // both block sizes 256, framing
    let comment = b"\x03vorbis\x00\x00\x00\x00\x00\x00\x00\x00\x01";
    let mut file = ogg_page(2, 0, 0, &[&ident]);
    file.extend(ogg_page(0, 0, 1, &[comment, &vorbis_setup()]));
    let audio: Vec<&[u8]> = vec![&[0u8]; usize::from(packets)];
    let end = u64::from(packets.saturating_sub(1)) * VORBIS_FRAMES as u64;
    file.extend(ogg_page(4, end, 2, &audio));
    save(path, &file);
}

/// One AAC-LC channel stream: silence, or a single low spectral line.
fn aac_channel(b: &mut Bits, tone: bool) {
    b.put(180, 8); // global gain
    b.put(0, 4); // long window, sine shape
    b.put(u32::from(tone), 6); // bands coded
    b.put(0, 1); // no prediction
    if tone {
        b.put(1, 4); // codebook 1
        b.put(1, 5); // for one band
        b.put(0, 1); // same scale factor as the global gain
    }
    b.put(0, 3); // no pulse, noise shaping or gain control
    if tone {
        b.put(0x14, 5); // codebook 1 entry (0, 0, 0, 1)
    }
}

/// One AAC packet. Mono carries the tone; stereo has a silent left and the tone on the right.
fn aac_packet(channels: u8) -> Vec<u8> {
    let mut b = Bits::default();
    b.put(u32::from(channels == 2), 3); // single channel or channel pair element
    b.put(0, 4);
    if channels == 2 {
        b.put(0, 1); // no shared window
        aac_channel(&mut b, false);
    }
    aac_channel(&mut b, true);
    b.put(7, 3); // end
    b.bytes
}

/// Writes `packets` AAC-LC packets with ADTS headers (`.aac`).
pub fn write_aac_adts(path: &Path, channels: u8, packets: usize) {
    let packet = aac_packet(channels);
    let mut header = Bits::default();
    header.put(0xFFF1, 16);
    header.put(1, 2); // low complexity
    header.put(4, 4); // 44.1 kHz
    header.put(0, 1);
    header.put(u32::from(channels), 3);
    header.put(0, 4);
    header.put(packet.len() as u32 + 7, 13);
    header.put(0x7FF, 11);
    header.put(0, 2);
    save(path, &[header.bytes, packet].concat().repeat(packets));
}

fn mp4_box(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut out = (payload.len() as u32 + 8).to_be_bytes().to_vec();
    out.extend_from_slice(kind);
    out.extend_from_slice(payload);
    out
}

fn words(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_be_bytes()).collect()
}

/// A sample description: the fixed audio entry followed by the codec's own box.
fn sample_entry(kind: &[u8; 4], channels: u8, sample_rate: u32, codec_box: &[u8]) -> Vec<u8> {
    let mut entry = vec![0u8; 6];
    entry.extend(1u16.to_be_bytes()); // data reference
    entry.extend([0u8; 8]);
    entry.extend(u16::from(channels).to_be_bytes());
    entry.extend(16u16.to_be_bytes());
    entry.extend([0u8; 4]);
    entry.extend((sample_rate << 16).to_be_bytes());
    entry.extend_from_slice(codec_box);
    mp4_box(kind, &entry)
}

/// The tables that locate the packets, all in one chunk at `offset`.
fn sample_table(entry: &[u8], sizes: &[u32], frames: u32, offset: u32) -> Vec<u8> {
    let count = sizes.len() as u32;
    let stsd = [words(&[0, 1]), entry.to_vec()].concat();
    let stsz = [words(&[0, 0, count]), words(sizes)].concat();
    let boxes = [
        mp4_box(b"stsd", &stsd),
        mp4_box(b"stts", &words(&[0, 1, count, frames])),
        mp4_box(b"stsc", &words(&[0, 1, 1, count, 1])),
        mp4_box(b"stsz", &stsz),
        mp4_box(b"stco", &words(&[0, 1, offset])),
    ];
    mp4_box(b"stbl", &boxes.concat())
}

fn movie(entry: &[u8], rate: u32, sizes: &[u32], frames: u32, offset: u32) -> Vec<u8> {
    let length = frames * sizes.len() as u32;
    let mut mvhd = words(&[0, 0, 0, rate, length, 0x0001_0000]);
    mvhd.resize(96, 0);
    mvhd.extend(words(&[2])); // next track id
    let mut tkhd = words(&[7, 0, 0, 1, 0, length]);
    tkhd.resize(84, 0);
    let mdhd = words(&[0, 0, 0, rate, length, 0]);
    let mut hdlr = words(&[0, 0]);
    hdlr.extend_from_slice(b"soun");
    hdlr.extend([0u8; 13]);
    let url = mp4_box(b"url ", &words(&[1]));
    let dref = mp4_box(b"dref", &[words(&[0, 1]), url].concat());
    let minf = [
        mp4_box(b"smhd", &words(&[0, 0])),
        mp4_box(b"dinf", &dref),
        sample_table(entry, sizes, frames, offset),
    ];
    let mdia = [
        mp4_box(b"mdhd", &mdhd),
        mp4_box(b"hdlr", &hdlr),
        mp4_box(b"minf", &minf.concat()),
    ];
    let trak = [mp4_box(b"tkhd", &tkhd), mp4_box(b"mdia", &mdia.concat())];
    let moov = [mp4_box(b"mvhd", &mvhd), mp4_box(b"trak", &trak.concat())];
    mp4_box(b"moov", &moov.concat())
}

fn write_mp4(path: &Path, entry: &[u8], rate: u32, packets: &[Vec<u8>], frames: u32) {
    let sizes: Vec<u32> = packets.iter().map(|p| p.len() as u32).collect();
    let ftyp = mp4_box(b"ftyp", b"M4A \x00\x00\x00\x00M4A isom");
    // The offset does not change the header's size, so size it first.
    let header = movie(entry, rate, &sizes, frames, 0).len();
    let offset = (ftyp.len() + header + 8) as u32;
    let mdat = mp4_box(b"mdat", &packets.concat());
    let moov = movie(entry, rate, &sizes, frames, offset);
    save(path, &[ftyp, moov, mdat].concat());
}

/// Writes `packets` AAC-LC packets in an MP4 container (`.m4a`, `.mp4`). The channel count is
/// only in the codec's own configuration, as in files from real encoders.
pub fn write_aac_m4a(path: &Path, channels: u8, packets: usize) {
    // Audio specific config: low complexity, 44.1 kHz, channel configuration.
    let config = (2u16 << 11) | (4 << 7) | (u16::from(channels) << 3);
    let mut decoder = vec![0x40, 0x15];
    decoder.extend([0u8; 11]);
    decoder.extend([5, 2]);
    decoder.extend(config.to_be_bytes());
    // Stream id and flags, the decoder configuration, then the sync layer's.
    let mut stream = vec![0, 0, 0, 4, decoder.len() as u8];
    stream.extend(decoder);
    stream.extend([6, 1, 2]);
    let mut esds = vec![0, 0, 0, 0, 3, stream.len() as u8];
    esds.extend(stream);
    let entry = sample_entry(b"mp4a", 2, CODED_RATE, &mp4_box(b"esds", &esds));
    let packets = vec![aac_packet(channels); packets];
    write_mp4(path, &entry, CODED_RATE, &packets, AAC_FRAMES as u32);
}

/// Writes interleaved 16-bit samples (mono or stereo, at most 4096 frames) as uncompressed ALAC
/// in an MP4 container.
pub fn write_alac_m4a(path: &Path, channels: u8, sample_rate: u32, samples: &[i16]) {
    let frames = (samples.len() / usize::from(channels)) as u32;
    let mut cookie = words(&[0, 4096]);
    cookie.extend([0, 16, 40, 10, 14, channels, 0, 255]);
    cookie.extend(words(&[0, 0, sample_rate]));
    let mut b = Bits::default();
    b.put(u32::from(channels == 2), 3);
    b.put(0, 16); // instance and unused
    b.put(0b1001, 4); // length follows, no shift, uncompressed
    b.put(frames, 32);
    for &s in samples {
        b.put(u32::from(s as u16), 16);
    }
    b.put(7, 3);
    let entry = sample_entry(b"alac", channels, sample_rate, &mp4_box(b"alac", &cookie));
    write_mp4(path, &entry, sample_rate, &[b.bytes], frames);
}
