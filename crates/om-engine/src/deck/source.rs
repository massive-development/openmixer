//! File access for decks: probe and open a track with symphonia, and read stereo frames at any
//! source position. Runs on the decoder thread (and on the control thread at load time), never on
//! the audio thread.

use std::fs::File;
use std::path::Path;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{
    Decoder, DecoderOptions, CODEC_TYPE_MP1, CODEC_TYPE_MP2, CODEC_TYPE_MP3,
};
use symphonia::core::errors::Error as SymError;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo};
use symphonia::core::io::{MediaSourceStream, ReadOnlySource};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use symphonia::core::units::{Time, TimeBase};

/// Why a file could not become a deck source.
#[derive(Debug, thiserror::Error)]
pub enum SourceError {
    #[error("cannot open {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("unsupported or unreadable audio: {0}")]
    Unsupported(String),
    #[cfg(feature = "ffmpeg")]
    #[error(transparent)]
    Ffmpeg(#[from] crate::decode_ffmpeg::DecodeError),
}

/// Describes a probed file. `length_frames` is exact: when the container does not state it, the
/// file is decoded once up front to count frames.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrackInfo {
    pub sample_rate: f64,
    pub length_frames: i64,
    pub channels: usize,
}

/// Stereo source frames read from a file: decoded on demand by symphonia, or (with the `ffmpeg`
/// feature, for formats symphonia rejects) decoded once by ffmpeg and held in memory.
pub enum SourceReader {
    Stream(Box<StreamReader>),
    #[cfg(feature = "ffmpeg")]
    Memory(MemoryReader),
}

/// Rate ffmpeg decodes to; the deck resamples from the source rate, so any fixed rate works.
#[cfg(feature = "ffmpeg")]
const FFMPEG_RATE: u32 = 48_000;
/// Most ffmpeg PCM a deck holds (about 11 minutes of stereo `f32` at [`FFMPEG_RATE`]).
#[cfg(feature = "ffmpeg")]
const FFMPEG_MAX_BYTES: usize = 256 * 1024 * 1024;

impl SourceReader {
    /// Probes `path` and prepares a reader positioned at frame 0. A format symphonia rejects goes
    /// to ffmpeg when the feature is on and ffmpeg is installed; otherwise symphonia's error stays.
    pub fn open(path: &Path) -> Result<Self, SourceError> {
        match StreamReader::open(path) {
            Ok(r) => Ok(Self::Stream(Box::new(r))),
            #[cfg(feature = "ffmpeg")]
            Err(SourceError::Unsupported(why)) => MemoryReader::open(path, why).map(Self::Memory),
            Err(e) => Err(e),
        }
    }

    pub fn info(&self) -> TrackInfo {
        match self {
            Self::Stream(r) => r.info(),
            #[cfg(feature = "ffmpeg")]
            Self::Memory(r) => r.info(),
        }
    }

    /// True once a packet failed to read or decode (as opposed to the stream simply ending).
    pub fn damaged(&self) -> bool {
        match self {
            Self::Stream(r) => r.damaged(),
            #[cfg(feature = "ffmpeg")]
            Self::Memory(_) => false,
        }
    }

    /// True once after reading stopped for another reason than the end of the file.
    pub fn take_read_error(&mut self) -> bool {
        match self {
            Self::Stream(r) => std::mem::take(&mut r.read_error),
            #[cfg(feature = "ffmpeg")]
            Self::Memory(_) => false,
        }
    }

    /// Fills `dst` with stereo frames from source frame `from`; see [`StreamReader::read_stereo`].
    pub fn read_stereo(&mut self, from: i64, dst: &mut [[f32; 2]]) -> usize {
        match self {
            Self::Stream(r) => r.read_stereo(from, dst),
            #[cfg(feature = "ffmpeg")]
            Self::Memory(r) => r.read_stereo(from, dst),
        }
    }
}

/// Whole file decoded by ffmpeg into stereo frames.
#[cfg(feature = "ffmpeg")]
pub struct MemoryReader {
    frames: Vec<[f32; 2]>,
}

#[cfg(feature = "ffmpeg")]
impl MemoryReader {
    /// `why` is symphonia's error, returned when no ffmpeg is installed.
    fn open(path: &Path, why: String) -> Result<Self, SourceError> {
        use crate::decode_ffmpeg::{decode_with_ffmpeg_capped, DecodeError};
        match decode_with_ffmpeg_capped(path, FFMPEG_RATE, FFMPEG_MAX_BYTES) {
            Ok(audio) => Ok(Self {
                frames: audio
                    .samples
                    .chunks_exact(2)
                    .map(|f| [finite(f[0]), finite(f[1])])
                    .collect(),
            }),
            Err(DecodeError::FfmpegMissing) => Err(SourceError::Unsupported(why)),
            Err(e) => Err(e.into()),
        }
    }

    fn info(&self) -> TrackInfo {
        TrackInfo {
            sample_rate: f64::from(FFMPEG_RATE),
            length_frames: self.frames.len() as i64,
            channels: 2,
        }
    }

    fn read_stereo(&mut self, from: i64, dst: &mut [[f32; 2]]) -> usize {
        let start = usize::try_from(from.max(0))
            .unwrap_or(usize::MAX)
            .min(self.frames.len());
        let n = dst.len().min(self.frames.len() - start);
        dst[..n].copy_from_slice(&self.frames[start..start + n]);
        dst[n..].fill([0.0, 0.0]);
        n
    }
}

/// Float files can hold NaN or infinity, which would stay in a filter's memory for good.
fn finite(sample: f32) -> f32 {
    if sample.is_finite() {
        sample
    } else {
        0.0
    }
}

/// Channel count of the first packet of `track_id` that decodes, or 0 when none does. Leaves the
/// stream partly read, so the caller seeks before reading.
fn first_packet_channels(
    format: &mut dyn FormatReader,
    decoder: &mut dyn Decoder,
    track_id: u32,
) -> usize {
    while let Ok(packet) = format.next_packet() {
        if packet.track_id() != track_id {
            continue;
        }
        match decoder.decode(&packet) {
            Ok(decoded) => return decoded.spec().channels.count(),
            Err(SymError::DecodeError(_)) => {}
            Err(_) => break,
        }
    }
    0
}

/// Running out of file is how a stream ends; any other I/O error is a failure to read it.
fn is_end_of_file(error: &SymError) -> bool {
    matches!(error, SymError::IoError(e) if e.kind() == std::io::ErrorKind::UnexpectedEof)
}

fn probe(stream: MediaSourceStream, hint: &Hint) -> Result<Box<dyn FormatReader>, SourceError> {
    symphonia::default::get_probe()
        .format(
            hint,
            stream,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map(|probed| probed.format)
        .map_err(|e| SourceError::Unsupported(e.to_string()))
}

/// Whether an MPEG audio file states its length in a Xing or VBRI header. Without one symphonia
/// guesses it from the first frames' bitrate; it only does so for a seekable stream, so a probe
/// that cannot seek tells the two apart.
fn states_its_length(path: &Path, hint: &Hint) -> bool {
    let Ok(file) = File::open(path) else {
        return false;
    };
    let source = MediaSourceStream::new(Box::new(ReadOnlySource::new(file)), Default::default());
    probe(source, hint).is_ok_and(|format| {
        format
            .default_track()
            .is_some_and(|t| t.codec_params.n_frames.is_some())
    })
}

/// Symphonia-backed reader.
pub struct StreamReader {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn Decoder>,
    track_id: u32,
    time_base: Option<TimeBase>,
    info: TrackInfo,
    /// Source frame index of the next frame the decoder will produce.
    pos: i64,
    /// Interleaved samples of the current packet and the frame cursor into them.
    samples: Option<SampleBuffer<f32>>,
    buffered_frames: usize,
    cursor: usize,
    /// Set when the stream ended or failed; reads past this point return silence.
    exhausted: bool,
    /// Sticky: a packet failed to read or decode, or the channel layout changed. Reads past such a
    /// point are silence, so a caller that needs every frame must check this.
    damaged: bool,
    /// Reading stopped for another reason than the end of the file; taken by the deck.
    read_error: bool,
}

impl StreamReader {
    /// Probes `path` and prepares a reader positioned at frame 0.
    fn open(path: &Path) -> Result<Self, SourceError> {
        let file = File::open(path).map_err(|source| SourceError::Io {
            path: path.display().to_string(),
            source,
        })?;
        let mut hint = Hint::new();
        if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
            hint.with_extension(ext);
        }
        let stream = MediaSourceStream::new(Box::new(file), Default::default());
        let mut reader = Self::new(probe(stream, &hint)?)?;
        let mpeg = [CODEC_TYPE_MP1, CODEC_TYPE_MP2, CODEC_TYPE_MP3];
        let codec = reader.decoder.codec_params().codec;
        if mpeg.contains(&codec) && !states_its_length(path, &hint) {
            reader.info.length_frames = reader.count_packet_frames();
            reader.rewind();
        }
        Ok(reader)
    }

    /// Takes over a probed container: picks its audio track and finds out how long it is.
    fn new(mut format: Box<dyn FormatReader>) -> Result<Self, SourceError> {
        let track = format
            .tracks()
            .iter()
            .find(|t| t.codec_params.codec != symphonia::core::codecs::CODEC_TYPE_NULL)
            .ok_or_else(|| SourceError::Unsupported("no decodable audio track".into()))?;
        let track_id = track.id;
        let params = track.codec_params.clone();
        let sample_rate = params
            .sample_rate
            .ok_or_else(|| SourceError::Unsupported("unknown sample rate".into()))?;
        let mut decoder = symphonia::default::get_codecs()
            .make(&params, &DecoderOptions::default())
            .map_err(|e| SourceError::Unsupported(e.to_string()))?;
        // MP4 states no channel count for AAC or ALAC: only a decoded packet tells.
        let channels = match params.channels.map_or(0, |c| c.count()) {
            0 => first_packet_channels(format.as_mut(), decoder.as_mut(), track_id),
            stated => stated,
        };
        if channels == 0 {
            return Err(SourceError::Unsupported("no channels".into()));
        }
        let time_base = params.time_base;
        let mut reader = Self {
            format,
            decoder,
            track_id,
            time_base,
            info: TrackInfo {
                sample_rate: f64::from(sample_rate),
                length_frames: 0,
                channels,
            },
            pos: 0,
            samples: None,
            buffered_frames: 0,
            cursor: 0,
            exhausted: false,
            damaged: false,
            read_error: false,
        };
        reader.info.length_frames = match params.n_frames {
            Some(n) => i64::try_from(n).unwrap_or(i64::MAX),
            None => reader.count_frames(),
        };
        reader.rewind();
        // A fault met while counting is met again, and reported, when playback gets there.
        reader.read_error = false;
        Ok(reader)
    }

    fn info(&self) -> TrackInfo {
        self.info
    }

    /// True once a packet failed to read or decode (as opposed to the stream simply ending). A
    /// plain end of file does not set it.
    fn damaged(&self) -> bool {
        self.damaged
    }

    /// Fills `dst` with stereo frames starting at source frame `from`. Mono files are duplicated
    /// to both sides; files with more than two channels contribute their first two. Frames past
    /// the end (or that fail to decode) are silence. Returns how many frames came from the decoder;
    /// the rest of `dst` is silence and must not be mistaken for audio.
    fn read_stereo(&mut self, from: i64, dst: &mut [[f32; 2]]) -> usize {
        let from = from.max(0);
        if from != self.pos {
            self.seek_to(from);
        }
        let mut written = 0;
        while written < dst.len() {
            if self.cursor >= self.buffered_frames && !self.next_packet() {
                break;
            }
            let take = (dst.len() - written).min(self.buffered_frames - self.cursor);
            let ch = self.info.channels;
            let Some(buffer) = self.samples.as_ref() else {
                break;
            };
            let src = &buffer.samples()[self.cursor * ch..(self.cursor + take) * ch];
            for (out, frame) in dst[written..written + take]
                .iter_mut()
                .zip(src.chunks_exact(ch))
            {
                let right = if ch > 1 { frame[1] } else { frame[0] };
                *out = [finite(frame[0]), finite(right)];
            }
            self.cursor += take;
            written += take;
            self.pos += take as i64;
        }
        for out in &mut dst[written..] {
            *out = [0.0, 0.0];
        }
        written
    }

    /// Repositions the decoder so the next frame produced is `frame`.
    fn seek_to(&mut self, frame: i64) {
        let sr = self.info.sample_rate;
        let to = match self.time_base {
            Some(tb) => {
                let ts = tb.calc_timestamp(Time::from(frame as f64 / sr));
                SeekTo::TimeStamp {
                    ts,
                    track_id: self.track_id,
                }
            }
            None => SeekTo::TimeStamp {
                ts: frame as u64,
                track_id: self.track_id,
            },
        };
        self.decoder.reset();
        self.buffered_frames = 0;
        self.cursor = 0;
        self.exhausted = false;
        match self.format.seek(SeekMode::Accurate, to) {
            Ok(seeked) => {
                self.pos = match self.time_base {
                    Some(tb) => {
                        let t = tb.calc_time(seeked.actual_ts);
                        ((t.seconds as f64 + t.frac) * sr).round() as i64
                    }
                    None => seeked.actual_ts as i64,
                };
            }
            Err(error) => {
                if matches!(error, SymError::IoError(_)) && !is_end_of_file(&error) {
                    self.fail(&error);
                }
                self.exhausted = true;
                self.pos = frame;
                return;
            }
        }
        // Accurate seeks land on a packet boundary at or before the target: discard the rest.
        while self.pos < frame {
            if self.cursor >= self.buffered_frames && !self.next_packet() {
                break;
            }
            let skip = ((frame - self.pos) as usize).min(self.buffered_frames - self.cursor);
            self.cursor += skip;
            self.pos += skip as i64;
        }
    }

    /// Decodes packets until one yields frames. Returns false at end of stream.
    fn next_packet(&mut self) -> bool {
        if self.exhausted {
            return false;
        }
        loop {
            let packet = match self.format.next_packet() {
                Ok(p) => p,
                Err(e) if is_end_of_file(&e) => {
                    self.exhausted = true;
                    return false;
                }
                Err(e) => return self.fail(&e),
            };
            if packet.track_id() != self.track_id {
                continue;
            }
            match self.decoder.decode(&packet) {
                Ok(decoded) => {
                    let channels = decoded.spec().channels.count();
                    if channels != self.info.channels {
                        // Channel layout changed mid-stream: treat as end of usable audio.
                        self.damaged = true;
                        self.exhausted = true;
                        return false;
                    }
                    let needed = decoded.frames() * channels;
                    if self.samples.as_ref().is_none_or(|b| b.capacity() < needed) {
                        self.samples = Some(SampleBuffer::new(
                            decoded.capacity() as u64,
                            *decoded.spec(),
                        ));
                    }
                    let Some(buffer) = self.samples.as_mut() else {
                        return false;
                    };
                    buffer.copy_interleaved_ref(decoded);
                    self.buffered_frames = buffer.len() / channels;
                    self.cursor = 0;
                    if self.buffered_frames > 0 {
                        return true;
                    }
                }
                Err(SymError::DecodeError(msg)) => {
                    tracing::debug!(error = msg, "deck source: skipped undecodable packet");
                    self.damaged = true;
                }
                Err(e) => return self.fail(&e),
            }
        }
    }

    /// Ends the stream on an error that is not its end. Returns false for `next_packet`.
    fn fail(&mut self, error: &SymError) -> bool {
        tracing::warn!(%error, "deck source: reading failed");
        self.damaged = true;
        self.read_error = true;
        self.exhausted = true;
        false
    }

    /// Resets the reader to frame 0 and clears any buffered packet.
    fn rewind(&mut self) {
        self.seek_to(0);
    }

    /// Counts frames from the packet headers alone, without decoding. Each packet of MPEG audio
    /// states its own duration, so this is exact where a bitrate estimate is not.
    fn count_packet_frames(&mut self) -> i64 {
        self.rewind();
        let mut total = 0_u64;
        while let Ok(packet) = self.format.next_packet() {
            if packet.track_id() == self.track_id {
                total += packet.dur();
            }
        }
        i64::try_from(total).unwrap_or(i64::MAX)
    }

    /// Counts frames by decoding the whole stream. Used only when the container has no frame count.
    fn count_frames(&mut self) -> i64 {
        self.rewind();
        let mut total = 0_i64;
        while self.next_packet() {
            total += self.buffered_frames as i64;
            self.cursor = self.buffered_frames;
        }
        total
    }
}

#[cfg(test)]
pub(super) mod test_source {
    use super::*;
    use std::io::{Cursor, Read, Seek, SeekFrom};
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
    use std::sync::Arc;
    use symphonia::core::io::MediaSource;

    /// A file in memory whose reads past `good` bytes fail once `broken` is set.
    pub struct Failing {
        pub data: Cursor<Vec<u8>>,
        pub good: u64,
        pub broken: Arc<AtomicBool>,
    }

    impl Read for Failing {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.broken.load(Relaxed) && self.data.position() >= self.good {
                return Err(std::io::Error::other("the drive went away"));
            }
            self.data.read(buf)
        }
    }

    impl Seek for Failing {
        fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
            self.data.seek(pos)
        }
    }

    impl MediaSource for Failing {
        fn is_seekable(&self) -> bool {
            true
        }

        fn byte_len(&self) -> Option<u64> {
            Some(self.data.get_ref().len() as u64)
        }
    }

    /// A reader over the WAV bytes `data` that fails past `good` bytes once `broken` is set.
    pub fn failing_reader(data: Vec<u8>, good: u64, broken: Arc<AtomicBool>) -> SourceReader {
        let source = Failing {
            data: Cursor::new(data),
            good,
            broken,
        };
        let stream = MediaSourceStream::new(Box::new(source), Default::default());
        let format = probe(stream, &Hint::new()).expect("probes");
        SourceReader::Stream(Box::new(StreamReader::new(format).expect("opens")))
    }
}

#[cfg(test)]
mod tests {
    use super::test_source::failing_reader;
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
    use std::sync::Arc;

    fn wav() -> Vec<u8> {
        let fixture = om_testing::fs::TempDir::new("om_engine");
        let path = fixture.file("a.wav");
        om_testing::wav::write_float_wav(&path, 2, 44_100, &vec![0.5; 400_000]);
        std::fs::read(path).expect("fixture reads")
    }

    #[test]
    fn a_read_error_is_told_apart_from_the_end_of_the_file() {
        let data = wav();
        let broken = Arc::new(AtomicBool::new(false));
        let mut reader = failing_reader(data.clone(), 800_000, Arc::clone(&broken));
        let mut dst = vec![[0.0; 2]; 250_000];
        assert_eq!(reader.read_stereo(0, &mut dst), 200_000);
        assert!(!reader.take_read_error(), "the end is not an error");

        broken.store(true, Relaxed);
        let read = reader.read_stereo(0, &mut dst);
        assert!(read > 0 && read < 200_000, "{read}");
        assert!(reader.take_read_error());
        assert!(reader.damaged());
        assert!(!reader.take_read_error(), "reported once");
    }
}
