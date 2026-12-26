//! Resampler (when the source is not at 48 kHz) followed by the Ogg Opus encoder. Shared with
//! `om-connector`. Allocates, so never call it on the audio thread.

use crate::encode::OpusStream;
use crate::resample::{Converter, OUTPUT_RATE};
use crate::{BroadcastError, TrackTags};
use std::io::Write;

/// Interleaved stereo `f32` in, Ogg Opus pages out. The sink is flushed after the two header pages
/// and after every packet, so each flush ends on a page boundary.
pub struct OpusPipeline<W: Write> {
    rate: u32,
    bitrate_kbps: u32,
    serial: u32,
    converter: Option<Converter>,
    converted: Vec<f32>,
    opus: OpusStream<W>,
}

fn converter_for(rate: u32) -> Result<Option<Converter>, BroadcastError> {
    (rate != OUTPUT_RATE)
        .then(|| Converter::new(rate))
        .transpose()
}

impl<W: Write> OpusPipeline<W> {
    /// Writes the header pages to `sink` straight away.
    pub fn new(sink: W, bitrate_kbps: u32, source_rate: u32) -> Result<Self, BroadcastError> {
        Self::tagged(sink, bitrate_kbps, source_rate, &TrackTags::default())
    }

    /// Like [`Self::new`], with the track on air in the header.
    pub fn tagged(
        sink: W,
        bitrate_kbps: u32,
        source_rate: u32,
        tags: &TrackTags,
    ) -> Result<Self, BroadcastError> {
        Ok(Self {
            rate: source_rate,
            bitrate_kbps,
            serial: 1,
            converter: converter_for(source_rate)?,
            converted: Vec::new(),
            opus: OpusStream::new(sink, bitrate_kbps, source_rate, tags, 1)?,
        })
    }

    /// `rate` is passed each time because the device may be reopened at another rate mid-stream.
    pub fn push(&mut self, samples: &[f32], rate: u32) -> Result<(), BroadcastError> {
        if rate != self.rate {
            self.flush_converter()?;
            self.converter = converter_for(rate)?;
            self.rate = rate;
        }
        match &mut self.converter {
            Some(converter) => {
                self.converted.clear();
                converter.convert(samples, &mut self.converted)?;
                self.opus.push(&self.converted)
            }
            None => self.opus.push(samples),
        }
    }

    /// Ends the logical stream and chains a new one with `tags` into the same sink.
    pub fn retag(self, tags: &TrackTags) -> Result<Self, BroadcastError> {
        let Self {
            rate,
            bitrate_kbps,
            serial,
            converter,
            converted,
            opus,
        } = self;
        let serial = serial.wrapping_add(1);
        let sink = opus.finish()?;
        Ok(Self {
            rate,
            bitrate_kbps,
            serial,
            converter,
            converted,
            opus: OpusStream::new(sink, bitrate_kbps, rate, tags, serial)?,
        })
    }

    /// Drains the resampler and encoder and ends the stream.
    pub fn finish(mut self) -> Result<W, BroadcastError> {
        self.flush_converter()?;
        self.opus.finish()
    }

    fn flush_converter(&mut self) -> Result<(), BroadcastError> {
        if let Some(converter) = &mut self.converter {
            self.converted.clear();
            converter.flush(&mut self.converted)?;
            self.opus.push(&self.converted)?;
        }
        Ok(())
    }
}
