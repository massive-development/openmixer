//! Beat grid seen by sync and quantize. Analysis supplies real grids; [`FixedTempoGrid`]
//! covers constant-tempo material and tests. Positions are source frames; beat 0 is a downbeat.

/// Maps source frames to beats and back. Implementations are shared between control threads.
pub trait BeatGrid: Send + Sync {
    fn bpm(&self) -> f64;

    /// The tempo of the stretch that holds `frame`.
    fn bpm_at(&self, _frame: i64) -> f64 {
        self.bpm()
    }

    fn beats_per_bar(&self) -> i32 {
        4
    }

    /// Sample rate of the source the grid's frames are counted in; 0 when unknown.
    fn source_sample_rate(&self) -> f64 {
        0.0
    }

    fn beat_at_frame(&self, frame: i64) -> f64;

    fn frame_at_beat(&self, beat: f64) -> i64;

    /// The constant-tempo stretch that holds `frame`, which the FX racks follow on the audio
    /// thread. The default measures a short stretch; a grid that knows its tempo changes should
    /// return the whole one, so effects find the beat at once after a jump inside it.
    fn segment_at(&self, frame: i64) -> GridSegment {
        let end = frame.saturating_add(MEASURED_FRAMES);
        let beat = self.beat_at_frame(frame);
        GridSegment {
            start_frame: frame as f64,
            end_frame: end as f64,
            anchor_frame: frame as f64,
            anchor_beat: beat,
            beats_per_frame: (self.beat_at_frame(end) - beat) / MEASURED_FRAMES as f64,
        }
    }
}

/// Length of the stretch the default [`BeatGrid::segment_at`] measures: about 90 ms, so two of them
/// outlast several control ticks.
const MEASURED_FRAMES: i64 = 4096;

/// A stretch of a [`BeatGrid`] with one tempo, in source frames. The ends may be infinite.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct GridSegment {
    pub start_frame: f64,
    /// First frame past the segment.
    pub end_frame: f64,
    /// A frame whose beat is known; it need not lie inside the segment.
    pub anchor_frame: f64,
    pub anchor_beat: f64,
    pub beats_per_frame: f64,
}

impl GridSegment {
    pub fn contains(&self, frame: f64) -> bool {
        (self.start_frame..self.end_frame).contains(&frame)
    }

    pub fn beat_at(&self, frame: f64) -> f64 {
        self.anchor_beat + (frame - self.anchor_frame) * self.beats_per_frame
    }
}

/// Where phrases fall on a deck's [`BeatGrid`]: one starts at beat `first_beat` and every `beats`
/// beats before and after it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PhraseGrid {
    /// Beat index on the deck's grid where a phrase starts.
    pub first_beat: f64,
    /// Beats per phrase.
    pub beats: u32,
}

impl PhraseGrid {
    /// False for values nothing can be lined up on (no length, a start that is not a number).
    pub fn is_usable(&self) -> bool {
        self.beats > 0 && self.first_beat.is_finite()
    }
}

/// Constant-tempo grid. `first_beat_frame` is the source frame of beat 0 (may be negative or
/// beyond the start of the track).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FixedTempoGrid {
    tempo: f64,
    frames_per_beat: f64,
    origin: i64,
    sample_rate: f64,
    beats_per_bar: i32,
}

impl FixedTempoGrid {
    pub fn new(bpm: f64, source_sample_rate: f64, first_beat_frame: i64) -> Self {
        Self {
            tempo: bpm,
            frames_per_beat: source_sample_rate * 60.0 / bpm,
            origin: first_beat_frame,
            sample_rate: source_sample_rate,
            beats_per_bar: 4,
        }
    }

    /// A constant grid with a manual meter (beats per bar).
    pub fn with_beats_per_bar(
        bpm: f64,
        source_sample_rate: f64,
        first_beat_frame: i64,
        beats_per_bar: i32,
    ) -> Self {
        Self {
            beats_per_bar: beats_per_bar.max(1),
            ..Self::new(bpm, source_sample_rate, first_beat_frame)
        }
    }
}

impl BeatGrid for FixedTempoGrid {
    fn bpm(&self) -> f64 {
        self.tempo
    }

    fn beats_per_bar(&self) -> i32 {
        self.beats_per_bar
    }

    fn source_sample_rate(&self) -> f64 {
        self.sample_rate
    }

    fn beat_at_frame(&self, frame: i64) -> f64 {
        (frame - self.origin) as f64 / self.frames_per_beat
    }

    fn frame_at_beat(&self, beat: f64) -> i64 {
        let offset = if beat < 0.0 { -0.5 } else { 0.5 };
        self.origin + (beat * self.frames_per_beat + offset) as i64
    }

    fn segment_at(&self, _frame: i64) -> GridSegment {
        GridSegment {
            start_frame: f64::NEG_INFINITY,
            end_frame: f64::INFINITY,
            anchor_frame: self.origin as f64,
            anchor_beat: 0.0,
            beats_per_frame: 1.0 / self.frames_per_beat,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f64 = 44_100.0;

    #[test]
    fn fixed_grid_maps_frames_and_beats() {
        let grid = FixedTempoGrid::new(120.0, RATE, 1000);
        assert_eq!(grid.frame_at_beat(2.0), 1000 + 44_100);
        assert!((grid.beat_at_frame(1000 + 22_050) - 1.0).abs() < 1e-9);
        assert!((grid.beat_at_frame(0) - (-1000.0 / 22_050.0)).abs() < 1e-9);
        assert_eq!(grid.beats_per_bar(), 4);
        let three = FixedTempoGrid::with_beats_per_bar(120.0, RATE, 1000, 3);
        assert_eq!(three.beats_per_bar(), 3);
        assert_eq!(three.source_sample_rate(), RATE);
    }
}
