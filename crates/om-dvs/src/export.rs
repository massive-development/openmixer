//! Writes the timecode as a WAV file, to cut a record or feed an input without a turntable.
//!
//! Blocking file I/O: call it off the control and audio threads.

use crate::{DvsError, TimecodeGenerator};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

/// Sample rates offered for export; all within what the decoder reads.
pub const EXPORT_SAMPLE_RATES: [u32; 3] = [44_100, 48_000, 96_000];

/// Frames rendered per chunk, so memory stays flat whatever the length.
const CHUNK_FRAMES: usize = 8_192;
const CHANNELS: u16 = 2;
const BITS: u16 = 16;
const FRAME_BYTES: u16 = CHANNELS * BITS / 8;

/// Why a file was not written.
#[derive(Debug, thiserror::Error)]
pub enum ExportError {
    #[error("{0}")]
    Signal(#[from] DvsError),
    #[error("unsupported sample rate {0} Hz")]
    Rate(u32),
    #[error("cannot write the file: {0}")]
    Io(#[from] std::io::Error),
}

/// Renders one side of `seconds` at normal speed into a 16-bit stereo WAV at `path`. The record
/// length of the signal is `seconds`, so playback must use the same record length setting.
/// The file appears only once it is complete.
pub fn export_wav(path: &Path, sample_rate: u32, seconds: u32) -> Result<(), ExportError> {
    if !EXPORT_SAMPLE_RATES.contains(&sample_rate) {
        return Err(ExportError::Rate(sample_rate));
    }
    let generator = TimecodeGenerator::new(f64::from(sample_rate), f64::from(seconds))?;
    let partial = partial_path(path);
    let written = write_wav(&partial, generator, sample_rate, seconds)
        .and_then(|()| std::fs::rename(&partial, path).map_err(ExportError::from));
    if written.is_err() {
        let _ = std::fs::remove_file(&partial);
    }
    written
}

/// A sibling of `path`, so the rename stays on one filesystem.
fn partial_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".part");
    path.with_file_name(name)
}

fn write_wav(
    path: &Path,
    mut generator: TimecodeGenerator,
    sample_rate: u32,
    seconds: u32,
) -> Result<(), ExportError> {
    let frames = u64::from(sample_rate) * u64::from(seconds);
    let mut out = BufWriter::new(File::create(path)?);
    out.write_all(&header(sample_rate, frames))?;
    let mut samples = vec![0.0_f32; CHUNK_FRAMES * usize::from(CHANNELS)];
    let mut bytes = Vec::with_capacity(CHUNK_FRAMES * usize::from(FRAME_BYTES));
    let mut left = frames;
    while left > 0 {
        let n = left.min(CHUNK_FRAMES as u64) as usize;
        let chunk = &mut samples[..n * usize::from(CHANNELS)];
        generator.render(1.0, chunk);
        bytes.clear();
        bytes.extend(
            chunk
                .iter()
                .flat_map(|&s| ((s * f32::from(i16::MAX)).round() as i16).to_le_bytes()),
        );
        out.write_all(&bytes)?;
        left -= n as u64;
    }
    out.into_inner()
        .map_err(std::io::IntoInnerError::into_error)?
        .sync_all()?;
    Ok(())
}

/// The canonical 44-byte PCM header; the longest side at 96 kHz stays well under 4 GiB.
fn header(sample_rate: u32, frames: u64) -> [u8; 44] {
    let data = (frames * u64::from(FRAME_BYTES)) as u32;
    let mut h = [0_u8; 44];
    h[0..4].copy_from_slice(b"RIFF");
    h[4..8].copy_from_slice(&(36 + data).to_le_bytes());
    h[8..16].copy_from_slice(b"WAVEfmt ");
    h[16..20].copy_from_slice(&16_u32.to_le_bytes());
    h[20..22].copy_from_slice(&1_u16.to_le_bytes());
    h[22..24].copy_from_slice(&CHANNELS.to_le_bytes());
    h[24..28].copy_from_slice(&sample_rate.to_le_bytes());
    h[28..32].copy_from_slice(&(sample_rate * u32::from(FRAME_BYTES)).to_le_bytes());
    h[32..34].copy_from_slice(&FRAME_BYTES.to_le_bytes());
    h[34..36].copy_from_slice(&BITS.to_le_bytes());
    h[36..40].copy_from_slice(b"data");
    h[40..44].copy_from_slice(&data.to_le_bytes());
    h
}
