//! The segment grid: fixed, overlapping segments anchored at frame 0 in model frames, mapped to file
//! frames by exact rational scaling. Pure arithmetic shared by the window, the reader and the
//! separation worker.

use super::StemWindowError;

/// Highest segment index; keeps window tags and `c + 1` in range.
pub const MAX_SEGMENT: u32 = i32::MAX as u32;

/// Segment `c` covers model frames `[c * hop, c * hop + len)`; file frame `f` sits at model frame
/// `f * model_rate / file_rate`. At most two segments overlap any frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SegmentGrid {
    len: u64,
    hop: u64,
    model_rate: u64,
    file_rate: u64,
}

/// File frames covered by segment `c` alone (`Body`) or by `c - 1` and `c` (`Overlap`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Region {
    Body(u32),
    Overlap(u32),
}

impl SegmentGrid {
    /// `len` and `hop` are model frames; the offline pipeline uses `hop = len - round(len *
    /// overlap)`. The overlap must be shorter than the hop.
    pub fn new(
        len: usize,
        hop: usize,
        model_rate: u32,
        file_rate: u32,
    ) -> Result<Self, StemWindowError> {
        let grid = Self {
            len: len as u64,
            hop: hop as u64,
            model_rate: u64::from(model_rate),
            file_rate: u64::from(file_rate),
        };
        grid.validate()?;
        Ok(grid)
    }

    fn validate(&self) -> Result<(), StemWindowError> {
        if self.model_rate == 0 || self.file_rate == 0 {
            return Err(StemWindowError::Grid("a sample rate is zero"));
        }
        if self.hop == 0 || self.hop >= self.len {
            return Err(StemWindowError::Grid(
                "the hop must be shorter than the segment",
            ));
        }
        if self.len - self.hop >= self.hop {
            return Err(StemWindowError::Grid(
                "the overlap must be shorter than the hop",
            ));
        }
        if self.min_overlap_frames() < 1 || self.min_span(2 * self.hop - self.len) < 1 {
            return Err(StemWindowError::Grid("segments vanish at the file rate"));
        }
        Ok(())
    }

    /// Segment length in model frames.
    pub fn segment_len(&self) -> usize {
        self.len as usize
    }

    /// Distance between segment starts in model frames.
    pub fn hop(&self) -> usize {
        self.hop as usize
    }

    pub fn model_rate(&self) -> u32 {
        self.model_rate as u32
    }

    pub fn file_rate(&self) -> u32 {
        self.file_rate as u32
    }

    /// First file frame of segment `c`.
    pub fn start(&self, c: u32) -> i64 {
        self.file_frame_at(u128::from(c) * u128::from(self.hop))
    }

    /// One past the last file frame of segment `c`.
    pub fn end(&self, c: u32) -> i64 {
        self.file_frame_at(u128::from(c) * u128::from(self.hop) + u128::from(self.len))
    }

    /// File frames segment `c` spans.
    pub fn frames(&self, c: u32) -> usize {
        (self.end(c) - self.start(c)) as usize
    }

    /// Most file frames any segment spans: the size of one window slot.
    pub fn capacity(&self) -> usize {
        self.file_frame_at(u128::from(self.len)) as usize
    }

    /// The last segment starting at or before `frame` (its head or body holds the frame).
    pub fn segment_at(&self, frame: i64) -> u32 {
        let model = frame.max(0) as u128 * u128::from(self.model_rate);
        let c = model / (u128::from(self.hop) * u128::from(self.file_rate));
        u32::try_from(c).map_or(MAX_SEGMENT, |c| c.min(MAX_SEGMENT))
    }

    /// First and last segment (inclusive) holding any frame of `[start, end)`; `end > start`.
    pub fn touching(&self, start: i64, end: i64) -> (u32, u32) {
        let mut first = self.segment_at(start);
        if first > 0 && start < self.end(first - 1) {
            first -= 1;
        }
        (first, self.segment_at((end - 1).max(start)))
    }

    /// Shortest overlap between neighbouring segments in file frames; a crossfade must fit in it.
    pub fn min_overlap_frames(&self) -> i64 {
        self.min_span(self.len - self.hop)
    }

    // `model` frames always cover at least this many whole file frames, wherever they start.
    fn min_span(&self, model: u64) -> i64 {
        self.file_frame_at(u128::from(model)) - 1
    }

    /// First file frame at or after model frame `model`.
    fn file_frame_at(&self, model: u128) -> i64 {
        let f = (model * u128::from(self.file_rate)).div_ceil(u128::from(self.model_rate));
        i64::try_from(f).unwrap_or(i64::MAX)
    }

    pub(crate) fn region_at(&self, frame: i64) -> Region {
        let c = self.segment_at(frame);
        if c > 0 && frame < self.end(c - 1) {
            Region::Overlap(c)
        } else {
            Region::Body(c)
        }
    }

    /// `[lo, hi)` of a region in file frames.
    pub(crate) fn bounds(&self, region: Region) -> (i64, i64) {
        match region {
            Region::Overlap(c) => (self.start(c), self.end(c.saturating_sub(1))),
            Region::Body(0) => (0, self.start(1)),
            Region::Body(c) => (self.end(c - 1), self.start(c + 1)),
        }
    }

    /// Weight of segment `c - 1` at `frame` in overlap `c`: the offline triangular windows,
    /// normalised, which is `(overlap - x) / (overlap + 1)` at model offset `x` into segment `c`.
    pub(crate) fn prev_weight(&self, c: u32, frame: i64) -> f32 {
        let scaled = i128::from(frame) * i128::from(self.model_rate)
            - i128::from(c) * i128::from(self.hop) * i128::from(self.file_rate);
        let x = scaled as f64 / self.file_rate as f64;
        let overlap = (self.len - self.hop) as f64;
        ((overlap - x) / (overlap + 1.0)).clamp(0.0, 1.0) as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid(len: usize, hop: usize, model: u32, file: u32) -> SegmentGrid {
        SegmentGrid::new(len, hop, model, file).expect("valid grid")
    }

    #[test]
    fn equal_rates_map_model_frames_one_to_one() {
        let g = grid(96, 64, 44_100, 44_100);
        assert_eq!((g.start(0), g.end(0)), (0, 96));
        assert_eq!((g.start(3), g.end(3)), (192, 288));
        assert_eq!(g.capacity(), 96);
        assert_eq!(g.min_overlap_frames(), 31);
        assert_eq!(g.segment_at(63), 0);
        assert_eq!(g.segment_at(64), 1);
        assert_eq!(g.region_at(63), Region::Body(0));
        assert_eq!(g.region_at(64), Region::Overlap(1));
        assert_eq!(g.region_at(95), Region::Overlap(1));
        assert_eq!(g.region_at(96), Region::Body(1));
        assert_eq!(g.bounds(Region::Overlap(2)), (128, 160));
        assert_eq!(g.bounds(Region::Body(2)), (160, 192));
        assert_eq!(g.touching(10, 20), (0, 0));
        assert_eq!(g.touching(70, 80), (0, 1), "inside overlap 1");
        assert_eq!(g.touching(96, 130), (1, 2));
        assert_eq!(g.touching(0, 300), (0, 4));
    }

    #[test]
    fn rational_scaling_keeps_every_frame_in_its_model_segment() {
        let (len, hop, model, file) = (300_u64, 200_u64, 44_100_u64, 48_000_u64);
        let g = grid(len as usize, hop as usize, model as u32, file as u32);
        for f in 0..20_000_i64 {
            let pos = f as u64 * model;
            for c in 0..80_u32 {
                let lo = u64::from(c) * hop * file;
                let inside = pos >= lo && pos < lo + len * file;
                assert_eq!(f >= g.start(c) && f < g.end(c), inside, "frame {f} seg {c}");
            }
            let c = g.segment_at(f);
            assert!(g.start(c) <= f && f < g.start(c + 1), "frame {f}");
        }
        assert!((0..80).all(|c| g.frames(c) <= g.capacity()));
    }

    #[test]
    fn regions_tile_the_timeline_without_gaps() {
        let g = grid(300, 200, 44_100, 48_000);
        let mut f = 0;
        let mut last = None;
        while f < 20_000 {
            let region = g.region_at(f);
            let (lo, hi) = g.bounds(region);
            assert_eq!(lo, f, "region {region:?} starts where the last ended");
            assert!(hi > lo && last != Some(region));
            assert!((lo..hi).all(|x| g.region_at(x) == region));
            last = Some(region);
            f = hi;
        }
    }

    #[test]
    fn blend_weights_match_the_offline_triangular_windows() {
        let (len, hop) = (96_usize, 64_usize);
        let g = grid(len, hop, 44_100, 44_100);
        let tri = |i: usize| (i + 1).min(len - i) as f32;
        for c in 1..4_u32 {
            let base = c as usize * hop;
            for f in base..base + (len - hop) {
                let (wp, wc) = (tri(f - base + hop), tri(f - base));
                let t = g.prev_weight(c, f as i64);
                assert!((t - wp / (wp + wc)).abs() < 1e-6, "frame {f}");
            }
        }
    }

    #[test]
    fn invalid_grids_are_refused() {
        let refused = |len, hop, model, file| SegmentGrid::new(len, hop, model, file).is_err();
        assert!(refused(96, 0, 44_100, 44_100));
        assert!(refused(96, 96, 44_100, 44_100));
        assert!(refused(96, 48, 44_100, 44_100), "overlap equal to the hop");
        assert!(refused(96, 64, 0, 44_100));
        assert!(
            refused(4, 3, 44_100, 8_000),
            "no whole file frame of overlap"
        );
    }
}
