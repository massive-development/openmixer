#![cfg(unix)]

mod support;

use std::path::{Path, PathBuf};
use std::time::Duration;

use om_video::{
    ClipConfig, ClipLength, DeckInput, DeckSlot, DeckStatus, FadeSide, FfmpegSource, OutputConfig,
    VideoEngine, VideoError, VideoSource,
};
use support::{fake_ffmpeg, runs, streaming_body};

/// A generous limit: these fakes answer in milliseconds unless the machine is loaded.
const PATIENT: Duration = Duration::from_secs(30);

fn clip(dir: &Path, frames: u64) -> PathBuf {
    // A hostile name must reach ffmpeg as one `file:` argument.
    let path = dir.join("-my clip; rm -rf x.mp4");
    std::fs::write(&path, frames.to_string()).unwrap();
    path
}

fn source(dir: &Path, body: &str, frames: u64) -> FfmpegSource {
    let bin = fake_ffmpeg(dir, body);
    FfmpegSource::with_binary(bin, &clip(dir, frames), 16, 16, 10.0)
        .unwrap()
        .with_timeout(PATIENT)
}

fn streaming(dir: &Path, frames: u64) -> FfmpegSource {
    source(dir, &streaming_body(dir), frames)
}

/// The grey level of the frame, checking every pixel of it arrived.
fn value(source: &mut FfmpegSource, index: u64) -> Option<u8> {
    let frame = source.frame_at(index).unwrap()?;
    let level = frame.data()[0];
    assert_eq!(frame.data(), [level, level, level, 255].repeat(16 * 16));
    Some(level)
}

#[test]
fn sequential_reads_use_one_process_and_learn_the_length() {
    let dir = tempfile::tempdir().unwrap();
    let mut source = streaming(dir.path(), 5);
    assert_eq!(source.metadata().length, ClipLength::Unknown);
    let seen = [0, 1, 2, 3, 4].map(|i| value(&mut source, i));
    assert_eq!(seen, [1, 2, 3, 4, 5].map(Some));
    assert_eq!(value(&mut source, 4), Some(5));
    assert_eq!(value(&mut source, 5), None);
    assert_eq!(source.metadata().length, ClipLength::Frames(5));
    assert_eq!(runs(dir.path()), [0]);
}

#[test]
fn small_jumps_read_on_and_other_seeks_restart() {
    let dir = tempfile::tempdir().unwrap();
    let mut source = streaming(dir.path(), 100);
    assert_eq!(value(&mut source, 0), Some(1));
    assert_eq!(value(&mut source, 10), Some(11));
    assert_eq!(runs(dir.path()), [0]);
    assert_eq!(value(&mut source, 3), Some(4));
    assert_eq!(value(&mut source, 90), Some(91));
    assert_eq!(runs(dir.path()), [0, 3, 90]);
}

#[test]
fn seeking_past_the_end_is_remembered_and_the_length_can_be_found() {
    let dir = tempfile::tempdir().unwrap();
    let mut source = streaming(dir.path(), 4);
    assert_eq!(value(&mut source, 50), None);
    assert_eq!(value(&mut source, 60), None);
    assert_eq!(runs(dir.path()), [50]);
    assert_eq!(source.resolve_length().unwrap(), ClipLength::Frames(4));
    assert_eq!(runs(dir.path()), [50, 0]);
}

#[test]
fn a_clip_without_frames_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let mut source = streaming(dir.path(), 0);
    assert!(matches!(
        source.frame_at(0),
        Err(VideoError::FfmpegFailed(m)) if m.contains("no video")
    ));
}

#[test]
fn failure_carries_stderr_and_is_not_respawned() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("spawns");
    let body = format!(
        "echo x >> '{}'; echo 'bad header' >&2; exit 1",
        log.display()
    );
    let mut source = source(dir.path(), &body, 1);
    let first = source.frame_at(0).unwrap_err();
    assert_eq!(first, VideoError::FfmpegFailed("bad header".into()));
    assert_eq!(source.frame_at(1).unwrap_err(), first);
    assert_eq!(std::fs::read_to_string(log).unwrap(), "x\n");
}

#[test]
fn stderr_is_capped() {
    let dir = tempfile::tempdir().unwrap();
    let body = "head -c 100000 /dev/zero | tr '\\000' e >&2; exit 1";
    let err = source(dir.path(), body, 1).frame_at(0).unwrap_err();
    assert!(matches!(err, VideoError::FfmpegFailed(m) if m.len() == 4096));
}

#[test]
fn a_truncated_frame_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let err = source(dir.path(), "printf abc", 1).frame_at(0).unwrap_err();
    assert!(matches!(err, VideoError::FfmpegFailed(m) if m.contains("truncated")));
}

#[test]
fn a_hung_child_times_out() {
    let dir = tempfile::tempdir().unwrap();
    let hung = source(dir.path(), "exec sleep 60", 1);
    let mut hung = hung.with_timeout(Duration::from_millis(100));
    assert!(matches!(
        hung.frame_at(0),
        Err(VideoError::FfmpegFailed(m)) if m.contains("timed out")
    ));
}

#[cfg(target_os = "linux")]
#[test]
fn dropping_the_source_kills_the_child() {
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("pid");
    let body = format!(
        "echo $$ > '{}'; head -c 1024 /dev/zero; exec sleep 60",
        pid_file.display()
    );
    let mut source = source(dir.path(), &body, 1);
    source.frame_at(0).unwrap();
    let pid = std::fs::read_to_string(pid_file).unwrap();
    let process = Path::new("/proc").join(pid.trim());
    assert!(process.exists());
    drop(source);
    assert!(!process.exists());
}

#[test]
fn a_missing_binary_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("no-such-ffmpeg");
    let mut source = FfmpegSource::with_binary(bin, &clip(dir.path(), 1), 16, 16, 10.0).unwrap();
    assert_eq!(source.frame_at(0), Err(VideoError::FfmpegMissing));
}

#[test]
fn the_engine_plays_loops_and_seeks_a_video_file() {
    let dir = tempfile::tempdir().unwrap();
    let bin = fake_ffmpeg(dir.path(), &streaming_body(dir.path()));
    let output = OutputConfig::new(16, 16, 10.0).unwrap();
    let mut engine = VideoEngine::new(output).with_ffmpeg_binary(bin);
    let mut config = ClipConfig::new(clip(dir.path(), 3));
    config.loop_clip = true;
    engine.load(DeckSlot::A, &config).unwrap();
    let mut shown = |position: f64| {
        let pixel = engine
            .tick(
                &[
                    DeckInput::at(Some(position), FadeSide::Left),
                    DeckInput::default(),
                    DeckInput::default(),
                    DeckInput::default(),
                ],
                0.0,
            )
            .pixel(0, 0)
            .unwrap();
        (pixel[0], engine.status(DeckSlot::A).clone())
    };
    let at = |frame| DeckStatus::Showing { frame };
    // Far past the end before the length is known, then ordinary wrapping.
    assert_eq!(shown(5.0), (3, at(2)));
    assert_eq!(shown(0.0), (1, at(0)));
    assert_eq!(shown(0.4), (2, at(1)));
}
