//! The exported WAV is a timecode the decoder reads back.

use om_dvs::{export_wav, ExportError, SignalState, TimecodeDecoder};

fn dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("om-dvs-export-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}

#[test]
fn an_exported_side_has_a_valid_header_and_decodes() {
    for rate in [44_100, 48_000, 96_000] {
        let dir = dir(&format!("ok{rate}"));
        let path = dir.join("side.wav");
        export_wav(&path, rate, 30).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(u32_at(&bytes, 24), rate);
        let data = u32_at(&bytes, 40) as usize;
        assert_eq!(data, rate as usize * 30 * 4);
        assert_eq!(bytes.len(), data + 44);
        assert_eq!(u32_at(&bytes, 4) as usize, bytes.len() - 8);

        let samples: Vec<f32> = bytes[44..]
            .chunks_exact(2)
            .map(|b| f32::from(i16::from_le_bytes([b[0], b[1]])) / f32::from(i16::MAX))
            .collect();
        // Ten seconds in, read one second.
        let start = rate as usize * 10 * 2;
        let mut decoder = TimecodeDecoder::new(f64::from(rate), 30.0).unwrap();
        let reading = decoder.process(&samples[start..start + rate as usize * 2]);
        assert_eq!(reading.state, SignalState::Locked);
        assert!((reading.speed - 1.0).abs() < 0.01, "{}", reading.speed);
        assert!(
            (reading.position_seconds - 11.0).abs() < 0.02,
            "{}",
            reading.position_seconds
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn bad_requests_write_nothing() {
    let dir = dir("bad");
    let path = dir.join("side.wav");
    assert!(matches!(
        export_wav(&path, 22_050, 60),
        Err(ExportError::Rate(22_050))
    ));
    assert!(matches!(
        export_wav(&path, 48_000, 1),
        Err(ExportError::Signal(_))
    ));
    assert!(matches!(
        export_wav(&dir.join("no/such/side.wav"), 48_000, 30),
        Err(ExportError::Io(_))
    ));
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    std::fs::remove_dir_all(dir).unwrap();
}
