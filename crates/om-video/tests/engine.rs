mod support;

use std::path::Path;

use om_video::{
    ClipConfig, DeckInput, DeckSlot, DeckStatus, FadeSide, OutputConfig, VideoEngine, VideoError,
    VideoFrame,
};
use support::write_png;

fn engine() -> VideoEngine {
    VideoEngine::new(OutputConfig::new(16, 16, 10.0).unwrap())
}

/// Ticks decks A and B on their natural sides, with C and D empty.
fn tick(engine: &mut VideoEngine, a: Option<f64>, b: Option<f64>, x: f32) -> &VideoFrame {
    let inputs = [
        DeckInput::at(a, FadeSide::Left),
        DeckInput::at(b, FadeSide::Right),
        DeckInput::default(),
        DeckInput::default(),
    ];
    engine.tick(&inputs, x)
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
    engine.load(DeckSlot::A, &ClipConfig::new(frames)).unwrap();
    let mut b = ClipConfig::new(still);
    b.offset_seconds = 1.0;
    engine.load(DeckSlot::B, &b).unwrap();
    engine
}

#[test]
fn ticks_follow_positions_and_crossfader() {
    let dir = tempfile::tempdir().unwrap();
    let mut engine = loaded(dir.path());
    assert_eq!(centre(engine.last_frame()), [0, 0, 0, 255]);
    let early = centre(tick(&mut engine, Some(0.1), Some(0.5), 1.0));
    assert_eq!(early, [150, 0, 0, 255]);
    assert_eq!(
        engine.status(DeckSlot::A),
        &DeckStatus::Showing { frame: 1 }
    );
    assert_eq!(engine.status(DeckSlot::B), &DeckStatus::Waiting);
    let mixed = centre(tick(&mut engine, Some(0.2), Some(1.0), 0.5));
    assert_eq!(mixed, [100, 0, 100, 255]);
    let ended = centre(tick(&mut engine, Some(0.2), Some(9.0), 1.0));
    assert_eq!(ended, [0, 0, 200, 255]);
    assert_eq!(centre(engine.last_frame()), [0, 0, 200, 255]);
}

#[test]
fn ended_idle_looping_and_retiming() {
    let dir = tempfile::tempdir().unwrap();
    let mut engine = loaded(dir.path());
    assert_eq!(
        centre(tick(&mut engine, Some(0.3), None, 0.0)),
        [0, 0, 0, 255]
    );
    assert_eq!(engine.status(DeckSlot::A), &DeckStatus::Ended);
    assert_eq!(engine.status(DeckSlot::B), &DeckStatus::Idle);
    engine.set_timing(DeckSlot::A, 0.0, true);
    assert_eq!(
        centre(tick(&mut engine, Some(0.3), None, 0.0)),
        [100, 0, 0, 255]
    );
    engine.set_timing(DeckSlot::A, -0.2, true);
    assert_eq!(
        centre(tick(&mut engine, Some(0.0), None, 0.0)),
        [200, 0, 0, 255]
    );
    engine.unload(DeckSlot::A);
    tick(&mut engine, Some(0.0), None, 0.0);
    assert_eq!(engine.status(DeckSlot::A), &DeckStatus::Empty);
}

#[test]
fn load_failures_stay_in_the_status() {
    let dir = tempfile::tempdir().unwrap();
    let mut engine = engine();
    let missing = ClipConfig::new(dir.path().join("none.mp4"));
    assert!(engine.load(DeckSlot::A, &missing).is_err());
    tick(&mut engine, Some(1.0), None, 0.0);
    assert!(matches!(
        engine.status(DeckSlot::A),
        DeckStatus::Failed(VideoError::Io { .. })
    ));
    let mut bad = ClipConfig::new(dir.path());
    bad.offset_seconds = f64::NAN;
    assert!(matches!(
        engine.load(DeckSlot::B, &bad),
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
    engine.load(DeckSlot::A, &clip).unwrap();
    assert_eq!(
        centre(tick(&mut engine, Some(0.1), None, 0.0)),
        [0, 0, 0, 255]
    );
    assert!(matches!(
        engine.status(DeckSlot::A),
        DeckStatus::Failed(VideoError::Png(_))
    ));
    assert_eq!(
        centre(tick(&mut engine, Some(0.0), None, 0.0)),
        [9, 9, 9, 255]
    );
}

/// Decks A to D, each a still of one colour.
fn four_stills(dir: &Path) -> VideoEngine {
    let colours = [[200, 0, 0], [0, 200, 0], [0, 0, 200], [100, 100, 100]];
    let mut engine = engine();
    for (slot, [r, g, b]) in DeckSlot::ALL.into_iter().zip(colours) {
        let path = dir.join(format!("{}.png", slot.index()));
        write_png(&path, 16, 16, [r, g, b, 255]);
        engine.load(slot, &ClipConfig::new(path)).unwrap();
    }
    engine
}

#[test]
fn four_decks_share_their_side_of_the_crossfader() {
    let dir = tempfile::tempdir().unwrap();
    let mut engine = four_stills(dir.path());
    let inputs = |sides: [FadeSide; 4]| sides.map(|side| DeckInput::at(Some(0.0), side));
    use FadeSide::{Left, Right};
    // A and C on the left, B and D on the right.
    let natural = inputs([Left, Right, Left, Right]);
    assert_eq!(centre(engine.tick(&natural, 0.0)), [100, 0, 100, 255]);
    assert_eq!(centre(engine.tick(&natural, 1.0)), [50, 150, 50, 255]);
    assert_eq!(centre(engine.tick(&natural, 0.5)), [75, 75, 75, 255]);
    // One deck alone on a side takes that side in full.
    let split = inputs([Right, Left, Right, Right]);
    assert_eq!(centre(engine.tick(&split, 0.0)), [0, 200, 0, 255]);
    // With everything on one side the crossfader cannot black it out.
    let all_left = inputs([Left; 4]);
    assert_eq!(centre(engine.tick(&all_left, 1.0)), [75, 75, 75, 255]);
    for slot in DeckSlot::ALL {
        assert_eq!(engine.status(slot), &DeckStatus::Showing { frame: 0 });
    }
}

#[test]
fn an_unchanged_still_is_scaled_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("big.png");
    write_png(&path, 64, 64, [10, 20, 30, 255]);
    let mut engine = engine();
    engine.load(DeckSlot::A, &ClipConfig::new(path)).unwrap();
    let first = tick(&mut engine, Some(0.0), None, 0.0).clone();
    let second = tick(&mut engine, Some(1.0), None, 0.0).clone();
    assert_eq!(first.data().as_ptr(), second.data().as_ptr());
    assert_eq!(centre(&second), [10, 20, 30, 255]);
}
