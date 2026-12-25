//! RGBA to planar 4:2:0 (BT.709, limited range): 1.5 bytes a pixel instead of 4, for moving large
//! frames where the bytes themselves are the cost. Alpha is dropped; output frames are opaque.

use crate::VideoFrame;

impl VideoFrame {
    /// The frame as I420: the luma plane, then quarter-size blue and red chroma planes, each
    /// chroma sample averaging a 2×2 block. `None` when a side is odd.
    #[must_use]
    pub fn to_i420(&self) -> Option<Vec<u8>> {
        let (width, height) = (self.width() as usize, self.height() as usize);
        if width % 2 != 0 || height % 2 != 0 {
            return None;
        }
        let pixels = width * height;
        let mut out = vec![0; pixels + pixels / 2];
        let (luma, chroma) = out.split_at_mut(pixels);
        let (blue, red) = chroma.split_at_mut(pixels / 4);
        let rows = self
            .data()
            .chunks_exact(width * 8)
            .zip(luma.chunks_exact_mut(width * 2));
        let chroma_rows = blue
            .chunks_exact_mut(width / 2)
            .zip(red.chunks_exact_mut(width / 2));
        for ((source, luma), (blue, red)) in rows.zip(chroma_rows) {
            let (top, bottom) = source.split_at(width * 4);
            let (luma_top, luma_bottom) = luma.split_at_mut(width);
            write_luma(top, luma_top);
            write_luma(bottom, luma_bottom);
            let blocks = top.chunks_exact(8).zip(bottom.chunks_exact(8));
            for ((above, below), (cb, cr)) in blocks.zip(blue.iter_mut().zip(red.iter_mut())) {
                let mean = |c: usize| {
                    let sum = u32::from(above[c])
                        + u32::from(above[c + 4])
                        + u32::from(below[c])
                        + u32::from(below[c + 4]);
                    ((sum + 2) / 4) as i32
                };
                let (r, g, b) = (mean(0), mean(1), mean(2));
                // Each row of weights sums to zero, so greys land exactly on 128.
                *cb = chroma_byte(-26 * r - 86 * g + 112 * b);
                *cr = chroma_byte(112 * r - 102 * g - 10 * b);
            }
        }
        Some(out)
    }
}

fn write_luma(rgba: &[u8], luma: &mut [u8]) {
    for (pixel, y) in rgba.chunks_exact(4).zip(luma) {
        let weighted =
            47 * u32::from(pixel[0]) + 157 * u32::from(pixel[1]) + 16 * u32::from(pixel[2]);
        *y = (16 + (weighted + 128) / 256) as u8;
    }
}

fn chroma_byte(weighted: i32) -> u8 {
    // Offset before shifting keeps the value positive; the result stays within 16..=240.
    ((weighted + 128 + (128 << 8)) >> 8) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(rgba: [u8; 4]) -> Vec<u8> {
        VideoFrame::solid(4, 2, rgba).unwrap().to_i420().unwrap()
    }

    #[test]
    fn primaries_land_on_their_bt709_limited_values() {
        let planes = |y, cb, cr| [[y; 8].as_slice(), &[cb; 2], &[cr; 2]].concat();
        assert_eq!(solid([0, 0, 0, 255]), planes(16, 128, 128));
        assert_eq!(solid([255, 255, 255, 255]), planes(235, 128, 128));
        assert_eq!(solid([128, 128, 128, 255]), planes(126, 128, 128));
        assert_eq!(solid([255, 0, 0, 255]), planes(63, 102, 240));
        assert_eq!(solid([0, 0, 255, 255]), planes(32, 240, 118));
    }

    #[test]
    fn chroma_averages_each_block_and_luma_keeps_every_pixel() {
        let (black, white) = ([0, 0, 0, 255], [255; 4]);
        let data = [black, white, black, black, white, black, black, black].concat();
        let planes = VideoFrame::from_rgba(4, 2, data)
            .unwrap()
            .to_i420()
            .unwrap();
        assert_eq!(planes[..8], [16, 235, 16, 16, 235, 16, 16, 16]);
        assert_eq!(planes[8..], [128, 128, 128, 128]);
    }

    #[test]
    fn odd_sides_have_no_planar_form() {
        let odd = |w, h| VideoFrame::solid(w, h, [0; 4]).unwrap().to_i420();
        assert_eq!(odd(3, 2), None);
        assert_eq!(odd(2, 3), None);
    }
}
