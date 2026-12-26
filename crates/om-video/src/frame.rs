use std::sync::Arc;

use crate::VideoError;

/// Widest frame accepted anywhere in the crate.
pub const MAX_WIDTH: u32 = 4096;
/// Tallest frame accepted anywhere in the crate.
pub const MAX_HEIGHT: u32 = 2160;

pub(crate) const BLACK: [u8; 4] = [0, 0, 0, 255];
/// Fixed-point one for blend weights.
const ONE: u32 = 1 << 16;

/// An immutable RGBA8 picture; clones share the pixels.
#[derive(Clone, PartialEq, Eq)]
pub struct VideoFrame {
    width: u32,
    height: u32,
    data: Arc<Vec<u8>>,
}

impl std::fmt::Debug for VideoFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "VideoFrame({}x{})", self.width, self.height)
    }
}

/// Byte length of a frame, or an error when the size is zero or over the maximum.
pub(crate) fn byte_len(width: u32, height: u32) -> Result<usize, VideoError> {
    if width == 0 || height == 0 || width > MAX_WIDTH || height > MAX_HEIGHT {
        return Err(VideoError::InvalidDimensions { width, height });
    }
    Ok(width as usize * height as usize * 4)
}

impl VideoFrame {
    /// Wraps row-major RGBA8 pixels of exactly `width * height * 4` bytes.
    pub fn from_rgba(width: u32, height: u32, data: Vec<u8>) -> Result<Self, VideoError> {
        let expected = byte_len(width, height)?;
        if data.len() != expected {
            return Err(VideoError::BufferLength {
                expected,
                actual: data.len(),
            });
        }
        Ok(Self::unchecked(width, height, data))
    }

    /// A single-colour frame.
    pub fn solid(width: u32, height: u32, rgba: [u8; 4]) -> Result<Self, VideoError> {
        byte_len(width, height)?;
        Ok(Self::filled(width, height, rgba))
    }

    /// For sizes the caller has already validated.
    pub(crate) fn filled(width: u32, height: u32, rgba: [u8; 4]) -> Self {
        let pixels = width as usize * height as usize;
        Self::unchecked(width, height, rgba.repeat(pixels))
    }

    pub(crate) fn unchecked(width: u32, height: u32, data: Vec<u8>) -> Self {
        Self {
            width,
            height,
            data: Arc::new(data),
        }
    }

    #[must_use]
    pub fn width(&self) -> u32 {
        self.width
    }

    #[must_use]
    pub fn height(&self) -> u32 {
        self.height
    }

    #[must_use]
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    /// Whether both frames are clones of one buffer.
    pub(crate) fn shares_pixels(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.data, &other.data)
    }

    /// The pixel at `(x, y)`, or `None` outside the frame.
    #[must_use]
    pub fn pixel(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let at = (y as usize * self.width as usize + x as usize) * 4;
        self.data.get(at..at + 4)?.try_into().ok()
    }

    /// Nearest pixel at normalised coordinates, clamped to the edges.
    #[must_use]
    pub fn sample(&self, u: f32, v: f32) -> [u8; 4] {
        let at = |t: f32, size: u32| ((t.clamp(0.0, 1.0) * size as f32) as u32).min(size - 1);
        self.pixel(at(u, self.width), at(v, self.height))
            .unwrap_or(BLACK)
    }

    /// Linear blend `self * (1 - t) + other * t` on all channels; `t` is clamped to `0..=1`.
    pub fn crossfade(&self, other: &Self, t: f32) -> Result<Self, VideoError> {
        if (self.width, self.height) != (other.width, other.height) {
            return Err(VideoError::InvalidConfig("frames differ in size"));
        }
        Ok(self.blend_same_size(other, t))
    }

    pub(crate) fn blend_same_size(&self, other: &Self, t: f32) -> Self {
        let weight = blend_weight(t);
        if weight == 0 {
            return self.clone();
        }
        if weight == ONE {
            return other.clone();
        }
        let mix = |(&a, &b): (&u8, &u8)| {
            ((u32::from(a) * (ONE - weight) + u32::from(b) * weight + ONE / 2) >> 16) as u8
        };
        let data = self.data.iter().zip(other.data.iter()).map(mix).collect();
        Self::unchecked(self.width, self.height, data)
    }

    /// Composites the frame over black, giving an opaque frame.
    pub(crate) fn flattened(&self) -> Self {
        if self.data.chunks_exact(4).all(|p| p[3] == 255) {
            return self.clone();
        }
        let over_black = |p: &[u8]| {
            let alpha = u32::from(p[3]);
            let scale = |c: u8| ((u32::from(c) * alpha + 127) / 255) as u8;
            [scale(p[0]), scale(p[1]), scale(p[2]), 255]
        };
        let data = self.data.chunks_exact(4).flat_map(over_black).collect();
        Self::unchecked(self.width, self.height, data)
    }
}

/// A NaN position counts as centred.
fn blend_weight(t: f32) -> u32 {
    let t = if t.is_nan() { 0.5 } else { t.clamp(0.0, 1.0) };
    (t * ONE as f32).round() as u32
}
