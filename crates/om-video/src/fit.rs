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

/// Source column or row under the centre of each destination pixel.
fn nearest(source: u32, dest: u32) -> Vec<usize> {
    (0..u64::from(dest))
        .map(|d| ((2 * d + 1) * u64::from(source) / (2 * u64::from(dest))) as usize)
        .collect()
}

impl VideoFrame {
    /// Scales (nearest) to fit `width x height` keeping the aspect ratio, padded with opaque black.
    pub fn fit(&self, width: u32, height: u32) -> Result<Self, VideoError> {
        byte_len(width, height)?;
        Ok(self.fitted(width, height))
    }

    pub(crate) fn fitted(&self, width: u32, height: u32) -> Self {
        if (self.width(), self.height()) == (width, height) {
            return self.clone();
        }
        let at = placement((self.width(), self.height()), (width, height));
        let mut out = BLACK.repeat(width as usize * height as usize);
        let columns = nearest(self.width(), at.width);
        let rows = nearest(self.height(), at.height);
        let (stride, source_stride) = (width as usize * 4, self.width() as usize * 4);
        let lines = out.chunks_exact_mut(stride).skip(at.y as usize);
        for (line, &row) in lines.zip(&rows) {
            let source = &self.data()[row * source_stride..][..source_stride];
            let span = &mut line[at.x as usize * 4..][..at.width as usize * 4];
            for (pixel, &column) in span.chunks_exact_mut(4).zip(&columns) {
                pixel.copy_from_slice(&source[column * 4..][..4]);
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
}
