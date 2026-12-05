//! One separated segment, from the model's rate and layout to the window's: drums, bass and vocals
//! at the file's rate. The model's own "other" is dropped; the reader computes it as the residual
//! of the mix it decodes, so the buses always sum to the file.
//!
//! A segment at another rate is resampled on its own, as if it were the whole signal with silence
//! around it: the span machinery of [`StreamResampler`] gives exactly the file frames the segment
//! covers on the window's grid. Buffers are reused from segment to segment.

use crate::resample::StreamResampler;
use crate::segment::SegmentStems;
use crate::separator::{StemError, StemKind};
use om_engine::deck::{SegmentWriter, WINDOW_FRAME_FLOATS};

/// The window's buses, in its frame layout.
const BUSES: [StemKind; 3] = [StemKind::Drums, StemKind::Bass, StemKind::Vocals];
/// Frames handed to the window per write.
const WRITE_CHUNK: usize = 4096;

/// Where one segment sits, in model frames and in file frames.
#[derive(Debug, Clone, Copy)]
pub(super) struct Placement {
    /// First model frame of the segment.
    pub model_start: u64,
    /// File frames `[from, to)` it covers on the window's grid, clipped to the track.
    pub file_from: u64,
    pub file_to: u64,
}

/// Bus planes at the file's rate (`bus * 2 + channel`) and the buffers that fill them.
#[derive(Default)]
pub(super) struct SegmentOut {
    planes: [Vec<f32>; WINDOW_FRAME_FLOATS],
    input: Vec<f32>,
    frames: Vec<[f32; WINDOW_FRAME_FLOATS]>,
}

impl SegmentOut {
    /// Fills the bus planes from a segment's stems. `resampler` (model to file rate) is `None`
    /// when the rates match.
    pub fn prepare(
        &mut self,
        stems: &SegmentStems<'_>,
        resampler: Option<&mut StreamResampler>,
        at: Placement,
    ) {
        let want = at.file_to.saturating_sub(at.file_from) as usize;
        let sources = BUSES
            .iter()
            .flat_map(|&kind| [stems.channel(kind, 0), stems.channel(kind, 1)]);
        match resampler {
            None => {
                for (plane, src) in self.planes.iter_mut().zip(sources) {
                    plane.clear();
                    plane.extend_from_slice(&src[..want.min(src.len())]);
                }
            }
            Some(r) => {
                for (plane, src) in self.planes.iter_mut().zip(sources) {
                    resample_alone(r, src, at, &mut self.input, plane);
                }
            }
        }
    }

    /// Writes the planes into a claimed window slot from its first frame.
    pub fn write(&mut self, writer: &mut SegmentWriter<'_>) {
        let len = self.planes[0].len().min(writer.frames());
        self.frames.resize(WRITE_CHUNK, [0.0; WINDOW_FRAME_FLOATS]);
        let mut offset = 0;
        while offset < len {
            let n = (len - offset).min(WRITE_CHUNK);
            for (i, frame) in self.frames[..n].iter_mut().enumerate() {
                for (value, plane) in frame.iter_mut().zip(&self.planes) {
                    *value = plane[offset + i];
                }
            }
            writer.write_frames(offset, &self.frames[..n]);
            offset += n;
        }
    }
}

/// Resamples one segment channel, silent outside the segment, to the file frames it covers.
fn resample_alone(
    r: &mut StreamResampler,
    src: &[f32],
    at: Placement,
    input: &mut Vec<f32>,
    out: &mut Vec<f32>,
) {
    let end = at.model_start + src.len() as u64;
    let span = r.span(end, at.file_from, at.file_to);
    let clip = |m: u64| m.clamp(span.in_from, span.in_to);
    let (lo, hi) = (clip(at.model_start), clip(end));
    input.clear();
    input.resize((lo - span.in_from) as usize, 0.0);
    input.extend_from_slice(&src[(lo - at.model_start) as usize..(hi - at.model_start) as usize]);
    input.resize((span.in_to - span.in_from) as usize, 0.0);
    out.clear();
    r.resample_span(&span, input, out);
}

/// A model-to-file resampler, or `None` when the rates match.
pub(super) fn resampler_for(
    model_rate: u32,
    file_rate: u32,
) -> Result<Option<StreamResampler>, StemError> {
    if model_rate == file_rate {
        return Ok(None);
    }
    StreamResampler::new(f64::from(model_rate), f64::from(file_rate)).map(Some)
}
