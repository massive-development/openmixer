use crate::frame::{byte_len, BLACK};
use crate::{VideoError, VideoFrame};

/// Where a picture lands inside a letterboxed target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Placement {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

fn placement(source: (u32, u32), target: (u32, u32)) -> Placement {
    let ((sw, sh), (tw, th)) = (source, target);
    // Rounded integer division keeps the result identical on every machine.
    let scaled = |a: u32, b: u32, by: u32| {
        let n = u64::from(a) * u64::from(b) + u64::from(by) / 2;
        (n / u64::from(by)).max(1) as u32
    };
    let wider = u64::from(sw) * u64::from(th) >= u64::from(sh) * u64::from(tw);
    let (width, height) = if wider {
        (tw, scaled(sh, tw, sw).min(th))
    } else {
        (scaled(sw, th, sh).min(tw), th)
    };
    Placement {
        x: (tw - width) / 2,
        y: (th - height) / 2,
        width,
        height,
    }
}

/// Fixed-point one for filter weights.
const UNIT: u32 = 1 << 14;

/// The source samples that make up one destination column or row.
struct Taps {
    first: usize,
    /// Weights of the samples from `first` on; they add up to [`UNIT`].
    weights: Vec<u32>,
}

/// A triangle filter: linear interpolation when enlarging, and widened to the scale factor when
/// shrinking so that every source pixel counts and fine detail does not alias.
fn taps(source: u32, dest: u32) -> Vec<Taps> {
    let scale = f64::from(source) / f64::from(dest);
    let support = scale.max(1.0);
    let last = i64::from(source) - 1;
    (0..dest)
        .map(|d| {
            let centre = (f64::from(d) + 0.5) * scale - 0.5;
            let from = (centre - support).ceil() as i64;
            let to = (centre + support).floor() as i64;
            let first = from.clamp(0, last);
            let mut raw = vec![0.0; (to.clamp(0, last) - first + 1) as usize];
            // Samples past an edge add their weight to the edge pixel.
            for i in from..=to {
                let weight = (1.0 - (i as f64 - centre).abs() / support).max(0.0);
                raw[(i.clamp(0, last) - first) as usize] += weight;
            }
            Taps {
                first: first as usize,
                weights: fixed(&raw),
            }
        })
        .collect()
}

/// Rounds the weights to fixed point, keeping their sum exactly [`UNIT`].
fn fixed(raw: &[f64]) -> Vec<u32> {
    let total: f64 = raw.iter().sum();
    let mut out: Vec<u32> = raw
        .iter()
        .map(|w| (w / total * f64::from(UNIT)).round() as u32)
        .collect();
    let sum: u32 = out.iter().sum();
    if let Some(largest) = out.iter_mut().max() {
        *largest = (*largest + UNIT).saturating_sub(sum);
    }
    out
}

/// Weighted sum of the pixels `stride` bytes apart, starting at `data[0]`.
fn filtered(data: &[u8], stride: usize, weights: &[u32]) -> [u8; 4] {
    let mut sum = [UNIT / 2; 3];
    for (i, &weight) in weights.iter().enumerate() {
        let pixel = &data[i * stride..][..3];
        for (total, &c) in sum.iter_mut().zip(pixel) {
            *total += u32::from(c) * weight;
        }
    }
    let [r, g, b] = sum.map(|c| (c / UNIT) as u8);
    [r, g, b, 255]
}

impl VideoFrame {
    /// Scales (smoothly) to fit `width x height` keeping the aspect ratio, padded with opaque
    /// black. A picture that needs scaling is composited over black first.
    pub fn fit(&self, width: u32, height: u32) -> Result<Self, VideoError> {
        byte_len(width, height)?;
        Ok(self.fitted(width, height))
    }

    pub(crate) fn fitted(&self, width: u32, height: u32) -> Self {
        if (self.width(), self.height()) == (width, height) {
            return self.clone();
        }
        let at = placement((self.width(), self.height()), (width, height));
        let source = self.flattened();
        // Horizontal pass over every source row, then vertical over the result.
        let columns = taps(self.width(), at.width);
        let (source_stride, narrow_stride) = (self.width() as usize * 4, at.width as usize * 4);
        let mut narrow = Vec::with_capacity(narrow_stride * self.height() as usize);
        for line in source.data().chunks_exact(source_stride) {
            for tap in &columns {
                narrow.extend_from_slice(&filtered(&line[tap.first * 4..], 4, &tap.weights));
            }
        }
        let mut out = BLACK.repeat(width as usize * height as usize);
        let stride = width as usize * 4;
        let lines = out.chunks_exact_mut(stride).skip(at.y as usize);
        for (line, tap) in lines.zip(&taps(self.height(), at.height)) {
            let span = &mut line[at.x as usize * 4..][..narrow_stride];
            let column = &narrow[tap.first * narrow_stride..];
            for (x, pixel) in span.chunks_exact_mut(4).enumerate() {
                pixel.copy_from_slice(&filtered(&column[x * 4..], narrow_stride, &tap.weights));
            }
        }
        Self::unchecked(width, height, out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placement_centres_and_keeps_aspect() {
        let at = |x, y, width, height| Placement {
            x,
            y,
            width,
            height,
        };
        assert_eq!(placement((200, 100), (64, 64)), at(0, 16, 64, 32));
        assert_eq!(placement((100, 200), (64, 64)), at(16, 0, 32, 64));
        assert_eq!(placement((4096, 1), (16, 16)).height, 1);
    }

    #[test]
    fn filter_weights_add_up_and_stay_in_the_source() {
        for (source, dest) in [(1, 9), (2, 5), (7, 7), (640, 123), (4096, 16), (3, 1920)] {
            for tap in taps(source, dest) {
                assert_eq!(tap.weights.iter().sum::<u32>(), UNIT, "{source}->{dest}");
                assert!(tap.first + tap.weights.len() <= source as usize);
            }
        }
    }
}
