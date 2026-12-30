//! Where a job's audio comes from. The content hash keys the cache, so it must depend only on the
//! audio bytes (renaming or moving a file keeps its results).
//! Called on a worker thread.

use crate::clip_stream::{BufferStream, FileStream};
use crate::{AnalysisContext, AudioClip, ClipStream};
use om_engine::deck::SourceReader;
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

/// Size unit of the hashing buffer.
const READ_BLOCK: usize = 1 << 16;
/// Longest clip analysed. Longer files are analysed from their first four hours.
const MAX_LOAD_SECONDS: f64 = 4.0 * 3600.0;
/// A clip at least this long is decoded one job at a time, so two long tracks never hold two
/// decoded copies in memory together.
pub(crate) const LONG_CLIP_SECONDS: f64 = 30.0 * 60.0;
static LONG_CLIP_GATE: OnceLock<Mutex<()>> = OnceLock::new();

/// Serialises very long decodes across jobs. `duration_seconds` is the source's decoded length;
/// `None` and short clips are not gated. The returned guard is held for the whole job.
pub(crate) fn serialize_long_clip(
    duration_seconds: Option<f64>,
) -> Option<MutexGuard<'static, ()>> {
    duration_seconds.filter(|s| s.is_finite() && *s >= LONG_CLIP_SECONDS)?;
    let gate = LONG_CLIP_GATE.get_or_init(|| Mutex::new(()));
    Some(gate.lock().unwrap_or_else(PoisonError::into_inner))
}
/// Memory reserved up front. The buffer grows past this as the audio is decoded, so a bogus
/// length in a container header cannot make the reservation itself huge. All growth goes through
/// `try_reserve`, so an unusable allocation fails the decode instead of aborting.
const RESERVE_SECONDS: f64 = 600.0;
/// Accepted sample-rate range for a stem probe.
const MIN_RATE: f64 = 1_000.0;
const MAX_RATE: f64 = 768_000.0;

pub trait ClipSource: Send {
    /// Hex SHA-256 of the audio; `None` when the source is unreadable.
    fn content_hash(&mut self) -> Option<String>;
    /// Decodes the whole clip as mono. `None` when it cannot be decoded.
    fn load(&mut self, context: &dyn AnalysisContext) -> Option<AudioClip>;
    /// Identity of the separated vocal stem on hand, if it is present and probeable. This is a
    /// cheap check: the stem is decoded only when an analyser asks for it and a cache miss or
    /// stale result remains. The identity is recorded in the analyser payload so a newer stem can
    /// invalidate an old result and a failed stem does not retry forever.
    fn vocal_stem_id(&mut self) -> Option<String> {
        None
    }
    /// Decoded length in seconds, when known cheaply (used to serialise very long decodes).
    fn duration_seconds(&mut self) -> Option<f64> {
        None
    }
    /// Decodes the separated vocal stem aligned to the mix, if the source has one. `None` leaves
    /// the analyser on its full-mix path.
    fn load_vocal_stem(&mut self, _context: &dyn AnalysisContext) -> Option<AudioClip> {
        None
    }
    /// The mix block by block, for analysers that stream. The default decodes it whole with
    /// [`Self::load`]; file-backed sources override it to stay bounded.
    fn open_mix_stream(&mut self, context: &dyn AnalysisContext) -> Option<Box<dyn ClipStream>> {
        let clip = self.load(context)?;
        Some(Box::new(BufferStream::owned(clip)))
    }
    /// The vocal stem block by block: the streaming form of [`Self::load_vocal_stem`].
    fn open_vocal_stem_stream(
        &mut self,
        context: &dyn AnalysisContext,
    ) -> Option<Box<dyn ClipStream>> {
        let clip = self.load_vocal_stem(context)?;
        Some(Box::new(BufferStream::owned(clip)))
    }
    fn describe(&self) -> String;
}

/// A vocal stem file and the stable identity recorded in analysis results.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VocalStemFile {
    pub path: PathBuf,
    pub id: String,
}

impl VocalStemFile {
    pub fn new(path: impl Into<PathBuf>, id: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            id: id.into(),
        }
    }
}

/// Any format symphonia can decode (the same probe and decoder the deck uses). Channels are
/// averaged to mono at the file's own rate. Files with more than two channels contribute their
/// first two (the deck's stereo reader), so surround mixes are analysed from the front pair.
/// An optional vocal stem is decoded on demand by [`ClipSource::load_vocal_stem`]; it never
/// changes the content hash, which always describes the main file.
///
/// Memory: [`ClipSource::load`] holds a mono `f32` clip capped at four hours (about 2.54 GB at
/// 44.1 kHz); growth uses `try_reserve`, so a decode that cannot fit returns `None` instead of
/// aborting. The `open_*_stream` methods hold one [`crate::STREAM_BLOCK_FRAMES`] block.
#[derive(Debug, Clone)]
pub struct FileClipSource {
    path: PathBuf,
    vocal_stem: Option<VocalStemFile>,
}

impl FileClipSource {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            vocal_stem: None,
        }
    }

    /// A source whose optional vocal stem is `vocal_stem`. A missing or unreadable file is treated
    /// as no stem; `vocal_stem` carries the path and the stable identity stored in results.
    pub fn with_vocal_stem(path: impl Into<PathBuf>, vocal_stem: Option<VocalStemFile>) -> Self {
        Self {
            path: path.into(),
            vocal_stem,
        }
    }
}

/// Cheap probe: the file opens as audio and is non-empty at a plausible rate.
fn stem_file_readable(path: &Path) -> bool {
    let Ok(reader) = SourceReader::open(path) else {
        return false;
    };
    let info = reader.info();
    info.length_frames > 0
        && info.sample_rate.is_finite()
        && (MIN_RATE..=MAX_RATE).contains(&info.sample_rate)
}

fn cap_frames(sample_rate: f64, seconds: f64) -> Option<usize> {
    if !sample_rate.is_finite() || sample_rate <= 0.0 || !seconds.is_finite() || seconds <= 0.0 {
        return None;
    }
    let frames = sample_rate * seconds;
    if !frames.is_finite() || frames <= 0.0 {
        return None;
    }
    Some(frames.min(usize::MAX as f64) as usize)
}

fn open_capped(path: &Path) -> Option<FileStream> {
    FileStream::open(path, |rate| cap_frames(rate, MAX_LOAD_SECONDS))
}

fn decode_file(path: &Path, context: &dyn AnalysisContext) -> Option<AudioClip> {
    let mut stream = open_capped(path)?;
    let total = stream.expected_frames();
    let rate = stream.sample_rate();
    let reserve = total.min(cap_frames(rate, RESERVE_SECONDS).unwrap_or(0));

    let mut samples: Vec<f32> = Vec::new();
    if samples.try_reserve(reserve).is_err() {
        return None;
    }
    loop {
        if context.is_cancelled() {
            return None;
        }
        let Some(block) = stream.next_block().ok()? else {
            break;
        };
        if samples.try_reserve(block.len()).is_err() {
            return None;
        }
        samples.extend_from_slice(block);
        context.set_progress(samples.len() as f32 / total as f32);
    }
    Some(AudioClip::new(samples, rate))
}

impl ClipSource for FileClipSource {
    fn content_hash(&mut self) -> Option<String> {
        hash_file_content(&self.path)
    }

    fn load(&mut self, context: &dyn AnalysisContext) -> Option<AudioClip> {
        decode_file(&self.path, context)
    }

    fn vocal_stem_id(&mut self) -> Option<String> {
        let stem = self.vocal_stem.as_ref()?;
        stem_file_readable(&stem.path).then(|| stem.id.clone())
    }

    fn duration_seconds(&mut self) -> Option<f64> {
        let reader = SourceReader::open(&self.path).ok()?;
        let info = reader.info();
        (info.sample_rate > 0.0 && info.length_frames > 0)
            .then(|| info.length_frames as f64 / info.sample_rate)
    }

    fn load_vocal_stem(&mut self, context: &dyn AnalysisContext) -> Option<AudioClip> {
        let path = &self.vocal_stem.as_ref()?.path;
        decode_file(path, context)
    }

    fn open_mix_stream(&mut self, _context: &dyn AnalysisContext) -> Option<Box<dyn ClipStream>> {
        Some(Box::new(open_capped(&self.path)?))
    }

    fn open_vocal_stem_stream(
        &mut self,
        _context: &dyn AnalysisContext,
    ) -> Option<Box<dyn ClipStream>> {
        let path = &self.vocal_stem.as_ref()?.path;
        Some(Box::new(open_capped(path)?))
    }

    fn describe(&self) -> String {
        self.path.display().to_string()
    }
}

/// Already-decoded audio (tests, stems, recordings); hashed from the samples and rate.
#[derive(Debug, Clone)]
pub struct MemoryClipSource {
    clip: AudioClip,
    vocal_stem: Option<(AudioClip, String)>,
    label: String,
}

impl MemoryClipSource {
    pub fn new(clip: AudioClip, label: impl Into<String>) -> Self {
        Self {
            clip,
            vocal_stem: None,
            label: label.into(),
        }
    }

    /// Adds a separated vocal stem to this in-memory source, with an identity derived from its
    /// audio contents.
    pub fn with_vocal_stem(mut self, vocal_stem: AudioClip) -> Self {
        let id = format!("memory:{}", hash_clip(&vocal_stem));
        self.vocal_stem = Some((vocal_stem, id));
        self
    }

    /// Adds a separated vocal stem with an explicit identity (for cache invalidation tests).
    pub fn with_vocal_stem_id(mut self, vocal_stem: AudioClip, id: impl Into<String>) -> Self {
        self.vocal_stem = Some((vocal_stem, id.into()));
        self
    }
}

impl ClipSource for MemoryClipSource {
    fn content_hash(&mut self) -> Option<String> {
        Some(hash_clip(&self.clip))
    }

    fn load(&mut self, _context: &dyn AnalysisContext) -> Option<AudioClip> {
        Some(self.clip.clone())
    }

    fn vocal_stem_id(&mut self) -> Option<String> {
        self.vocal_stem.as_ref().map(|(_, id)| id.clone())
    }

    fn duration_seconds(&mut self) -> Option<f64> {
        (self.clip.sample_rate > 0.0)
            .then(|| self.clip.samples.len() as f64 / self.clip.sample_rate)
    }

    fn load_vocal_stem(&mut self, _context: &dyn AnalysisContext) -> Option<AudioClip> {
        self.vocal_stem.as_ref().map(|(clip, _)| clip.clone())
    }

    fn describe(&self) -> String {
        self.label.clone()
    }
}

/// Hex SHA-256 of a file's bytes; `None` when it cannot be opened or read.
pub fn hash_file_content(path: &Path) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; READ_BLOCK * 4];
    loop {
        let read = file.read(&mut buffer).ok()?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Some(hex(&hasher.finalize()))
}

/// Hex SHA-256 of the sample bytes (little-endian `f32`) followed by the sample rate.
pub fn hash_clip(clip: &AudioClip) -> String {
    let mut hasher = Sha256::new();
    for sample in &clip.samples {
        hasher.update(sample.to_le_bytes());
    }
    hasher.update(clip.sample_rate.to_le_bytes());
    hex(&hasher.finalize())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests;
