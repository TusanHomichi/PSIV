//! The comparison without Godot: crop, region, normalization and decode.

use psiv_pack::png::{Image, encode_indexed, encode_rgb};

use super::*;

const REGION: Region = Region {
    x: 144,
    y: 104,
    width: 112,
    height: 96,
};

fn frame() -> Rgb {
    Rgb {
        width: WIDTH,
        height: HEIGHT,
        pixels: vec![0; WIDTH * HEIGHT * 3],
    }
}

fn paint(rgb: &Rgb, x: usize, y: usize, colour: [u8; 3]) -> Rgb {
    let mut out = rgb.clone();
    let start = (y * rgb.width + x) * 3;
    out.pixels[start..start + 3].copy_from_slice(&colour);
    out
}

fn png(rgb: &Rgb) -> Vec<u8> {
    encode_rgb(rgb.width as u32, rgb.height as u32, &rgb.pixels).unwrap()
}

#[test]
fn a_difference_outside_the_region_does_not_count() {
    let oracle = frame();
    let godot = paint(&oracle, 10, 10, [255, 0, 0]);
    assert!(rmse(&godot, &oracle).unwrap() > 0.0);
    let (left, right) = (
        crop(&godot, REGION).unwrap(),
        crop(&oracle, REGION).unwrap(),
    );
    assert_eq!(rmse(&left, &right).unwrap(), 0.0);
}

#[test]
fn a_difference_inside_the_region_counts() {
    let oracle = frame();
    // Both corners and the middle: an off-by-one edge would miss one.
    for (x, y) in [(144, 104), (255, 199), (200, 150)] {
        let godot = paint(&oracle, x, y, [255, 0, 0]);
        let (left, right) = (
            crop(&godot, REGION).unwrap(),
            crop(&oracle, REGION).unwrap(),
        );
        assert!(rmse(&left, &right).unwrap() > 0.0, "({x},{y})");
    }
    // One pixel past each edge is outside.
    for (x, y) in [(143, 104), (256, 199), (144, 103), (255, 200)] {
        let godot = paint(&oracle, x, y, [255, 0, 0]);
        let (left, right) = (
            crop(&godot, REGION).unwrap(),
            crop(&oracle, REGION).unwrap(),
        );
        assert_eq!(rmse(&left, &right).unwrap(), 0.0, "({x},{y})");
    }
}

#[test]
fn the_crop_is_the_rectangle() {
    let cropped = crop(&paint(&frame(), 144, 104, [1, 2, 3]), REGION).unwrap();
    assert_eq!((cropped.width, cropped.height), (112, 96));
    assert_eq!(cropped.pixels.len(), 112 * 96 * 3);
    assert_eq!(&cropped.pixels[..3], &[1, 2, 3]);
    let last = paint(&frame(), 255, 199, [4, 5, 6]);
    assert_eq!(
        &crop(&last, REGION).unwrap().pixels[112 * 96 * 3 - 3..],
        &[4, 5, 6]
    );
}

#[test]
fn a_region_outside_the_frame_or_malformed_is_refused() {
    for text in [
        "300,0,40,10",
        "0,0,0,10",
        "0,0,10,0",
        "-1,0,10,10",
        "0,220,10,10",
        "0,0,321,1",
        "1,2,3",
        "1,2,3,4,5",
        "a,b,c,d",
        "",
    ] {
        assert!(parse_region(text).is_err(), "{text:?}");
    }
    assert_eq!(parse_region("144,104,112,96").unwrap(), REGION);
    assert_eq!(
        parse_region("0,0,320,224").unwrap().to_string(),
        "0,0,320,224"
    );
}

#[test]
fn whole_frame_comparison_detects_a_one_device_pixel_shift_at_either_edge() {
    let mut oracle = frame();
    oracle.pixels.fill(238);
    for (dx, dy, expected) in [
        (0, 0, 0),
        (1, 0, HEIGHT),
        (0, 1, WIDTH),
        (1, 1, WIDTH + HEIGHT - 1),
    ] {
        let mut capture = Rgb {
            width: 1280,
            height: 800,
            pixels: vec![0; 1280 * 800 * 3],
        };
        for y in 64 + dy..736 + dy {
            let start = (y * capture.width + 160 + dx) * 3;
            capture.pixels[start..start + 960 * 3].fill(238);
        }
        let normalized = normalize_godot(&capture).unwrap();
        let mismatches = normalized
            .pixels
            .as_chunks::<3>()
            .0
            .iter()
            .zip(oracle.pixels.as_chunks::<3>().0)
            .filter(|(a, b)| a != b)
            .count();
        assert_eq!(mismatches, expected);
        assert_eq!(rmse(&normalized, &oracle).unwrap() == 0.0, expected == 0);
    }
}

#[test]
fn a_3x_capture_samples_one_pixel_from_each_block_of_its_centred_surface() {
    // A 1280x800 viewport: the 960x672 surface sits at (160,64).
    let mut capture = Rgb {
        width: 1280,
        height: 800,
        pixels: vec![99; 1280 * 800 * 3],
    };
    let mut expected = frame();
    for (x, y, colour) in [
        (0, 0, [1, 2, 3]),
        (319, 223, [4, 5, 6]),
        (17, 40, [7, 8, 9]),
    ] {
        capture = paint(&capture, 160 + x * 3, 64 + y * 3, colour);
        // The block's other pixels are not sampled.
        capture = paint(&capture, 160 + x * 3 + 1, 64 + y * 3 + 2, [200, 200, 200]);
        expected = paint(&expected, x, y, colour);
    }
    let mut normalized = normalize_godot(&capture).unwrap();
    // Everything else reads the fill.
    for (index, value) in normalized.pixels.iter_mut().enumerate() {
        if *value == 99 {
            *value = 0;
        } else {
            assert_ne!(expected.pixels[index], 0, "byte {index}");
        }
    }
    assert_eq!(normalized, expected);
    assert_eq!(normalize_godot(&frame()).unwrap(), frame());
    let small = Rgb {
        width: 959,
        height: 672,
        pixels: vec![0; 959 * 672 * 3],
    };
    assert!(normalize_godot(&small).is_err());
}

#[test]
fn rmse_is_the_root_mean_square_over_every_channel() {
    let one = Rgb {
        width: 2,
        height: 1,
        pixels: vec![0, 0, 0, 0, 0, 0],
    };
    let other = Rgb {
        width: 2,
        height: 1,
        pixels: vec![6, 0, 0, 0, 0, 0],
    };
    assert_eq!(rmse(&one, &other).unwrap(), 6.0_f64.sqrt());
    assert!(rmse(&one, &frame()).is_err());
}

#[test]
fn alpha_premultiplies_onto_black() {
    let rgba = Image {
        header: &[],
        width: 3,
        height: 1,
        colour: 6,
        plte: &[],
        trns: &[],
        pixels: vec![200, 100, 50, 0, 200, 100, 50, 255, 200, 100, 50, 128],
    };
    assert_eq!(
        rgb(&rgba).unwrap().pixels,
        vec![0, 0, 0, 200, 100, 50, 100, 50, 25]
    );
    let indexed = encode_indexed(2, 1, &[0, 1], &[[10, 20, 30], [40, 50, 60]], &[0]).unwrap();
    assert_eq!(
        read_rgb(&indexed).unwrap().pixels,
        vec![0, 0, 0, 40, 50, 60]
    );
    let grey = Image {
        colour: 0,
        pixels: vec![1, 2, 3],
        ..rgba
    };
    assert!(rgb(&grey).is_err());
}

#[test]
fn the_report_line_names_the_region_and_the_error() {
    let oracle = frame();
    let godot = paint(&oracle, 10, 10, [255, 0, 0]);
    let whole = compare(&png(&godot), &png(&oracle), None).unwrap();
    assert!(whole.rmse > 0.0);
    let whole = whole.to_string();
    assert!(
        whole.starts_with("godot=320x224 normalized=320x224 oracle=320x224 rmse="),
        "{whole}"
    );
    assert!(!whole.ends_with("rmse=0.000000"), "{whole}");
    let crop = compare(&png(&godot), &png(&oracle), Some(REGION)).unwrap();
    assert_eq!(crop.rmse, 0.0);
    assert_eq!(crop.metric(), "0.000000");
    assert_eq!(
        crop.to_string(),
        "godot=320x224 normalized=320x224 oracle=320x224 region=144,104,112,96 rmse=0.000000"
    );
    let wrong = Rgb {
        width: 2,
        height: 2,
        pixels: vec![0; 12],
    };
    let error = compare(&png(&godot), &png(&wrong), None).unwrap_err();
    assert_eq!(error.0, "oracle frame is 2x2, expected 320x224");
    assert!(compare(b"not a png", &png(&oracle), None).is_err());
}

#[test]
fn a_region_whose_edges_overflow_is_refused() {
    let max = usize::MAX;
    for text in [
        format!("{max},0,1,1"),
        format!("0,{max},1,1"),
        format!("1,0,{max},1"),
        format!("0,1,1,{max}"),
    ] {
        let error = parse_region(&text).unwrap_err();
        assert!(error.0.contains("not inside"), "{text}: {error}");
    }
}

#[test]
fn a_crop_outside_the_frame_or_of_a_short_buffer_is_an_error() {
    let outside = Region {
        x: 300,
        y: 0,
        width: 40,
        height: 10,
    };
    let error = crop(&frame(), outside).unwrap_err();
    assert!(error.0.contains("not inside"), "{error}");
    let short = Rgb {
        width: WIDTH,
        height: HEIGHT,
        pixels: vec![0; 10],
    };
    let error = crop(&short, REGION).unwrap_err();
    assert!(error.0.contains("pixel bytes"), "{error}");
}

#[test]
fn a_capture_whose_pixels_do_not_fill_it_is_an_error() {
    let short = Rgb {
        width: 1280,
        height: 800,
        pixels: vec![0; 30],
    };
    let error = normalize_godot(&short).unwrap_err();
    assert!(error.0.contains("pixel bytes"), "{error}");
}

/// Converting only the sampled pixels gives the surface converting every
/// pixel gives, for each colour type, at the Godot size and the retail one;
/// and a region's error is its crops' error.
#[test]
fn sampling_the_decoded_image_matches_converting_all_of_it() {
    let mut seed = 0x2545_f491_u32;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed.to_le_bytes()[0]
    };
    let plte: Vec<u8> = (0..16 * 3).map(|_| next()).collect();
    let trns: Vec<u8> = (0..12).map(|_| next()).collect();
    for (width, height) in [(1280, 800), (WIDTH, HEIGHT)] {
        for (colour, channels) in [(2, 3), (6, 4), (3, 1)] {
            let pixels: Vec<u8> = (0..width * height * channels)
                .map(|_| if colour == 3 { next() % 16 } else { next() })
                .collect();
            let image = Image {
                header: &[],
                width,
                height,
                colour,
                plte: &plte,
                trns: &trns,
                pixels,
            };
            let whole = normalize_godot(&rgb(&image).unwrap()).unwrap();
            assert_eq!(normalize_image(&image).unwrap(), whole, "{colour} {width}");
        }
    }
    let oracle = frame();
    let godot = paint(&paint(&oracle, 150, 110, [9, 200, 3]), 10, 10, [255, 0, 0]);
    let cropped = rmse(
        &crop(&godot, REGION).unwrap(),
        &crop(&oracle, REGION).unwrap(),
    )
    .unwrap();
    assert_eq!(region_rmse(&godot, &oracle, REGION).unwrap(), cropped);
    assert!(cropped > 0.0);
}

#[test]
fn the_first_mismatch_is_the_first_differing_pixel_in_reading_order() {
    let base = frame();
    assert_eq!(first_mismatch(&base, &base, REGION).unwrap(), None);
    // A later row's difference does not hide an earlier one; a pixel outside
    // the region is not read.
    let outside = paint(&base, REGION.x - 1, REGION.y, [9, 9, 9]);
    let later = paint(&outside, REGION.x, REGION.y + 5, [1, 2, 3]);
    let first = paint(&later, REGION.x + 7, REGION.y + 2, [4, 5, 6]);
    assert_eq!(
        first_mismatch(&first, &base, REGION).unwrap(),
        Some(Mismatch {
            x: REGION.x + 7,
            y: REGION.y + 2,
            left: [4, 5, 6],
            right: [0, 0, 0],
        })
    );
    assert_eq!(
        first_mismatch(&outside, &base, REGION).unwrap(),
        None,
        "outside the region"
    );
}

#[test]
fn the_region_rmse_reads_only_the_region() {
    let base = frame();
    let outside = paint(&base, REGION.x + REGION.width, REGION.y, [255, 255, 255]);
    assert_eq!(region_rmse(&outside, &base, REGION).unwrap(), 0.0);
    let inside = paint(&base, REGION.x, REGION.y, [255, 255, 255]);
    let expected = ((3.0 * 255.0 * 255.0) / (REGION.width * REGION.height * 3) as f64).sqrt();
    assert_eq!(region_rmse(&inside, &base, REGION).unwrap(), expected);
    let short = Rgb {
        width: 10,
        height: 10,
        pixels: vec![0; 300],
    };
    assert!(region_rmse(&short, &base, REGION).is_err());
}

#[test]
fn matching_truncated_or_padded_images_cannot_pass_a_full_frame_comparison() {
    for size in [1, 3, 5, 7, 9] {
        let wrong = Rgb {
            width: 2,
            height: 1,
            pixels: vec![0; size],
        };
        assert!(
            rmse(&wrong, &wrong).is_err(),
            "accepted {size} bytes for two pixels"
        );
    }
}

#[test]
fn an_overflowing_crop_is_refused_before_allocating() {
    let bad = Region {
        width: usize::MAX,
        ..REGION
    };
    assert!(crop(&frame(), bad).is_err());
}

#[test]
fn a_frame_pin_checks_the_full_decoded_image_at_its_capture_number() {
    let reference = frame();
    let pin = FrameReceipt::capture(12, reference.view().unwrap()).unwrap();
    let decoded = read_rgb(&png(&reference)).unwrap();
    decoded.verify_frame(12, &pin).unwrap();
    assert!(decoded.verify_frame(11, &pin).is_err());
    let changed = paint(&decoded, 0, 0, [0, 0, 1]);
    assert_eq!(region_rmse(&decoded, &changed, REGION).unwrap(), 0.0);
    assert!(changed.verify_frame(12, &pin).is_err());

    let wide = Rgb {
        width: WIDTH * 2,
        height: HEIGHT / 2,
        pixels: decoded.pixels,
    };
    let other = FrameReceipt::capture(12, wide.view().unwrap()).unwrap();
    assert!(wide.verify_frame(12, &other).is_err());
}
