//! 48 kHz stereo to Ogg Opus, one Ogg page per 20 ms packet. Worker thread only.

use crate::resample::OUTPUT_RATE;
use crate::{BroadcastError, TrackTags};
use opus_pure::{Application, OggOpusWriter, OpusEncoder, OpusHead, MAX_PACKET_BYTES};
use std::io::Write;

const FRAME: usize = OUTPUT_RATE as usize / 50;
const FRAME_SAMPLES: usize = FRAME * 2;

pub(crate) struct OpusStream<W: Write> {
    encoder: OpusEncoder,
    writer: OggOpusWriter<W>,
    pending: Vec<f32>,
    packet: Vec<u8>,
    pre_skip: u64,
    /// Real audio frames received, for the end trim.
    fed: u64,
}

/// A socket failure inside the Ogg writer stays an I/O error, so the worker retries it.
fn failed(e: opus_pure::Error) -> BroadcastError {
    match e {
        opus_pure::Error::Io(e) => BroadcastError::Io(e),
        other => BroadcastError::Encode(other.to_string()),
    }
}

impl<W: Write> OpusStream<W> {
    /// Writes the two header pages straight away. `serial` tells chained streams apart.
    pub fn new(
        sink: W,
        bitrate_kbps: u32,
        source_rate: u32,
        tags: &TrackTags,
        serial: u32,
    ) -> Result<Self, BroadcastError> {
        let mut encoder =
            OpusEncoder::new(OUTPUT_RATE as i32, 2, Application::Audio).map_err(failed)?;
        encoder.bitrate_bps = bitrate_kbps as i32 * 1000;
        let head = OpusHead::for_encoder(&encoder, source_rate);
        let pre_skip = u64::from(head.pre_skip);
        let tags = tags.opus_tags().map_err(failed)?;
        let mut writer = OggOpusWriter::with_serial(sink, head, tags, serial).map_err(failed)?;
        // A page is emitted as soon as the next packet arrives, so listeners are never far behind.
        writer.set_page_target(1);
        let mut stream = Self {
            encoder,
            writer,
            pending: Vec::new(),
            packet: vec![0; MAX_PACKET_BYTES],
            pre_skip,
            fed: 0,
        };
        stream.flush()?;
        Ok(stream)
    }

    pub fn push(&mut self, samples: &[f32]) -> Result<(), BroadcastError> {
        self.fed += (samples.len() / 2) as u64;
        // NaN would poison the encoder's history for the rest of the stream.
        self.pending.extend(samples.iter().map(|s| {
            if s.is_finite() {
                s.clamp(-1.0, 1.0)
            } else {
                0.0
            }
        }));
        let whole = self.pending.len() / FRAME_SAMPLES * FRAME_SAMPLES;
        for start in (0..whole).step_by(FRAME_SAMPLES) {
            let length = self.encode_at(start)?;
            self.writer
                .write_packet(&self.packet[..length])
                .map_err(failed)?;
            self.flush()?;
        }
        self.pending.drain(..whole);
        Ok(())
    }

    /// Flushes the encoder delay, trims the padding (RFC 7845 §4.4) and ends the stream.
    pub fn finish(mut self) -> Result<W, BroadcastError> {
        let end = self.pre_skip + self.fed;
        loop {
            self.pending.resize(FRAME_SAMPLES, 0.0);
            let length = self.encode_at(0)?;
            self.pending.clear();
            let left = end.saturating_sub(self.writer.granule() as u64);
            let duration = left.min(FRAME as u64) as u32;
            self.writer
                .write_packet_with_duration(&self.packet[..length], duration)
                .map_err(failed)?;
            if left <= FRAME as u64 {
                break;
            }
        }
        let mut sink = self.writer.finish().map_err(failed)?;
        sink.flush()?;
        Ok(sink)
    }

    fn encode_at(&mut self, start: usize) -> Result<usize, BroadcastError> {
        let frame = &self.pending[start..start + FRAME_SAMPLES];
        self.encoder
            .encode(frame, FRAME, &mut self.packet)
            .map_err(failed)
    }

    fn flush(&mut self) -> Result<(), BroadcastError> {
        if let Some(sink) = self.writer.get_mut() {
            sink.flush()?;
        }
        Ok(())
    }
}
