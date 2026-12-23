use std::fs::File;
use std::io::{Cursor, Read};
use std::path::Path;

use png::{BitDepth, ColorType, Compression, Decoder, Encoder, Limits, Transformations};

use crate::frame::byte_len;
use crate::{VideoError, VideoFrame};

/// Largest PNG file read from disk.
const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
/// Decoder allocation budget: a maximum-size 16-bit RGBA frame plus overhead.
const DECODE_BUDGET: usize = 96 * 1024 * 1024;

fn png_error(error: impl std::fmt::Display) -> VideoError {
    VideoError::Png(error.to_string())
}

impl VideoFrame {
    /// Encodes the frame as an 8-bit RGBA PNG.
    pub fn to_png(&self) -> Result<Vec<u8>, VideoError> {
        let mut out = Vec::new();
        let mut encoder = Encoder::new(&mut out, self.width(), self.height());
        encoder.set_color(ColorType::Rgba);
        encoder.set_depth(BitDepth::Eight);
        encoder.set_compression(Compression::Fast);
        let mut writer = encoder.write_header().map_err(png_error)?;
        writer.write_image_data(self.data()).map_err(png_error)?;
        writer.finish().map_err(png_error)?;
        Ok(out)
    }

    /// Decodes a gray, gray+alpha, palette, RGB or RGBA PNG to RGBA8.
    pub fn from_png(bytes: &[u8]) -> Result<Self, VideoError> {
        let limits = Limits {
            bytes: DECODE_BUDGET,
        };
        let mut decoder = Decoder::new_with_limits(Cursor::new(bytes), limits);
        decoder.set_transformations(Transformations::EXPAND | Transformations::STRIP_16);
        let header = decoder.read_header_info().map_err(png_error)?;
        let (width, height) = (header.width, header.height);
        // Checked before any pixel buffer is allocated.
        byte_len(width, height)?;
        let mut reader = decoder.read_info().map_err(png_error)?;
        let size = reader
            .output_buffer_size()
            .ok_or_else(|| png_error("image is too large"))?;
        let mut buffer = vec![0; size];
        let info = reader.next_frame(&mut buffer).map_err(png_error)?;
        buffer.truncate(info.buffer_size());
        Self::from_rgba(width, height, to_rgba(info.color_type, buffer)?)
    }

    /// As [`VideoFrame::from_png`], from a file of bounded size.
    pub fn from_png_file(path: &Path) -> Result<Self, VideoError> {
        let file = File::open(path).map_err(|e| VideoError::io(path, &e))?;
        let mut bytes = Vec::new();
        file.take(MAX_FILE_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| VideoError::io(path, &e))?;
        if bytes.len() as u64 > MAX_FILE_BYTES {
            return Err(png_error("file is larger than 64 MiB"));
        }
        Self::from_png(&bytes)
    }
}

fn to_rgba(color: ColorType, buffer: Vec<u8>) -> Result<Vec<u8>, VideoError> {
    let expand = |n: usize, f: fn(&[u8]) -> [u8; 4]| buffer.chunks_exact(n).flat_map(f).collect();
    Ok(match color {
        ColorType::Rgba => buffer,
        ColorType::Rgb => expand(3, |p| [p[0], p[1], p[2], 255]),
        ColorType::Grayscale => expand(1, |p| [p[0], p[0], p[0], 255]),
        ColorType::GrayscaleAlpha => expand(2, |p| [p[0], p[0], p[0], p[1]]),
        ColorType::Indexed => return Err(png_error("palette was not expanded")),
    })
}
