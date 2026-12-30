#![cfg(unix)]

mod support;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use om_video::{
    BackgroundSource, ClipConfig, ClipLength, DeckInput, DeckSlot, DeckStatus, FadeSide,
    FfmpegSource, OutputConfig, VideoEngine, VideoError, VideoSource,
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

/// Asks until `done` accepts the answer; decoding happens on the source's own thread.
fn settle<T: std::fmt::Debug>(mut ask: impl FnMut() -> T, done: impl Fn(&T) -> bool) -> T {
    let started = Instant::now();
    loop {
        let answer = ask();
        if done(&answer) {
            return answer;
        }
        assert!(
            started.elapsed() < PATIENT,
            "never settled; last: {answer:?}"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn background(dir: &Path, body: &str, frames: u64) -> BackgroundSource {
    let bin = fake_ffmpeg(dir, body);
    BackgroundSource::with_binary(bin, &clip(dir, frames), 16, 16, 10.0).unwrap()
}

/// Waits for this very frame, whatever is held meanwhile.
fn reach(source: &mut BackgroundSource, index: u64) {
    let level = Some((index + 1) as u8);
    settle(
        || source.frame_at(index).unwrap().map(|f| f.data()[0]),
        |seen| *seen == level,
    );
}

#[test]
fn a_hung_ffmpeg_never_holds_up_the_caller() {
    let dir = tempfile::tempdir().unwrap();
    let mut source = background(dir.path(), "exec sleep 60", 1);
    let started = Instant::now();
    for index in [0, 100, 3] {
        assert_eq!(source.frame_at(index).unwrap(), None);
        assert!(source.is_pending());
    }
    assert!(started.elapsed() < Duration::from_secs(1));
    drop(source);
    assert!(started.elapsed() < Duration::from_secs(3));
}

#[test]
fn the_last_frame_shows_while_a_seek_is_pending() {
    let dir = tempfile::tempdir().unwrap();
    // Seeks take a while; reading from the start does not.
    let body = format!(
        "case \"$*\" in *' -ss '*) sleep 30 ;; esac\n{}",
        streaming_body(dir.path())
    );
    let mut source = background(dir.path(), &body, 100);
    reach(&mut source, 0);
    let held = source.frame_at(90).unwrap().map(|f| f.data()[0]);
    assert_eq!(held, Some(1));
    assert!(!source.is_pending());
}

#[test]
fn a_short_loop_plays_from_memory() {
    let dir = tempfile::tempdir().unwrap();
    let mut source = background(dir.path(), &streaming_body(dir.path()), 100);
    for _ in 0..3 {
        for index in 20..35 {
            reach(&mut source, index);
        }
    }
    assert_eq!(runs(dir.path()), [20]);
}

#[test]
fn reverse_play_restarts_rarely() {
    let dir = tempfile::tempdir().unwrap();
    let mut source = background(dir.path(), &streaming_body(dir.path()), 100);
    for index in (30..=90).rev() {
        reach(&mut source, index);
    }
    // Not once per step: 60 steps back cost a few reads of up to two seconds each.
    let runs = runs(dir.path());
    assert!(runs.len() <= 6, "{runs:?}");
}

#[test]
fn a_loop_opened_past_its_end_wraps_without_reading_the_whole_clip_first() {
    let dir = tempfile::tempdir().unwrap();
    let path = clip(dir.path(), 4);
    std::fs::write(
        format!("{}.probe", path.display()),
        "Input #0, mov, from 'x':\n  Duration: 00:00:00.40, start: 0.000000\n",
    )
    .unwrap();
    let bin = fake_ffmpeg(dir.path(), &streaming_body(dir.path()));
    let source = BackgroundSource::with_binary(bin, &path, 16, 16, 10.0).unwrap();
    let length = settle(
        || source.metadata().length,
        |length| *length != ClipLength::Unknown,
    );
    assert_eq!(length, ClipLength::Frames(4));
    assert!(
        runs(dir.path()).is_empty(),
        "nothing was decoded to learn it"
    );
}

#[test]
fn a_length_stated_too_long_is_corrected() {
    let dir = tempfile::tempdir().unwrap();
    let path = clip(dir.path(), 4);
    std::fs::write(
        format!("{}.probe", path.display()),
        "Input #0, mov, from 'x':\n  Duration: 00:00:05.00, start: 0.000000\n",
    )
    .unwrap();
    let bin = fake_ffmpeg(dir.path(), &streaming_body(dir.path()));
    let mut source = BackgroundSource::with_binary(bin, &path, 16, 16, 10.0).unwrap();
    settle(
        || (source.frame_at(30).unwrap(), source.metadata().length),
        |(_, length)| *length == ClipLength::Frames(4),
    );
}

#[test]
fn a_background_failure_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let mut source = background(dir.path(), "echo 'bad header' >&2; exit 1", 1);
    let error = settle(|| source.frame_at(0), Result::is_err);
    assert_eq!(error, Err(VideoError::FfmpegFailed("bad header".into())));
}

#[cfg(target_os = "linux")]
#[test]
fn dropping_a_background_source_kills_the_child() {
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("pid");
    let body = format!(
        "case \"$*\" in *-hide_banner*) exit 1 ;; esac\necho $$ > '{}'; head -c 1024 /dev/zero; \
         exec sleep 60",
        pid_file.display()
    );
    let mut source = background(dir.path(), &body, 1);
    settle(|| source.frame_at(0).unwrap(), Option::is_some);
    let pid = std::fs::read_to_string(pid_file).unwrap();
    let process = Path::new("/proc").join(pid.trim());
    drop(source);
    // The thread may still be waiting on the pipe when the drop gives up on it.
    settle(|| process.exists(), |alive| !alive);
}

/// An engine with one clip on deck A, and what it shows at a position once it has settled.
struct Deck {
    engine: VideoEngine,
}

impl Deck {
    fn new(dir: &Path, path: &Path, loop_clip: bool) -> Self {
        let bin = fake_ffmpeg(dir, &streaming_body(dir));
        let output = OutputConfig::new(16, 16, 10.0).unwrap();
        let mut engine = VideoEngine::new(output).with_ffmpeg_binary(bin);
        let mut config = ClipConfig::new(path);
        config.loop_clip = loop_clip;
        engine.load(DeckSlot::A, &config).unwrap();
        Self { engine }
    }

    fn tick(&mut self, position: f64) -> (u8, DeckStatus) {
        let inputs = [
            DeckInput::at(Some(position), FadeSide::Left),
            DeckInput::default(),
            DeckInput::default(),
            DeckInput::default(),
        ];
        let level = self.engine.tick(&inputs, 0.0).pixel(0, 0).unwrap()[0];
        (level, self.engine.status(DeckSlot::A).clone())
    }

    fn shows(&mut self, position: f64, level: u8, frame: u64) {
        let want = (level, DeckStatus::Showing { frame });
        settle(|| self.tick(position), |seen| *seen == want);
    }
}

#[test]
fn the_engine_plays_loops_and_seeks_a_video_file() {
    let dir = tempfile::tempdir().unwrap();
    let mut deck = Deck::new(dir.path(), &clip(dir.path(), 3), true);
    // Far past the end before the length is known, then ordinary wrapping.
    deck.shows(5.0, 3, 2);
    deck.shows(0.0, 1, 0);
    deck.shows(0.4, 2, 1);
}

#[test]
fn a_one_frame_clip_stays_on_screen_without_looping() {
    let dir = tempfile::tempdir().unwrap();
    let mut deck = Deck::new(dir.path(), &clip(dir.path(), 1), false);
    deck.shows(5.0, 1, 0);
    deck.shows(60.0, 1, 0);
}

#[test]
fn an_image_format_is_a_still_even_when_ffmpeg_repeats_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = clip(dir.path(), 2);
    std::fs::write(
        format!("{}.probe", path.display()),
        "Input #0, jpeg_pipe, from 'file:s.jpg':\n  Duration: N/A, bitrate: N/A\n",
    )
    .unwrap();
    let mut deck = Deck::new(dir.path(), &path, false);
    deck.shows(0.1, 1, 0);
    deck.shows(9.0, 1, 0);
}

#[test]
fn an_unchanged_picture_is_the_same_frame() {
    let dir = tempfile::tempdir().unwrap();
    let mut deck = Deck::new(dir.path(), &clip(dir.path(), 3), false);
    deck.shows(0.0, 1, 0);
    let first = deck.engine.last_frame().clone();
    deck.tick(0.01);
    assert!(deck.engine.last_frame().shares_pixels(&first));
    deck.shows(0.1, 2, 1);
    assert!(!deck.engine.last_frame().shares_pixels(&first));
}
