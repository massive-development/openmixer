//! Turns a spectrum frame into one colour per LED. Control side; allocates the picture.

use crate::{LightingPattern, SpectrumFrame, BAND_COUNT, MAX_LED_COUNT};

const BLACK: [u8; 3] = [0; 3];
const BAND_FULL: f32 = 254.0;
const PEAK_BOOST: f32 = 1.5;

/// How to draw the strip.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PixelConfig {
    pub led_count: u16,
    pub pattern: LightingPattern,
    pub brightness: u8,
    pub gamma: f32,
    /// Symmetric halves: bass at the ends, or a meter growing from the centre.
    pub mirror: bool,
    pub reverse: bool,
}

/// `led_count` colours (capped at [`MAX_LED_COUNT`]) for one frame.
pub fn render_pixels(
    frame: &SpectrumFrame,
    cfg: &PixelConfig,
    band_colors: &[[u8; 3]; BAND_COUNT],
) -> Vec<[u8; 3]> {
    let count = usize::from(cfg.led_count.min(MAX_LED_COUNT));
    match cfg.pattern {
        LightingPattern::Spectrum => spectrum(frame, cfg, band_colors, count),
        LightingPattern::VuMeter => vu_meter(frame, cfg, band_colors, count),
        LightingPattern::Pulse => vec![pulse_color(frame, cfg, band_colors); count],
    }
}

/// A rainbow from red to magenta across the 16 bands.
pub fn default_band_colors() -> [[u8; 3]; BAND_COUNT] {
    // Hue in 20 degree steps, 0..=300.
    std::array::from_fn(|band| hue_color(band as u16 * 20))
}

/// Gamma correction of one channel. An unusable gamma leaves the value alone.
pub fn gamma_channel(value: u8, gamma: f32) -> u8 {
    if !gamma.is_finite() || gamma <= 0.0 {
        return value;
    }
    ((f32::from(value) / 255.0).powf(gamma) * 255.0).round() as u8
}

// Fully saturated colour for a hue in degrees below 360.
fn hue_color(hue: u16) -> [u8; 3] {
    let ramp = (u32::from(hue % 60) * 255 / 60) as u8;
    match hue / 60 {
        0 => [255, ramp, 0],
        1 => [255 - ramp, 255, 0],
        2 => [0, 255, ramp],
        3 => [0, 255 - ramp, 255],
        4 => [ramp, 0, 255],
        _ => [255, 0, 255 - ramp],
    }
}

fn shade(color: [u8; 3], factor: f32, gamma: f32) -> [u8; 3] {
    color.map(|channel| gamma_channel((f32::from(channel) * factor).round() as u8, gamma))
}

fn spectrum(
    frame: &SpectrumFrame,
    cfg: &PixelConfig,
    colors: &[[u8; 3]; BAND_COUNT],
    count: usize,
) -> Vec<[u8; 3]> {
    let brightness = f32::from(cfg.brightness) / 255.0;
    (0..count)
        .map(|led| {
            let (position, length) = place(led, count, cfg, false);
            let band = position * BAND_COUNT / length;
            let level = (f32::from(frame.bands[band]) / BAND_FULL).min(1.0);
            shade(colors[band], level * brightness, cfg.gamma)
        })
        .collect()
}

fn vu_meter(
    frame: &SpectrumFrame,
    cfg: &PixelConfig,
    colors: &[[u8; 3]; BAND_COUNT],
    count: usize,
) -> Vec<[u8; 3]> {
    let brightness = f32::from(cfg.brightness) / 255.0;
    (0..count)
        .map(|led| {
            let (position, length) = place(led, count, cfg, true);
            // Rounded up, so any sound at all lights the first LED.
            let lit = (usize::from(frame.level) * length).div_ceil(255);
            if position < lit {
                shade(
                    colors[position * BAND_COUNT / length],
                    brightness,
                    cfg.gamma,
                )
            } else {
                BLACK
            }
        })
        .collect()
}

// Where `led` sits along the pattern, and the pattern's length, after mirror and reverse.
fn place(led: usize, count: usize, cfg: &PixelConfig, from_centre: bool) -> (usize, usize) {
    let (mut position, length) = if cfg.mirror {
        (led.min(count - 1 - led), count.div_ceil(2))
    } else {
        (led, count)
    };
    if cfg.mirror && from_centre {
        position = length - 1 - position;
    }
    if cfg.reverse {
        position = length - 1 - position;
    }
    (position, length)
}

// The whole strip takes the loudest band's colour, as bright as the music.
fn pulse_color(
    frame: &SpectrumFrame,
    cfg: &PixelConfig,
    colors: &[[u8; 3]; BAND_COUNT],
) -> [u8; 3] {
    let loudest = frame
        .bands
        .iter()
        .zip(colors)
        .fold((0, BLACK), |best, (&value, &color)| {
            if value > best.0 {
                (value, color)
            } else {
                best
            }
        });
    let boost = if frame.peak { PEAK_BOOST } else { 1.0 };
    let level = (f32::from(frame.level) / 255.0 * boost).min(1.0);
    let brightness = f32::from(cfg.brightness) / 255.0;
    shade(loudest.1, level * brightness, cfg.gamma)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manual_frame;

    const COLORS: [[u8; 3]; BAND_COUNT] = {
        let mut colors = [[0; 3]; BAND_COUNT];
        let mut band = 0;
        while band < BAND_COUNT {
            // Red carries the band number, so tests can read which band lit an LED.
            colors[band] = [band as u8 + 100, 255, 0];
            band += 1;
        }
        colors
    };

    fn config(pattern: LightingPattern, led_count: u16) -> PixelConfig {
        PixelConfig {
            led_count,
            pattern,
            brightness: 255,
            gamma: 1.0,
            mirror: false,
            reverse: false,
        }
    }

    fn bands_of(pixels: &[[u8; 3]]) -> Vec<u8> {
        pixels.iter().map(|p| p[0].wrapping_sub(100)).collect()
    }

    const ALL: [LightingPattern; 3] = [
        LightingPattern::Spectrum,
        LightingPattern::VuMeter,
        LightingPattern::Pulse,
    ];

    #[test]
    fn silence_and_zero_brightness_are_black() {
        for pattern in ALL {
            let cfg = config(pattern, 20);
            let dark = render_pixels(&SpectrumFrame::silent(), &cfg, &COLORS);
            assert_eq!(dark, vec![BLACK; 20], "{pattern:?}");
            let off = PixelConfig {
                brightness: 0,
                ..cfg
            };
            let dark = render_pixels(&manual_frame(&[255; 16]), &off, &COLORS);
            assert_eq!(dark, vec![BLACK; 20], "{pattern:?}");
        }
    }

    #[test]
    fn odd_strip_lengths_render_in_every_layout() {
        for pattern in ALL {
            for led_count in [0, 1, 2, 3, 15, 17, 61, u16::MAX] {
                for (mirror, reverse) in
                    [(false, false), (true, false), (false, true), (true, true)]
                {
                    let cfg = PixelConfig {
                        mirror,
                        reverse,
                        ..config(pattern, led_count)
                    };
                    let drawn = render_pixels(&manual_frame(&[255; 16]), &cfg, &COLORS);
                    assert_eq!(drawn.len(), usize::from(led_count.min(MAX_LED_COUNT)));
                }
            }
        }
    }

    #[test]
    fn the_spectrum_runs_along_the_strip_and_can_be_mirrored_or_reversed() {
        let frame = manual_frame(&[255; 16]);
        let draw = |cfg| bands_of(&render_pixels(&frame, &cfg, &COLORS));
        let plain = config(LightingPattern::Spectrum, 32);
        let forward: Vec<u8> = (0..32).map(|i| i / 2).collect();
        assert_eq!(draw(plain), forward);

        let reversed = draw(PixelConfig {
            reverse: true,
            ..plain
        });
        assert_eq!(reversed, forward.iter().rev().copied().collect::<Vec<_>>());

        let mirrored = draw(PixelConfig {
            mirror: true,
            ..plain
        });
        let ends_to_centre: Vec<u8> = (0..16).chain((0..16).rev()).collect();
        assert_eq!(mirrored, ends_to_centre);

        let both = draw(PixelConfig {
            mirror: true,
            reverse: true,
            ..plain
        });
        assert_eq!(both, mirrored.iter().map(|b| 15 - b).collect::<Vec<_>>());
    }

    #[test]
    fn each_led_takes_its_bands_height_and_the_brightness() {
        let mut levels = [0; 16];
        levels[0] = 254;
        levels[1] = 127;
        let cfg = config(LightingPattern::Spectrum, 16);
        let drawn = render_pixels(&manual_frame(&levels), &cfg, &[[200, 100, 0]; 16]);
        assert_eq!(drawn[..3], [[200, 100, 0], [100, 50, 0], BLACK]);

        let dim = PixelConfig {
            brightness: 51,
            ..cfg
        };
        let drawn = render_pixels(&manual_frame(&levels), &dim, &[[200, 100, 0]; 16]);
        assert_eq!(drawn[0], [40, 20, 0]);

        let curved = PixelConfig { gamma: 2.0, ..cfg };
        let drawn = render_pixels(&manual_frame(&levels), &curved, &[[200, 100, 0]; 16]);
        assert_eq!(drawn[1], [39, 10, 0]);
    }

    #[test]
    fn the_meter_fills_from_one_end_or_from_the_centre() {
        let half = SpectrumFrame {
            level: 128,
            ..SpectrumFrame::silent()
        };
        let lit = |cfg| {
            render_pixels(&half, &cfg, &COLORS)
                .iter()
                .map(|&p| u8::from(p != BLACK))
                .collect::<Vec<_>>()
        };
        let plain = config(LightingPattern::VuMeter, 8);
        assert_eq!(lit(plain), [1, 1, 1, 1, 1, 0, 0, 0]);
        let reversed = PixelConfig {
            reverse: true,
            ..plain
        };
        assert_eq!(lit(reversed), [0, 0, 0, 1, 1, 1, 1, 1]);
        let centred = PixelConfig {
            mirror: true,
            ..plain
        };
        assert_eq!(lit(centred), [0, 1, 1, 1, 1, 1, 1, 0]);
        let inward = PixelConfig {
            reverse: true,
            ..centred
        };
        assert_eq!(lit(inward), [1, 1, 1, 0, 0, 1, 1, 1]);
    }

    #[test]
    fn a_full_meter_is_a_gradient_of_the_band_colors() {
        let cfg = config(LightingPattern::VuMeter, 16);
        let drawn = render_pixels(&manual_frame(&[254; 16]), &cfg, &COLORS);
        assert_eq!(bands_of(&drawn), (0..16).collect::<Vec<u8>>());
    }

    #[test]
    fn the_pulse_takes_the_loudest_bands_color_and_peaks_brighten_it() {
        let mut bands = [10; 16];
        bands[5] = 200;
        let frame = SpectrumFrame {
            bands,
            level: 102,
            ..SpectrumFrame::silent()
        };
        let cfg = config(LightingPattern::Pulse, 4);
        let drawn = render_pixels(&frame, &cfg, &COLORS);
        assert_eq!(drawn, vec![[42, 102, 0]; 4]);
        let peak = SpectrumFrame {
            peak: true,
            ..frame
        };
        assert_eq!(render_pixels(&peak, &cfg, &COLORS)[0], [63, 153, 0]);
    }

    #[test]
    fn the_default_colors_go_from_red_to_magenta() {
        let colors = default_band_colors();
        assert_eq!(colors[0], [255, 0, 0]);
        assert_eq!(colors[3], [255, 255, 0]);
        assert_eq!(colors[6], [0, 255, 0]);
        assert_eq!(colors[12], [0, 0, 255]);
        assert_eq!(colors[15], [255, 0, 255]);
    }

    #[test]
    fn gamma_keeps_the_ends_and_darkens_the_middle() {
        assert_eq!(gamma_channel(0, 2.2), 0);
        assert_eq!(gamma_channel(255, 2.2), 255);
        assert_eq!(gamma_channel(128, 2.2), 56);
        for unusable in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            assert_eq!(gamma_channel(128, unusable), 128);
        }
    }
}
