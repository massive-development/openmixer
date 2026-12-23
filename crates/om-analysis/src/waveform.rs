//! Builds [`WaveformData`] from a clip: the peak range of each block of `samples_per_point`
//! samples, plus loudness and the peak of the low, mid and high band from an overlapping FFT. FFT
//! frames are `hop` apart and each point blends the two frames around its centre, so the band
//! balance changes smoothly along the strip. A band's peak is the point's peak times the square
//! root of the band's energy share. Stateless and thread-safe. [`WaveformAnalyzer`] wraps it for the job service
//! (id "waveform").

use crate::partial_waveform::{PartialWaveform, PARTIAL_WAVEFORM_VERSION};
use crate::spectrum::{pool, FrameAnalyzer, Moment};
use crate::{AnalysisContext, Analyzer, AudioClip, WaveformData, WaveformLevel, WaveformPoint};
use std::sync::Arc;

/// Frames between cancellation checks and progress reports.
const REPORT_EVERY: usize = 256;
/// Share of the progress bar the FFT pass takes; assembling the points is the rest.
const FFT_PROGRESS: f32 = 0.9;
/// At most this many partial snapshots per track, so memory and uploads stay bounded.
const MAX_PARTIALS: usize = 24;
/// Points between progress writes when no snapshot is published.
const PROGRESS_EVERY_POINTS: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WaveformOptions {
    /// Finest level: about 2.9 ms at 44.1 kHz.
    pub samples_per_point: usize,
    /// FFT frame of `1 << fft_order` samples (2048: 46 ms, bins of 21.5 Hz at 44.1 kHz).
    pub fft_order: u32,
    /// Samples between FFT frames.
    pub hop: usize,
}

impl Default for WaveformOptions {
    fn default() -> Self {
        Self {
            samples_per_point: 128,
            fft_order: 11,
            hop: 512,
        }
    }
}

fn peak_range(block: &[f32]) -> (f32, f32) {
    block
        .iter()
        .fold((1.0f32, -1.0f32), |(lo, hi), &x| (lo.min(x), hi.max(x)))
}

/// What one FFT frame says about the audio around it.
#[derive(Debug, Clone, Copy)]
struct Frame {
    moment: Moment,
    /// Energy share of the low, mid and high band.
    bands: [f32; 3],
}

/// Loudness (mean square) and band shares of the blend of the frames around `centre` (a sample
/// index), weighted by closeness. The band shares blend by energy, so a loud frame outweighs a
/// quiet neighbour. `last` is the final frame index of the whole clip, which the ends clamp to.
fn blend_frames(
    frames: &[Frame],
    last: usize,
    centre: f64,
    frame_size: usize,
    hop: usize,
) -> (f32, [f32; 3]) {
    let position = ((centre - frame_size as f64 / 2.0) / hop as f64).max(0.0);
    let first = (position.floor() as usize).min(last);
    let second = (first + 1).min(last);
    let into = (position - first as f64).clamp(0.0, 1.0) as f32;
    let parts = [(1.0 - into, frames[first]), (into, frames[second])];
    let energy = pool(parts.map(|(w, f)| (w, f.moment))).energy;
    let mut bands = [0.0f32; 3];
    for (w, f) in parts {
        for (b, share) in bands.iter_mut().zip(f.bands) {
            *b += w * f.moment.energy * share;
        }
    }
    let total: f32 = bands.iter().sum();
    if total > 0.0 {
        bands = bands.map(|b| b / total);
    }
    (energy, bands)
}

#[derive(Debug, Clone, Copy, Default)]
pub struct WaveformBuilder {
    options: WaveformOptions,
}

impl WaveformBuilder {
    pub fn new(options: WaveformOptions) -> Self {
        Self { options }
    }

    /// Frames needed for a point at `centre`, given the clip's final frame index.
    fn required_frames(centre: f64, frame_size: usize, hop: usize, last: usize) -> usize {
        let position = ((centre - frame_size as f64 / 2.0) / hop as f64).max(0.0);
        let first = (position.floor() as usize).min(last);
        (first + 1).min(last) + 1
    }

    /// Computes frames up to `up_to`, checking cancellation and reporting progress as they go.
    fn extend_frames(
        &self,
        clip: &AudioClip,
        analyzer: &mut FrameAnalyzer,
        frames: &mut Vec<Frame>,
        up_to: usize,
        context: &dyn AnalysisContext,
    ) -> Option<()> {
        let total = analyzer.num_frames(clip.samples.len());
        while frames.len() < up_to && frames.len() < total {
            let index = frames.len();
            if index.is_multiple_of(REPORT_EVERY) && context.is_cancelled() {
                return None;
            }
            let moment = analyzer.frame(&clip.samples, index);
            let bands = analyzer.frame_bands(&clip.samples, index);
            frames.push(Frame { moment, bands });
        }
        Some(())
    }

    /// Builds the waveform, publishing bounded prefixes through `context` as points are computed.
    /// `None` when cancelled; invalid (empty) data for an empty clip.
    pub fn build(&self, clip: &AudioClip, context: &dyn AnalysisContext) -> Option<WaveformData> {
        let total = clip.samples.len();
        let block = self.options.samples_per_point.max(1);
        let point_count = total.div_ceil(block);
        let publish_every = point_count.div_ceil(MAX_PARTIALS).max(1);
        let (order, hop) = (self.options.fft_order, self.options.hop);
        let mut analyzer = FrameAnalyzer::new(order, hop, clip.sample_rate);
        let frame_count = analyzer.num_frames(total);
        let last_frame = frame_count.saturating_sub(1);
        let mut frames = Vec::with_capacity(frame_count);
        let mut base = WaveformLevel {
            samples_per_point: block,
            points: Vec::with_capacity(point_count),
        };
        let mut revision = 0u64;
        for (index, chunk) in clip.samples.chunks(block).enumerate() {
            if index.is_multiple_of(1024) && context.is_cancelled() {
                return None;
            }
            let centre = (index * block) as f64 + chunk.len() as f64 / 2.0;
            if frame_count > 0 {
                let needed = Self::required_frames(
                    centre,
                    analyzer.frame_size(),
                    analyzer.hop(),
                    last_frame,
                );
                self.extend_frames(clip, &mut analyzer, &mut frames, needed, context)?;
            }
            let (energy, shares) = if frame_count == 0 {
                (0.0, [0.0; 3])
            } else {
                blend_frames(
                    &frames,
                    last_frame,
                    centre,
                    analyzer.frame_size(),
                    analyzer.hop(),
                )
            };
            let (min, max) = peak_range(chunk);
            let peak = min.abs().max(max.abs()).min(1.0);
            let [low, mid, high] = shares.map(|share| peak * share.sqrt());
            base.points.push(WaveformPoint {
                min,
                max,
                loudness: energy.max(0.0).sqrt().min(1.0),
                low,
                mid,
                high,
            });
            let done = index + 1;
            if done.is_multiple_of(publish_every) || done == point_count {
                let progress = self.progress(frames.len(), frame_count, done, point_count);
                if context.is_cancelled() {
                    return None;
                }
                if context.wants_waveform() {
                    revision += 1;
                    let snapshot = WaveformData::new_partial(
                        clip.sample_rate,
                        total as i64,
                        WaveformLevel {
                            samples_per_point: block,
                            points: base.points.clone(),
                        },
                        point_count,
                    );
                    context.publish_waveform(PartialWaveform {
                        version: PARTIAL_WAVEFORM_VERSION,
                        attempt: 0,
                        revision,
                        progress,
                        data: Arc::new(snapshot),
                    });
                }
                context.set_progress(progress);
            } else if done.is_multiple_of(PROGRESS_EVERY_POINTS) {
                context.set_progress(self.progress(frames.len(), frame_count, done, point_count));
            }
        }
        context.set_progress(1.0);
        Some(WaveformData::new(clip.sample_rate, total as i64, base))
    }

    fn progress(
        &self,
        frames: usize,
        frame_count: usize,
        points: usize,
        point_count: usize,
    ) -> f32 {
        let fft = if frame_count == 0 {
            1.0
        } else {
            frames as f32 / frame_count as f32
        };
        let assembled = if point_count == 0 {
            1.0
        } else {
            points as f32 / point_count as f32
        };
        (FFT_PROGRESS * fft + (1.0 - FFT_PROGRESS) * assembled).clamp(0.0, 1.0)
    }
}

/// [`Analyzer`] wrapper for the job service (id "waveform").
#[derive(Debug, Clone, Copy, Default)]
pub struct WaveformAnalyzer {
    builder: WaveformBuilder,
}

impl Analyzer for WaveformAnalyzer {
    fn id(&self) -> &str {
        "waveform"
    }

    /// 3: band peak points (format 3); version 2 and 1 entries read as missing (the library still
    /// draws them until this runs).
    fn version(&self) -> i32 {
        3
    }

    fn analyze(&self, clip: &AudioClip, context: &dyn AnalysisContext) -> Option<String> {
        let data = self.builder.build(clip, context)?;
        if context.is_cancelled() {
            return None;
        }
        Some(data.to_json())
    }
}

#[cfg(test)]
mod legacy_reference;
#[cfg(test)]
mod tests;
