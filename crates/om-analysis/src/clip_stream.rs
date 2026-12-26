//! Block-by-block mono audio, so a long file is never held whole in memory.

use crate::AudioClip;
use om_engine::deck::SourceReader;
use std::borrow::Cow;
use std::path::Path;

/// Frames per block: the most decoded audio a stream holds at once.
pub const STREAM_BLOCK_FRAMES: usize = 1 << 16;

/// The stream ended well before the length its header claimed, or had no audio at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the audio is damaged or truncated")]
pub struct TruncatedClip;

/// Sequential mono audio at one sample rate.
pub trait ClipStream {
    fn sample_rate(&self) -> f64;
    /// Frames the source claims to hold. For progress only: the blocks are authoritative.
    fn expected_frames(&self) -> usize;
    /// The next non-empty block of at most [`STREAM_BLOCK_FRAMES`], or `None` at the end.
    fn next_block(&mut self) -> Result<Option<&[f32]>, TruncatedClip>;
}

/// A stream over audio already in memory.
pub(crate) struct BufferStream<'a> {
    samples: Cow<'a, [f32]>,
    sample_rate: f64,
    position: usize,
}

impl<'a> BufferStream<'a> {
    pub(crate) fn borrowed(clip: &'a AudioClip) -> Self {
        Self {
            samples: Cow::Borrowed(&clip.samples),
            sample_rate: clip.sample_rate,
            position: 0,
        }
    }

    pub(crate) fn owned(clip: AudioClip) -> Self {
        Self {
            samples: Cow::Owned(clip.samples),
            sample_rate: clip.sample_rate,
            position: 0,
        }
    }
}

impl ClipStream for BufferStream<'_> {
    fn sample_rate(&self) -> f64 {
        self.sample_rate
    }

    fn expected_frames(&self) -> usize {
        self.samples.len()
    }

    fn next_block(&mut self) -> Result<Option<&[f32]>, TruncatedClip> {
        let start = self.position;
        let end = start
            .saturating_add(STREAM_BLOCK_FRAMES)
            .min(self.samples.len());
        self.position = end;
        Ok((end > start).then(|| &self.samples[start..end]))
    }
}

/// A file decoded on demand with the deck's reader, averaged to mono and capped in length.
pub(crate) struct FileStream {
    reader: SourceReader,
    sample_rate: f64,
    total: usize,
    decoded: usize,
    ended: bool,
    stereo: Vec<[f32; 2]>,
    mono: Vec<f32>,
}

impl FileStream {
    /// `None` when the file does not open as audio or claims no frames. `max_frames` maps the
    /// file's rate to the longest prefix to read.
    pub(crate) fn open(path: &Path, max_frames: impl Fn(f64) -> Option<usize>) -> Option<Self> {
        let reader = SourceReader::open(path).ok()?;
        let info = reader.info();
        let claimed = usize::try_from(info.length_frames)
            .ok()
            .filter(|&n| n > 0)?;
        Some(Self {
            total: claimed.min(max_frames(info.sample_rate)?),
            sample_rate: info.sample_rate,
            reader,
            decoded: 0,
            ended: false,
            stereo: vec![[0.0; 2]; STREAM_BLOCK_FRAMES],
            mono: Vec::with_capacity(STREAM_BLOCK_FRAMES),
        })
    }

    /// A header that overstates the length is tolerated only for a sliver (1 % or one second);
    /// anything more means the file is damaged or lying.
    fn finish(&self) -> Result<(), TruncatedClip> {
        let tolerance = (self.total / 100).max(self.sample_rate as usize);
        if self.total - self.decoded > tolerance || self.decoded == 0 {
            return Err(TruncatedClip);
        }
        Ok(())
    }
}

impl ClipStream for FileStream {
    fn sample_rate(&self) -> f64 {
        self.sample_rate
    }

    fn expected_frames(&self) -> usize {
        self.total
    }

    fn next_block(&mut self) -> Result<Option<&[f32]>, TruncatedClip> {
        let frames = STREAM_BLOCK_FRAMES.min(self.total - self.decoded);
        let mut got = 0;
        if frames > 0 && !self.ended {
            got = self
                .reader
                .read_stereo(self.decoded as i64, &mut self.stereo[..frames]);
            // Only frames the decoder produced count: silence past the end never enters.
            self.ended = got < frames;
            self.decoded += got;
        }
        if got == 0 {
            self.finish()?;
            return Ok(None);
        }
        self.mono.clear();
        self.mono
            .extend(self.stereo[..got].iter().map(|f| (f[0] + f[1]) * 0.5));
        Ok(Some(&self.mono))
    }
}
