//! Decoded frames kept around the playhead, so short loops and reverse play come from memory.

use std::collections::BTreeMap;

use crate::VideoFrame;

/// Memory one clip's frames may use: about 7 s of 640×360, 1.5 s of 720p or 0.6 s of 1080p at
/// 30 frames a second.
pub const CACHE_BYTES: usize = 160 << 20;
const MIN_FRAMES: usize = 8;
const MAX_FRAMES: usize = 600;
/// A frame behind the direction of travel is this many times less worth keeping.
const BEHIND_WEIGHT: u64 = 3;

#[derive(Debug)]
pub struct FrameCache {
    frames: BTreeMap<u64, VideoFrame>,
    capacity: usize,
}

impl FrameCache {
    pub fn new(capacity: usize) -> Self {
        Self {
            frames: BTreeMap::new(),
            capacity: capacity.max(1),
        }
    }

    /// A cache of [`CACHE_BYTES`] for frames of this size.
    pub fn for_frame_bytes(bytes: usize) -> Self {
        Self::new((CACHE_BYTES / bytes.max(1)).clamp(MIN_FRAMES, MAX_FRAMES))
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn get(&self, index: u64) -> Option<&VideoFrame> {
        self.frames.get(&index)
    }

    /// Adds a frame, then drops the frames least useful to a playhead at `at`.
    pub fn insert(&mut self, index: u64, frame: VideoFrame, at: u64, reverse: bool) {
        self.frames.insert(index, frame);
        while self.frames.len() > self.capacity {
            self.evict(at, reverse);
        }
    }

    /// The first index from `from` on that is not held.
    pub fn run_end(&self, from: u64) -> u64 {
        let mut next = from;
        for (&index, _) in self.frames.range(from..) {
            if index != next {
                break;
            }
            next += 1;
        }
        next
    }

    /// The lowest index of the unbroken run that ends at `to`, which must be held.
    pub fn run_start(&self, to: u64) -> u64 {
        let mut low = to;
        for (&index, _) in self.frames.range(..to).rev() {
            if index + 1 != low {
                break;
            }
            low = index;
        }
        low
    }

    /// Only the two ends can be the farthest, so this is O(log n).
    fn evict(&mut self, at: u64, reverse: bool) {
        let score = |index: u64| {
            let behind = if reverse { index > at } else { index < at };
            index.abs_diff(at) * if behind { BEHIND_WEIGHT } else { 1 }
        };
        let (Some(&first), Some(&last)) =
            (self.frames.keys().next(), self.frames.keys().next_back())
        else {
            return;
        };
        let victim = if score(first) >= score(last) {
            first
        } else {
            last
        };
        self.frames.remove(&victim);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame() -> VideoFrame {
        VideoFrame::solid(1, 1, [0; 4]).unwrap()
    }

    fn held(cache: &FrameCache) -> Vec<u64> {
        cache.frames.keys().copied().collect()
    }

    fn fill(cache: &mut FrameCache, range: std::ops::Range<u64>, reverse: bool) {
        for i in range {
            cache.insert(i, frame(), i, reverse);
        }
    }

    #[test]
    fn forward_play_keeps_the_newest_frames() {
        let mut cache = FrameCache::new(4);
        fill(&mut cache, 0..10, false);
        assert_eq!(held(&cache), [6, 7, 8, 9]);
    }

    #[test]
    fn a_loop_shorter_than_the_cache_stays_whole_and_old_frames_go_first() {
        let mut cache = FrameCache::new(20);
        fill(&mut cache, 1000..1020, false);
        fill(&mut cache, 100..115, false);
        assert_eq!((cache.run_start(114), cache.run_end(100)), (100, 115));
    }

    #[test]
    fn reverse_play_drops_the_frames_already_shown() {
        let mut cache = FrameCache::new(8);
        fill(&mut cache, 10..18, false);
        // Playing backwards at 10, the frames before it arrive.
        for i in 5..10 {
            cache.insert(i, frame(), 10, true);
        }
        assert_eq!(held(&cache), [5, 6, 7, 8, 9, 10, 11, 12]);
    }

    #[test]
    fn runs_stop_at_gaps() {
        let mut cache = FrameCache::new(16);
        for i in [1, 2, 3, 7, 8] {
            cache.insert(i, frame(), 0, false);
        }
        assert_eq!((cache.run_end(1), cache.run_end(4)), (4, 4));
        assert_eq!((cache.run_start(8), cache.run_start(3)), (7, 1));
    }

    #[test]
    fn capacity_follows_the_frame_size() {
        assert_eq!(FrameCache::for_frame_bytes(640 * 360 * 4).capacity(), 182);
        assert_eq!(FrameCache::for_frame_bytes(1920 * 1080 * 4).capacity(), 20);
        assert_eq!(FrameCache::for_frame_bytes(4).capacity(), MAX_FRAMES);
        assert_eq!(
            FrameCache::for_frame_bytes(usize::MAX).capacity(),
            MIN_FRAMES
        );
    }
}
