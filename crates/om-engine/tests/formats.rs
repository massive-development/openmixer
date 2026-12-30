//! Every container the app offers opens and decodes, with the channel layout the file holds.

use om_engine::deck::SourceReader;
use om_testing::formats::{self, AAC_FRAMES};
use om_testing::fs::TempDir;
use std::path::Path;

/// Peak of each channel over the whole file, and the frames the decoder produced.
fn decode(path: &Path, channels: usize) -> ([f32; 2], usize) {
    let mut reader = SourceReader::open(path).expect("open");
    let info = reader.info();
    assert_eq!(info.channels, channels, "{}", path.display());
    let mut frames = vec![[0.0; 2]; info.length_frames as usize];
    let read = reader.read_stereo(0, &mut frames);
    assert!(!reader.damaged(), "{}", path.display());
    let peak = frames.iter().fold([0.0_f32; 2], |p, f| {
        [p[0].max(f[0].abs()), p[1].max(f[1].abs())]
    });
    (peak, read)
}

/// AAC in MP4 states no channel count in the container, only in the codec.
#[test]
fn aac_in_mp4_takes_its_channels_from_the_first_packet() {
    let dir = TempDir::new("om-formats");
    for name in ["a.m4a", "a.m4b", "a.mp4"] {
        let path = dir.path().join(name);
        formats::write_aac_m4a(&path, 2, 8);
        let ([left, right], read) = decode(&path, 2);
        assert_eq!(read, 8 * AAC_FRAMES, "{name}: every frame, from the start");
        assert!(left < 1.0e-6, "{name}: left is silent, {left}");
        assert!(
            right > 1.0e-3 && right <= 1.0,
            "{name}: right has the tone, {right}"
        );
    }
    let mono = dir.path().join("mono.m4a");
    formats::write_aac_m4a(&mono, 1, 4);
    let ([left, right], _) = decode(&mono, 1);
    assert!(left > 1.0e-3);
    assert_eq!(left, right, "mono plays on both sides");
}

#[test]
fn aac_streams_decode() {
    let dir = TempDir::new("om-formats");
    let path = dir.path().join("a.aac");
    formats::write_aac_adts(&path, 2, 8);
    let ([left, right], read) = decode(&path, 2);
    assert!(read > 0);
    assert!(left < 1.0e-6 && right > 1.0e-3);
}

#[test]
fn aiff_decodes_its_samples() {
    let dir = TempDir::new("om-formats");
    for name in ["a.aif", "a.aiff"] {
        let path = dir.path().join(name);
        formats::write_aiff_pcm16(&path, 2, 44_100, &[8_192, -16_384].repeat(1_000));
        let (peak, read) = decode(&path, 2);
        assert_eq!(read, 1_000, "{name}");
        assert_eq!(peak, [0.25, 0.5], "{name}");
    }
}

#[test]
fn alac_decodes_its_samples() {
    let dir = TempDir::new("om-formats");
    let path = dir.path().join("a.m4a");
    formats::write_alac_m4a(&path, 2, 44_100, &[8_192, -16_384].repeat(1_000));
    let (peak, read) = decode(&path, 2);
    assert_eq!(read, 1_000);
    assert_eq!(peak, [0.25, 0.5]);
}

#[test]
fn flac_mp3_and_ogg_decode() {
    let dir = TempDir::new("om-formats");
    let flac = dir.path().join("a.flac");
    formats::write_flac(&flac, 44_100, [8_192, -16_384], 1_000);
    assert_eq!(decode(&flac, 2), ([0.25, 0.5], 1_000));
    let mp3 = dir.path().join("a.mp3");
    formats::write_mp3(&mp3, 8);
    assert!(decode(&mp3, 2).1 > 0);
    for name in ["a.ogg", "a.oga"] {
        let path = dir.path().join(name);
        formats::write_ogg_vorbis(&path, 2, 44_100, 9);
        assert!(decode(&path, 2).1 > 0, "{name}");
    }
}

/// MPEG frames of 1152 samples at 44.1 kHz: `loud` at 128 kbps, then `quiet` at 32 kbps.
fn two_bitrate_mp3(loud: usize, quiet: usize) -> Vec<u8> {
    let frame = |bitrate: u8, len: usize| {
        let mut frame = vec![0_u8; len];
        frame[..4].copy_from_slice(&[0xFF, 0xFB, bitrate, 0x00]);
        frame
    };
    [
        frame(0x90, 417).repeat(loud),
        frame(0x10, 104).repeat(quiet),
    ]
    .concat()
}

/// Without a Xing or VBRI header a bitrate estimate from the first frames would be four times
/// short here; the frame headers give the exact length.
#[test]
fn an_mp3_without_a_header_has_its_frames_counted() {
    let dir = TempDir::new("om-formats");
    let path = dir.path().join("vbr.mp3");
    std::fs::write(&path, two_bitrate_mp3(20, 300)).expect("write");
    let reader = SourceReader::open(&path).expect("open");
    assert_eq!(reader.info().length_frames, 320 * 1152);
    let ([left, _], read) = decode(&path, 2);
    assert_eq!(read, 320 * 1152);
    assert_eq!(left, 0.0);
}

/// An Info header's frame count is trusted: nothing is scanned.
#[test]
fn an_mp3_with_a_header_takes_its_stated_length() {
    let dir = TempDir::new("om-formats");
    let path = dir.path().join("info.mp3");
    let mut header = vec![0_u8; 417];
    header[..4].copy_from_slice(&[0xFF, 0xFB, 0x90, 0x00]);
    // After the 32 bytes of side information: the tag, its flags and a frame count of 1000.
    header[36..40].copy_from_slice(b"Info");
    header[43] = 1;
    header[44..48].copy_from_slice(&1000_u32.to_be_bytes());
    let mut data = header;
    data.extend(two_bitrate_mp3(20, 0));
    std::fs::write(&path, data).expect("write");
    let reader = SourceReader::open(&path).expect("open");
    assert_eq!(reader.info().length_frames, 1000 * 1152);
}
