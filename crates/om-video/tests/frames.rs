use om_video::{OutputConfig, VideoError, VideoFrame, VideoMixer, MAX_HEIGHT, MAX_WIDTH};
use png::{BitDepth, ColorType};

const RED: [u8; 4] = [255, 0, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];
const BLACK: [u8; 4] = [0, 0, 0, 255];

fn solid(rgba: [u8; 4]) -> VideoFrame {
    VideoFrame::solid(16, 16, rgba).unwrap()
}

#[test]
fn dimensions_and_length_are_validated() {
    for (w, h) in [(0, 1), (1, 0), (MAX_WIDTH + 1, 1), (1, MAX_HEIGHT + 1)] {
        assert!(matches!(
            VideoFrame::solid(w, h, RED),
            Err(VideoError::InvalidDimensions { .. })
        ));
    }
    assert!(VideoFrame::solid(MAX_WIDTH, 1, RED).is_ok());
    assert_eq!(
        VideoFrame::from_rgba(2, 2, vec![0; 15]),
        Err(VideoError::BufferLength {
            expected: 16,
            actual: 15
        })
    );
}

#[test]
fn pixels_are_row_major_and_bounded() {
    let frame = VideoFrame::from_rgba(2, 2, (0..16).collect()).unwrap();
    assert_eq!(frame.pixel(1, 0), Some([4, 5, 6, 7]));
    assert_eq!(frame.pixel(0, 1), Some([8, 9, 10, 11]));
    assert_eq!(frame.pixel(2, 0), None);
    assert_eq!(frame.sample(1.0, 1.0), [12, 13, 14, 15]);
    assert_eq!(frame.sample(-3.0, 0.0), [0, 1, 2, 3]);
}

#[test]
fn crossfade_rounds_and_clamps() {
    let a = solid([0, 200, 10, 0]);
    let b = solid([255, 100, 11, 255]);
    let mid = a.crossfade(&b, 0.5).unwrap();
    assert_eq!(mid.pixel(0, 0), Some([128, 150, 11, 128]));
    let quarter = a.crossfade(&b, 0.25).unwrap();
    assert_eq!(quarter.pixel(3, 3), Some([64, 175, 10, 64]));
    assert_eq!(a.crossfade(&b, -1.0).unwrap(), a);
    assert_eq!(a.crossfade(&b, 2.0).unwrap(), b);
    assert_eq!(a.crossfade(&b, f32::NAN).unwrap(), mid);
    let small = VideoFrame::solid(1, 1, RED).unwrap();
    assert!(a.crossfade(&small, 0.5).is_err());
}

#[test]
fn fit_letterboxes_with_exact_output() {
    // 2x1 red|blue into 4x4: doubled and blended in the middle, with a black row above and below.
    let source = VideoFrame::from_rgba(2, 1, [RED, BLUE].concat()).unwrap();
    let fitted = source.fit(4, 4).unwrap();
    let mix = |r, b| [r, 0, b, 255];
    let row = [RED, mix(191, 64), mix(64, 191), BLUE].concat();
    let black = [BLACK; 4].concat();
    let expected = [black.clone(), row.clone(), row, black].concat();
    assert_eq!(fitted.data(), expected);
}

#[test]
fn fit_pillarboxes_and_downscales() {
    let mix = |r, b| [r, 0, b, 255];
    let tall = VideoFrame::solid(1, 2, RED).unwrap().fit(4, 2).unwrap();
    let row = [BLACK, RED, BLACK, BLACK].concat();
    assert_eq!(tall.data(), [row.clone(), row].concat());
    let wide = VideoFrame::from_rgba(4, 1, [RED, RED, BLUE, BLUE].concat()).unwrap();
    // Shrinking weighs every source pixel, so each half is mostly its own colour.
    let narrow = wide.fit(2, 1).unwrap();
    assert_eq!(narrow.data(), [mix(223, 32), mix(32, 223)].concat());
    assert!(wide.fit(0, 1).is_err());
}

#[test]
fn shrinking_fine_detail_averages_instead_of_aliasing() {
    // Alternate black and white columns, which nearest-neighbour would turn solid.
    let pixel = |x: u32| if x.is_multiple_of(2) { BLACK } else { [255; 4] };
    let data = (0..64 * 4).flat_map(|i| pixel(i % 64)).collect();
    let stripes = VideoFrame::from_rgba(64, 4, data).unwrap();
    let small = stripes.fit(16, 1).unwrap();
    for x in 1..15 {
        let value = small.pixel(x, 0).unwrap()[0];
        assert!((110..=145).contains(&value), "{x}: {value}");
    }
}

#[test]
fn enlarging_gives_a_ramp_not_blocks() {
    let source = VideoFrame::from_rgba(2, 1, [BLACK, [255; 4]].concat()).unwrap();
    let wide = source.fit(16, 8).unwrap();
    let row: Vec<u8> = (0..16).map(|x| wide.pixel(x, 4).unwrap()[0]).collect();
    assert!(row.windows(2).all(|w| w[0] <= w[1]), "{row:?}");
    assert_eq!((row[0], row[15]), (0, 255));
    assert!(
        row.iter().filter(|&&v| v > 0 && v < 255).count() >= 6,
        "{row:?}"
    );
}

#[test]
fn mixer_blends_by_crossfader_and_handles_missing_sides() {
    let mixer = VideoMixer::new(OutputConfig::new(16, 16, 30.0).unwrap());
    let (a, b) = (solid(RED), solid(BLUE));
    assert_eq!(mixer.mix(Some(&a), Some(&b), 0.0), a);
    assert_eq!(mixer.mix(Some(&a), Some(&b), 1.0), b);
    assert_eq!(mixer.mix(Some(&a), Some(&b), 7.0), b);
    let mid = mixer.mix(Some(&a), Some(&b), 0.5);
    assert_eq!(mid.pixel(8, 8), Some([128, 0, 128, 255]));
    assert_eq!(mixer.mix(Some(&a), None, 1.0), a);
    assert_eq!(mixer.mix(None, Some(&b), 0.0), b);
    assert_eq!(mixer.mix(None, None, 0.5), solid(BLACK));
}

#[test]
fn mixer_output_is_opaque_and_fitted() {
    let mixer = VideoMixer::new(OutputConfig::new(32, 16, 30.0).unwrap());
    let half = solid([200, 100, 0, 128]);
    let out = mixer.mix(Some(&half), None, 0.0);
    assert_eq!((out.width(), out.height()), (32, 16));
    assert_eq!(out.pixel(0, 0), Some(BLACK));
    assert_eq!(out.pixel(16, 8), Some([100, 50, 0, 255]));
}

#[test]
fn output_config_bounds() {
    let default = OutputConfig::default();
    assert_eq!(
        (default.width(), default.height(), default.fps()),
        (640, 360, 30.0)
    );
    assert!(OutputConfig::new(3840, 2160, 60.0).is_ok());
    for (w, h, fps) in [
        (15, 16, 30.0),
        (16, 15, 30.0),
        (3841, 16, 30.0),
        (16, 2161, 30.0),
        (16, 16, 0.0),
        (16, 16, f64::NAN),
        (16, 16, 241.0),
    ] {
        assert!(OutputConfig::new(w, h, fps).is_err(), "{w}x{h}@{fps}");
    }
}

#[test]
fn png_round_trips() {
    let frame = VideoFrame::from_rgba(2, 2, (0..16).collect()).unwrap();
    let decoded = VideoFrame::from_png(&frame.to_png().unwrap()).unwrap();
    assert_eq!(decoded, frame);
}

fn encode(color: ColorType, depth: BitDepth, data: &[u8], palette: Option<Vec<u8>>) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, 1, 1);
    encoder.set_color(color);
    encoder.set_depth(depth);
    if let Some(palette) = palette {
        encoder.set_palette(palette);
    }
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(data).unwrap();
    writer.finish().unwrap();
    out
}

#[test]
fn png_colour_types_convert_to_rgba() {
    use BitDepth::{Eight, Sixteen};
    use ColorType::{Grayscale, GrayscaleAlpha, Indexed, Rgb};
    let cases = [
        (encode(Rgb, Eight, &[1, 2, 3], None), [1, 2, 3, 255]),
        (encode(Grayscale, Eight, &[9], None), [9, 9, 9, 255]),
        (encode(GrayscaleAlpha, Eight, &[9, 7], None), [9, 9, 9, 7]),
        (encode(Grayscale, Sixteen, &[5, 99], None), [5, 5, 5, 255]),
        (
            encode(Indexed, Eight, &[0], Some(vec![4, 5, 6])),
            [4, 5, 6, 255],
        ),
    ];
    for (bytes, expected) in cases {
        let frame = VideoFrame::from_png(&bytes).unwrap();
        assert_eq!(frame.pixel(0, 0), Some(expected));
    }
}

#[test]
fn bad_and_oversized_pngs_are_errors() {
    assert!(matches!(
        VideoFrame::from_png(b"not a png"),
        Err(VideoError::Png(_))
    ));
    let good = solid(RED).to_png().unwrap();
    assert!(VideoFrame::from_png(&good[..good.len() / 2]).is_err());
    let mut wide = Vec::new();
    let encoder = png::Encoder::new(&mut wide, MAX_WIDTH + 1, 1);
    // The header alone is enough: the size is rejected before any pixel is read.
    drop(encoder.write_header().unwrap());
    assert!(matches!(
        VideoFrame::from_png(&wide),
        Err(VideoError::InvalidDimensions { .. })
    ));
}

/// Cost of the preview's PNG encode and of the scaler, printed for the record; run with
/// `cargo test --release -p om-video --test frames -- --ignored --nocapture`.
#[test]
#[ignore = "measurement, not a check"]
fn measure_1080p_costs() {
    let mut seed = 1u32;
    let noisy: Vec<u8> = (0..1920 * 1080 * 4)
        .map(|i| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            if i % 4 == 3 {
                255
            } else {
                ((i / 4) % 256) as u8 ^ (seed >> 29) as u8
            }
        })
        .collect();
    let noisy = VideoFrame::from_rgba(1920, 1080, noisy).unwrap();
    let flat = VideoFrame::solid(1920, 1080, RED).unwrap();
    let uhd = VideoFrame::solid(3840, 2160, RED).unwrap();
    let time = |name: &str, f: &dyn Fn() -> usize| {
        let started = std::time::Instant::now();
        let bytes = (0..10).map(|_| f()).last().unwrap();
        println!("{name}: {:?} each, {bytes} bytes", started.elapsed() / 10);
    };
    time("png 1080p textured", &|| noisy.to_png().unwrap().len());
    time("png 1080p flat", &|| flat.to_png().unwrap().len());
    time("fit 4K->1080p", &|| {
        uhd.fit(1920, 1080).unwrap().data().len()
    });
    time("fit 1080p->720p", &|| {
        noisy.fit(1280, 720).unwrap().data().len()
    });
}
