mod support;

use std::path::Path;

use om_video::{
    ClipConfig, DeckSide, DeckStatus, OutputConfig, VideoEngine, VideoError, VideoFrame,
};
use support::write_png;

fn engine() -> VideoEngine {
    VideoEngine::new(OutputConfig::new(16, 16, 10.0).unwrap())
}

fn centre(frame: &VideoFrame) -> [u8; 4] {
    frame.pixel(8, 8).unwrap()
}

/// Deck A: red ramp of three frames. Deck B: blue still from 1 s.
fn loaded(dir: &Path) -> VideoEngine {
    let frames = dir.join("a");
    std::fs::create_dir(&frames).unwrap();
    for i in 0..3u8 {
        let name = frames.join(format!("{i}.png"));
        write_png(&name, 16, 16, [100 + i * 50, 0, 0, 255]);
    }
    let still = dir.join("b.png");
    write_png(&still, 16, 16, [0, 0, 200, 255]);
    let mut engine = engine();
    engine.load(DeckSide::A, &ClipConfig::new(frames)).unwrap();
    let mut b = ClipConfig::new(still);
    b.offset_seconds = 1.0;
    engine.load(DeckSide::B, &b).unwrap();
    engine
}

#[test]
fn ticks_follow_positions_and_crossfader() {
    let dir = tempfile::tempdir().unwrap();
    let mut engine = loaded(dir.path());
    assert_eq!(centre(engine.last_frame()), [0, 0, 0, 255]);
    let early = centre(engine.tick(Some(0.1), Some(0.5), 1.0));
    assert_eq!(early, [150, 0, 0, 255]);
    assert_eq!(
        engine.status(DeckSide::A),
        &DeckStatus::Showing { frame: 1 }
    );
    assert_eq!(engine.status(DeckSide::B), &DeckStatus::Waiting);
    let mixed = centre(engine.tick(Some(0.2), Some(1.0), 0.5));
    assert_eq!(mixed, [100, 0, 100, 255]);
    let ended = centre(engine.tick(Some(0.2), Some(9.0), 1.0));
    assert_eq!(ended, [0, 0, 200, 255]);
    assert_eq!(centre(engine.last_frame()), [0, 0, 200, 255]);
}

#[test]
fn ended_idle_looping_and_retiming() {
    let dir = tempfile::tempdir().unwrap();
    let mut engine = loaded(dir.path());
    assert_eq!(centre(engine.tick(Some(0.3), None, 0.0)), [0, 0, 0, 255]);
    assert_eq!(engine.status(DeckSide::A), &DeckStatus::Ended);
    assert_eq!(engine.status(DeckSide::B), &DeckStatus::Idle);
    engine.set_timing(DeckSide::A, 0.0, true);
    assert_eq!(centre(engine.tick(Some(0.3), None, 0.0)), [100, 0, 0, 255]);
    engine.set_timing(DeckSide::A, -0.2, true);
    assert_eq!(centre(engine.tick(Some(0.0), None, 0.0)), [200, 0, 0, 255]);
    engine.unload(DeckSide::A);
    engine.tick(Some(0.0), None, 0.0);
    assert_eq!(engine.status(DeckSide::A), &DeckStatus::Empty);
}

#[test]
fn load_failures_stay_in_the_status() {
    let dir = tempfile::tempdir().unwrap();
    let mut engine = engine();
    let missing = ClipConfig::new(dir.path().join("none.mp4"));
    assert!(engine.load(DeckSide::A, &missing).is_err());
    engine.tick(Some(1.0), None, 0.0);
    assert!(matches!(
        engine.status(DeckSide::A),
        DeckStatus::Failed(VideoError::Io { .. })
    ));
    let mut bad = ClipConfig::new(dir.path());
    bad.offset_seconds = f64::NAN;
    assert!(matches!(
        engine.load(DeckSide::B, &bad),
        Err(VideoError::InvalidConfig(_))
    ));
}

#[test]
fn a_broken_frame_drops_the_deck_from_the_picture() {
    let dir = tempfile::tempdir().unwrap();
    write_png(&dir.path().join("0.png"), 16, 16, [9, 9, 9, 255]);
    std::fs::write(dir.path().join("1.png"), "junk").unwrap();
    let mut engine = engine();
    let clip = ClipConfig::new(dir.path());
    engine.load(DeckSide::A, &clip).unwrap();
    assert_eq!(centre(engine.tick(Some(0.1), None, 0.0)), [0, 0, 0, 255]);
    assert!(matches!(
        engine.status(DeckSide::A),
        DeckStatus::Failed(VideoError::Png(_))
    ));
    assert_eq!(centre(engine.tick(Some(0.0), None, 0.0)), [9, 9, 9, 255]);
}
