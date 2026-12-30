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
