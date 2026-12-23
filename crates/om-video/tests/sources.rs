mod support;

use om_video::{ClipLength, PngSource, VideoError, VideoSource};
use support::write_png;

fn red(source: &mut PngSource, index: u64) -> Option<u8> {
    let frame = source.frame_at(index).unwrap()?;
    frame.pixel(0, 0).map(|p| p[0])
}

#[test]
fn a_still_returns_the_same_frame_at_any_index() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("still.png");
    write_png(&file, 3, 2, [7, 8, 9, 255]);
    let mut source = PngSource::open(&file, 25.0).unwrap();
    assert_eq!(source.metadata().length, ClipLength::Still);
    assert_eq!(source.metadata().fps, 25.0);
    assert_eq!(red(&mut source, 0), Some(7));
    assert_eq!(red(&mut source, u64::MAX), Some(7));
}

#[test]
fn a_folder_plays_in_filename_order() {
    let dir = tempfile::tempdir().unwrap();
    for (name, value) in [("b.png", 20), ("c.PNG", 30), ("a.png", 10)] {
        write_png(&dir.path().join(name), 1, 1, [value, 0, 0, 255]);
    }
    std::fs::write(dir.path().join("notes.txt"), "ignored").unwrap();
    let mut source = PngSource::open(dir.path(), 10.0).unwrap();
    assert_eq!(source.metadata().length, ClipLength::Frames(3));
    let seen = [0, 1, 2, 1, 1].map(|i| red(&mut source, i));
    assert_eq!(seen, [10, 20, 30, 20, 20].map(Some));
    assert_eq!(red(&mut source, 3), None);
}

#[test]
fn bad_input_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    assert!(matches!(
        PngSource::open(dir.path(), 30.0),
        Err(VideoError::EmptySequence(_))
    ));
    assert!(matches!(
        PngSource::open(&dir.path().join("missing.png"), 30.0),
        Err(VideoError::Io { .. })
    ));
    let bad = dir.path().join("bad.png");
    std::fs::write(&bad, "junk").unwrap();
    assert!(matches!(
        PngSource::open(&bad, 30.0),
        Err(VideoError::Png(_))
    ));
    assert!(matches!(
        PngSource::open(&bad, 0.0),
        Err(VideoError::InvalidConfig(_))
    ));
}

#[test]
fn a_bad_later_frame_errors_without_stopping_the_others() {
    let dir = tempfile::tempdir().unwrap();
    write_png(&dir.path().join("1.png"), 1, 1, [1, 0, 0, 255]);
    std::fs::write(dir.path().join("2.png"), "junk").unwrap();
    let mut source = PngSource::open(dir.path(), 30.0).unwrap();
    assert!(source.frame_at(1).is_err());
    assert_eq!(red(&mut source, 0), Some(1));
}
