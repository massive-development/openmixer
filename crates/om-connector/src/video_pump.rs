//! The one video thread: takes new frames from the host and encodes each once.
//!
//! Frames are encoded at most about 15 times a second while somebody watches and twice a second
//! otherwise, so a first request is answered at once without encoding for nobody at full rate.
//! It is separate from the state thread so a slow encode cannot delay `/state` and `/events`.

use crate::video::{ConnectorVideoFrame, VideoFeed, VideoPoll};
use crate::video_hub::VideoHub;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// At most 15 frames a second.
const FRAME_INTERVAL: Duration = Duration::from_millis(66);
const IDLE_INTERVAL: Duration = Duration::from_millis(500);
/// How soon a new frame or a new client is noticed.
const TICK: Duration = Duration::from_millis(10);

pub(crate) struct VideoPump {
    pub feed: VideoFeed,
    pub hub: Arc<VideoHub>,
    pub stop: Arc<AtomicBool>,
}

/// What has been taken from the feed so far.
#[derive(Default)]
struct Progress {
    seen: Option<u64>,
    /// When the last frame was taken, or the feed last had none.
    at: Option<Instant>,
    failing: bool,
}

impl VideoPump {
    pub fn run(mut self) {
        let mut progress = Progress::default();
        while !self.stop.load(Relaxed) {
            if self.due(&progress) {
                self.step(&mut progress);
            }
            std::thread::sleep(TICK);
        }
        self.hub.close();
    }

    fn due(&self, progress: &Progress) -> bool {
        let interval = if self.hub.watched() {
            FRAME_INTERVAL
        } else {
            IDLE_INTERVAL
        };
        progress.at.is_none_or(|at| at.elapsed() >= interval)
    }

    fn step(&mut self, progress: &mut Progress) {
        let started = Instant::now();
        match (self.feed)(progress.seen) {
            VideoPoll::Unavailable => {
                self.hub.forget();
                progress.seen = None;
            }
            // Asked again next tick, so a slower source is not delayed by a whole interval.
            VideoPoll::Unchanged => return,
            VideoPoll::New(number, frame) => {
                progress.seen = Some(number);
                self.publish(&frame, &mut progress.failing);
            }
        }
        progress.at = Some(started);
    }

    /// Warns once per run of bad frames.
    fn publish(&self, frame: &ConnectorVideoFrame, failing: &mut bool) {
        match encode(frame) {
            Ok(image) => {
                self.hub.publish(Arc::from(image));
                *failing = false;
            }
            Err(error) => {
                if !std::mem::replace(failing, true) {
                    tracing::warn!(%error, "connector video frame cannot be encoded");
                }
                self.hub.forget();
            }
        }
    }
}

fn encode(frame: &ConnectorVideoFrame) -> Result<Vec<u8>, png::EncodingError> {
    let mut image = Vec::new();
    let mut encoder = png::Encoder::new(&mut image, frame.width, frame.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&frame.rgba)?;
    writer.finish()?;
    Ok(image)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_encode_as_png_and_bad_sizes_are_refused() {
        let mut frame = ConnectorVideoFrame {
            width: 2,
            height: 2,
            rgba: vec![255; 16],
        };
        assert!(encode(&frame).is_ok_and(|i| i.starts_with(b"\x89PNG")));
        frame.rgba.pop();
        assert!(encode(&frame).is_err());
    }
}
