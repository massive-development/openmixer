//! `ContentHash` cases.

use super::*;
use crate::test_signals::TempFile;
use crate::NullAnalysisContext;
use om_testing::wav::write_float_wav;

fn ramp(n: usize, rate: f64) -> AudioClip {
    AudioClip::new((0..n).map(|i| i as f32 / n as f32).collect(), rate)
}

#[test]
fn clip_hash_depends_on_samples_and_rate() {
    let a = hash_clip(&ramp(100, 44_100.0));
    assert_eq!(a.len(), 64);
    assert_eq!(a, hash_clip(&ramp(100, 44_100.0)));
    assert_ne!(a, hash_clip(&ramp(101, 44_100.0)));
    assert_ne!(a, hash_clip(&ramp(100, 48_000.0)));
}

#[test]
fn file_source_decodes_mono_and_hashes_bytes_not_name() {
    let stereo: Vec<f32> = (0..1000).flat_map(|_| [0.5f32, -0.25]).collect();
    let temp_a = TempFile::new("wav");
    let temp_b = TempFile::new("wav");
    write_float_wav(temp_a.path(), 2, 48_000, &stereo);
    write_float_wav(temp_b.path(), 2, 48_000, &stereo);

    let mut a = FileClipSource::new(temp_a.path());
    let mut b = FileClipSource::new(temp_b.path());
    assert_eq!(a.content_hash(), b.content_hash());

    let clip = a.load(&NullAnalysisContext).expect("stereo wav decodes");
    assert_eq!(clip.sample_rate, 48_000.0);
    assert_eq!(clip.samples.len(), 1000);
    assert!((clip.samples[500] - 0.125).abs() < 1.0e-5);

    let mut missing = FileClipSource::new("/nonexistent/file.wav");
    assert_eq!(missing.content_hash(), None);
    assert!(missing.load(&NullAnalysisContext).is_none());
}

#[test]
fn decode_cap_arithmetic_stays_within_four_hours_and_handles_bad_rates() {
    assert_eq!(
        cap_frames(44_100.0, MAX_LOAD_SECONDS),
        Some((44_100.0 * 4.0 * 3600.0) as usize)
    );
    assert_eq!(
        cap_frames(96_000.0, MAX_LOAD_SECONDS),
        Some((96_000.0 * 4.0 * 3600.0) as usize)
    );
    assert_eq!(cap_frames(0.0, MAX_LOAD_SECONDS), None);
    assert_eq!(cap_frames(-1.0, MAX_LOAD_SECONDS), None);
    assert_eq!(cap_frames(f64::NAN, MAX_LOAD_SECONDS), None);
    assert_eq!(cap_frames(f64::INFINITY, MAX_LOAD_SECONDS), None);
    assert_eq!(cap_frames(44_100.0, f64::INFINITY), None);
}

#[test]
fn file_source_vocal_stem_id_requires_a_readable_file() {
    let stereo: Vec<f32> = (0..1000).flat_map(|_| [0.25f32, -0.25]).collect();
    let main = TempFile::new("wav");
    let good = TempFile::new("wav");
    let bad = TempFile::new("wav");
    write_float_wav(main.path(), 2, 48_000, &stereo);
    write_float_wav(good.path(), 2, 48_000, &stereo);
    std::fs::write(bad.path(), b"not audio").expect("bad file");

    let stem = VocalStemFile::new(good.path(), "sep-v1");
    let mut source = FileClipSource::with_vocal_stem(main.path(), Some(stem.clone()));
    assert_eq!(source.vocal_stem_id().as_deref(), Some("sep-v1"));
    let loaded = source
        .load_vocal_stem(&NullAnalysisContext)
        .expect("stem decodes");
    assert_eq!(loaded.samples.len(), 1000);

    let mut corrupt = FileClipSource::with_vocal_stem(
        main.path(),
        Some(VocalStemFile::new(bad.path(), "sep-v1")),
    );
    assert_eq!(corrupt.vocal_stem_id(), None);
    assert!(corrupt.load_vocal_stem(&NullAnalysisContext).is_none());
    assert_eq!(
        FileClipSource::new(main.path()).vocal_stem_id(),
        None,
        "no stem offered"
    );
    assert_eq!(
        FileClipSource::with_vocal_stem(main.path(), None).vocal_stem_id(),
        None
    );
}

/// A 32-bit float mono WAV whose `data` chunk declares `declared_bytes` but holds only `samples`.
fn write_lying_wav(path: &Path, declared_bytes: u32, samples: &[f32]) {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&36_u32.wrapping_add(declared_bytes).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&3u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&48_000u32.to_le_bytes());
    bytes.extend_from_slice(&(48_000u32 * 4).to_le_bytes());
    bytes.extend_from_slice(&4u16.to_le_bytes());
    bytes.extend_from_slice(&32u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&declared_bytes.to_le_bytes());
    for sample in samples {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    std::fs::write(path, bytes).expect("write lying wav");
}

#[test]
fn a_header_length_far_beyond_the_data_fails_the_job_instead_of_caching_silence() {
    // The header claims about 3 hours of mono audio (2 GB of data); only one second is there.
    let temp = TempFile::new("wav");
    write_lying_wav(temp.path(), 0x7FFF_FFF0, &vec![0.5_f32; 48_000]);
    let mut source = FileClipSource::new(temp.path());
    assert!(source.load(&NullAnalysisContext).is_none());
}

#[test]
fn a_small_shortfall_keeps_only_the_frames_the_decoder_produced() {
    // The header claims 100 000 frames, the data holds 99 000 of 0.5: no zero padding may appear.
    let temp = TempFile::new("wav");
    write_lying_wav(temp.path(), 100_000 * 4, &vec![0.5_f32; 99_000]);
    let mut source = FileClipSource::new(temp.path());
    let clip = source
        .load(&NullAnalysisContext)
        .expect("a small shortfall still loads");
    assert_eq!(clip.samples.len(), 99_000);
    assert!(clip.samples.iter().all(|s| (*s - 0.5).abs() < 1.0e-6));
}

/// Analysis reads formats symphonia rejects through the ffmpeg fallback (real ffmpeg; skips
/// without one).
#[cfg(feature = "ffmpeg")]
#[test]
fn file_source_decodes_an_opus_file_through_ffmpeg() {
    use std::process::{Command, Stdio};
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("tone.opus");
    let encoded = Command::new("ffmpeg")
        .args(["-nostdin", "-v", "error", "-y", "-f", "lavfi", "-i"])
        .arg("sine=frequency=440:duration=2")
        .args(["-ac", "2", "-ar", "48000", "-c:a", "libopus"])
        .arg(&file)
        .stdin(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !encoded {
        eprintln!("skipped: no ffmpeg with libopus available");
        return;
    }
    let mut source = FileClipSource::new(&file);
    let clip = source.load(&NullAnalysisContext).expect("opus decodes");
    assert_eq!(clip.sample_rate, 48_000.0);
    assert!(clip.samples.len() > 90_000);
    assert!(clip.samples.iter().any(|s| s.abs() > 0.05));
    assert!(source.content_hash().is_some());
}

#[test]
fn only_one_long_file_decode_runs_at_a_time() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::thread;
    use std::time::Duration;
    let active = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let handles: Vec<_> = (0..2)
        .map(|_| {
            let active = Arc::clone(&active);
            let peak = Arc::clone(&peak);
            thread::spawn(move || {
                let _guard = crate::clip_source::serialize_long_clip(Some(
                    crate::clip_source::LONG_CLIP_SECONDS + 1.0,
                ))
                .expect("long clip guard");
                let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                peak.fetch_max(now, Ordering::SeqCst);
                thread::sleep(Duration::from_millis(30));
                active.fetch_sub(1, Ordering::SeqCst);
            })
        })
        .collect();
    for handle in handles {
        handle.join().expect("thread");
    }
    assert_eq!(peak.load(Ordering::SeqCst), 1);
    assert!(crate::clip_source::serialize_long_clip(Some(60.0)).is_none());
}
