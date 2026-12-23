//! The mixed video for the connector: copies each new picture out of the video service.

use om_connector::{ConnectorVideoFrame, VideoFeed, VideoPoll};
use om_video::VideoFrame;
use std::sync::Arc;

/// The latest mixed frame and its number; `None` while video is off.
pub type FrameLookup = Arc<dyn Fn() -> Option<(VideoFrame, u64)> + Send + Sync>;

/// The renderer numbers every pass, so a paused picture is recognised by its pixels and not
/// encoded again.
pub(super) fn feed(frames: FrameLookup) -> VideoFeed {
    let mut last: Option<VideoFrame> = None;
    Box::new(move |seen| {
        let Some((frame, number)) = frames() else {
            last = None;
            return VideoPoll::Unavailable;
        };
        if seen == Some(number) {
            return VideoPoll::Unchanged;
        }
        if seen.is_some() && last.as_ref() == Some(&frame) {
            // Keeping the newer copy makes the next comparison a pointer check.
            last = Some(frame);
            return VideoPoll::Unchanged;
        }
        let picture = ConnectorVideoFrame {
            width: frame.width(),
            height: frame.height(),
            rgba: frame.data().to_vec(),
        };
        last = Some(frame);
        VideoPoll::New(number, picture)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use om_core::sync::LockExt;
    use std::sync::Mutex;

    #[test]
    fn only_a_changed_picture_is_copied() {
        let red = VideoFrame::solid(2, 2, [255, 0, 0, 255]).unwrap();
        let blue = VideoFrame::solid(2, 2, [0, 0, 255, 255]).unwrap();
        let latest = Arc::new(Mutex::new(None));
        let source = Arc::clone(&latest);
        let mut feed = feed(Arc::new(move || source.lock_unpoisoned().clone()));
        assert_eq!(feed(None), VideoPoll::Unavailable);

        *latest.lock_unpoisoned() = Some((red.clone(), 1));
        assert!(matches!(feed(None), VideoPoll::New(1, f) if f.rgba == red.data()));
        assert_eq!(feed(Some(1)), VideoPoll::Unchanged);
        // Rendered again, same picture.
        *latest.lock_unpoisoned() = Some((red.clone(), 2));
        assert_eq!(feed(Some(1)), VideoPoll::Unchanged);
        *latest.lock_unpoisoned() = Some((blue.clone(), 3));
        assert!(matches!(feed(Some(1)), VideoPoll::New(3, f) if f.rgba == blue.data()));
        // After a gap the server holds nothing, so the same picture is sent again.
        assert!(matches!(feed(None), VideoPoll::New(3, _)));
    }
}
