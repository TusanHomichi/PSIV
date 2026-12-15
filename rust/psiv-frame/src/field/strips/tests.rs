//! Unit tests for field sprite strip decoding, live-CRAM vs baked-RGBA
//! selection, unlined presentation fallback, partial-alpha blending and
//! invalid-input refusals (no ROM, no private assets).

use std::collections::BTreeMap;

use psiv_core::CameraEdges;
use psiv_core::palette::PALETTE_WORDS;
use psiv_data::color::cram_rgb;

use super::{
    SpritePass, SpritePixel, SpriteStrips, Strip, StripPicture, compose_sprites_into,
    decode_strip_picture,
};
use crate::field::{FieldObject, FieldSprite, RenderMode, compose};
use crate::frame::{Coverage, FieldTarget, HEIGHT, Layer, Rect, WIDTH};
use crate::indexed::Indexed;
use crate::map::MapPictures;
use crate::software::Unsupported;
use crate::surface::{Sheet, over};

use crate::png_support::RawPng;

fn raw_png(
    size: (u32, u32),
    depth: u8,
    colour: u8,
    plte: Option<&[u8]>,
    trns: Option<&[u8]>,
    pixels: &[u8],
) -> Vec<u8> {
    RawPng {
        width: size.0,
        height: size.1,
        depth,
        colour,
        plte,
        trns,
        pixels,
    }
    .encode()
}

fn words() -> [u16; PALETTE_WORDS] {
    std::array::from_fn(|slot| ((slot as u16 & 7) << 1) | (((slot as u16 >> 3) & 7) << 5))
}

fn solid_indexed_map(slot: u8) -> Indexed {
    Indexed {
        width: WIDTH,
        height: HEIGHT,
        index: vec![slot; WIDTH * HEIGHT],
        opaque: vec![true; WIDTH * HEIGHT],
        palette: (0..64u8).map(|i| [i, 10, 20]).collect(),
    }
}

fn test_pictures() -> MapPictures {
    let base = solid_indexed_map(1);
    let over_indices: Vec<u8> = (0..HEIGHT)
        .flat_map(|y| (0..WIDTH).map(move |_| if (40..44).contains(&y) { 17 } else { 0 }))
        .collect();
    let over_map = Indexed {
        width: WIDTH,
        height: HEIGHT,
        opaque: over_indices.iter().map(|&idx| idx != 0).collect(),
        index: over_indices,
        palette: (0..64u8).map(|i| [i, 10, 20]).collect(),
    };
    MapPictures::from_pictures(base, Some(over_map), true)
}

fn strip_from_picture(picture: StripPicture, line: Option<u8>, frame: (i32, i32)) -> Strip {
    let frame_count = (picture.width() / frame.0 as usize) as i32;
    Strip {
        picture,
        line,
        frame_count,
        frame,
    }
}

fn strips_map(entries: Vec<(&str, Strip)>) -> SpriteStrips {
    SpriteStrips {
        strips: entries
            .into_iter()
            .map(|(id, strip)| (id.to_owned(), strip))
            .collect::<BTreeMap<_, _>>(),
    }
}

fn sprite(object: FieldObject, sheet: &str, frame: Option<i32>, rect: Rect) -> FieldSprite {
    FieldSprite {
        object,
        sheet: sheet.to_owned(),
        frame,
        rect,
    }
}

/// Minimal straight-alpha RGBA + conservative-coverage [`FieldTarget`] mirror
/// for unit-testing back-to-front partial-alpha blending directly.
struct TestPlane {
    width: usize,
    height: usize,
    rgba: Vec<[u8; 4]>,
    covered: Vec<bool>,
}

impl TestPlane {
    fn filled(width: usize, height: usize, base: [u8; 4]) -> Self {
        Self {
            width,
            height,
            rgba: vec![base; width * height],
            covered: vec![base[3] == 255; width * height],
        }
    }

    fn rgba(&self, x: usize, y: usize) -> [u8; 4] {
        self.rgba[y * self.width + x]
    }

    fn is_covered(&self, x: usize, y: usize) -> bool {
        self.covered[y * self.width + x]
    }
}

impl FieldTarget for TestPlane {
    fn width(&self) -> usize {
        self.width
    }

    fn height(&self) -> usize {
        self.height
    }

    fn put_rgb(&mut self, x: i32, y: i32, [r, g, b]: [u8; 3]) {
        let (Ok(x), Ok(y)) = (usize::try_from(x), usize::try_from(y)) else {
            return;
        };
        if x < self.width && y < self.height {
            let at = y * self.width + x;
            self.rgba[at] = [r, g, b, 255];
            self.covered[at] = true;
        }
    }

    fn put_rgb_uncovered(&mut self, x: i32, y: i32, [r, g, b]: [u8; 3]) {
        let (Ok(x), Ok(y)) = (usize::try_from(x), usize::try_from(y)) else {
            return;
        };
        if x < self.width && y < self.height {
            let at = y * self.width + x;
            self.rgba[at] = [r, g, b, 255];
            self.covered[at] = false;
        }
    }

    fn put_rgba(&mut self, x: i32, y: i32, pixel: [u8; 4]) {
        if pixel[3] == 0 {
            return;
        }
        let (Ok(x), Ok(y)) = (usize::try_from(x), usize::try_from(y)) else {
            return;
        };
        if x < self.width && y < self.height {
            let at = y * self.width + x;
            if pixel[3] == 255 {
                self.rgba[at] = pixel;
                self.covered[at] = true;
            } else {
                over(&mut self.rgba[at], pixel);
                self.covered[at] = false;
            }
        }
    }

    fn uncover(&mut self, x: i32, y: i32) {
        let (Ok(x), Ok(y)) = (usize::try_from(x), usize::try_from(y)) else {
            return;
        };
        if x < self.width && y < self.height {
            let at = y * self.width + x;
            self.rgba[at] = [0, 0, 0, 0];
            self.covered[at] = false;
        }
    }

    fn mark_uncovered(&mut self, x: i32, y: i32) {
        let (Ok(x), Ok(y)) = (usize::try_from(x), usize::try_from(y)) else {
            return;
        };
        if x < self.width && y < self.height {
            self.covered[y * self.width + x] = false;
        }
    }
}

#[test]
fn non_indexed_png_formats_decode_to_baked_rgba_even_when_live_requested() {
    let grey = raw_png((2, 1), 8, 0, None, Some(&[0, 10]), &[10, 77]);
    let rgb = raw_png(
        (2, 1),
        8,
        2,
        None,
        Some(&[0, 1, 0, 2, 0, 3]),
        &[1, 2, 3, 11, 22, 33],
    );
    let grey_alpha = raw_png((2, 1), 8, 4, None, None, &[99, 128, 55, 255]);
    let rgba = raw_png((2, 1), 8, 6, None, None, &[12, 34, 56, 200, 90, 80, 70, 0]);

    for (name, bytes, expected) in [
        ("grey.png", grey, [10, 10, 10, 0, 77, 77, 77, 255]),
        ("rgb.png", rgb, [1, 2, 3, 0, 11, 22, 33, 255]),
        ("ga.png", grey_alpha, [99, 99, 99, 128, 55, 55, 55, 255]),
        ("rgba.png", rgba, [12, 34, 56, 200, 90, 80, 70, 0]),
    ] {
        for wants_live in [false, true] {
            let pic = decode_strip_picture(name, &bytes, wants_live)
                .unwrap_or_else(|err| panic!("{name} (live={wants_live}): {err}"));
            let StripPicture::Baked(sheet) = pic else {
                panic!("{name} must decode to StripPicture::Baked");
            };
            assert_eq!(sheet.rgba(), &expected, "{name} (live={wants_live})");
            let strip = strip_from_picture(StripPicture::Baked(sheet), Some(2), (2, 1));
            assert_eq!(strip.live_cram_line(), None);
            assert!(!strip.is_unlined_indexed());
        }
    }
}

#[test]
fn indexed_strip_wrong_mode_and_invalid_input_controls() {
    // 1. Valid 4bpp indexed PNG: uses live CRAM when live+lined, baked when unlit.
    let mut plte = vec![0u8; 16 * 3];
    plte[3..6].copy_from_slice(&[200, 10, 20]);
    let good_idx = raw_png((2, 1), 8, 3, Some(&plte), Some(&[0, 255]), &[0, 1]);
    let pic = decode_strip_picture("good.png", &good_idx, true).unwrap();
    assert!(matches!(pic, StripPicture::Indexed(_)));
    let strip = strip_from_picture(pic, Some(2), (2, 1));
    assert_eq!(strip.live_cram_line(), Some(2));
    assert!(!strip.is_unlined_indexed());

    // 2. Wrong-mode control: opaque index > 15 on a live-indexed strip is refused
    //    (never silently falls back to baked), while transparent index > 15 is allowed
    //    and opaque index > 15 succeeds when baked (!wants_live).
    let wide_plte: Vec<u8> = (0..20u8).flat_map(|i| [i * 10, 5, 9]).collect();
    let over_idx = raw_png((2, 1), 8, 3, Some(&wide_plte), Some(&[0]), &[0, 16]);
    let err = decode_strip_picture("wide.png", &over_idx, true).unwrap_err();
    assert!(err.0.contains("index 16"), "{}", err.0);
    let unlit = decode_strip_picture("wide.png", &over_idx, false).unwrap();
    assert!(matches!(unlit, StripPicture::Indexed(_)));

    let mut trns_transparent_16 = vec![255u8; 17];
    trns_transparent_16[0] = 0;
    trns_transparent_16[16] = 0;
    let safe_transparent = raw_png(
        (2, 1),
        8,
        3,
        Some(&wide_plte),
        Some(&trns_transparent_16),
        &[16, 1],
    );
    assert!(decode_strip_picture("safe16.png", &safe_transparent, true).is_ok());

    // 3. Partial-alpha control on indexed PNG: refused on live CRAM (never falls back
    //    to baked), preserved verbatim in BakedIndexed when !wants_live.
    let partial_idx = raw_png(
        (2, 1),
        8,
        3,
        Some(&[10, 20, 30, 40, 50, 60]),
        Some(&[0, 128]),
        &[0, 1],
    );
    let err = decode_strip_picture("partial_idx.png", &partial_idx, true).unwrap_err();
    assert!(err.0.contains("partial alpha"), "{}", err.0);
    let baked_partial = decode_strip_picture("partial_idx.png", &partial_idx, false).unwrap();
    let StripPicture::BakedIndexed(ref sheet) = baked_partial else {
        panic!("expected BakedIndexed for partial-alpha indexed PNG when !wants_live");
    };
    assert_eq!(sheet.rgba(), &[10, 20, 30, 0, 40, 50, 60, 128]);
    let unlined_partial = strip_from_picture(baked_partial, None, (2, 1));
    assert!(unlined_partial.is_unlined_indexed());
    assert_eq!(unlined_partial.live_cram_line(), None);

    // 4. Out-of-range cram_line >= 4 normalizes to unlined.
    let bad_line = strip_from_picture(
        decode_strip_picture("good.png", &good_idx, false).unwrap(),
        Some(4),
        (2, 1),
    );
    assert!(bad_line.is_unlined_indexed());
    assert_eq!(bad_line.live_cram_line(), None);

    // 5. Corrupt, 16-bit, zero-dimension and bad tRNS/PLTE inputs fail in both modes.
    let sixteen_bit = raw_png((1, 1), 16, 2, None, None, &[0; 6]);
    let zero_dim = raw_png((0, 1), 8, 6, None, None, &[]);
    let bad_rgb_trns = raw_png((1, 1), 8, 2, None, Some(&[1, 2, 3]), &[1, 2, 3]);
    let rgba_trns = raw_png((1, 1), 8, 6, None, Some(&[0]), &[1, 2, 3, 255]);
    let bad_plte = raw_png((1, 1), 8, 3, Some(&[1, 2, 3, 4]), None, &[0]);
    for wants_live in [false, true] {
        assert!(decode_strip_picture("bad.png", b"not png", wants_live).is_err());
        assert!(decode_strip_picture("16.png", &sixteen_bit, wants_live).is_err());
        assert!(decode_strip_picture("zero.png", &zero_dim, wants_live).is_err());
        assert!(decode_strip_picture("trns.png", &bad_rgb_trns, wants_live).is_err());
        assert!(decode_strip_picture("rgba_trns.png", &rgba_trns, wants_live).is_err());
        assert!(decode_strip_picture("plte.png", &bad_plte, wants_live).is_err());
    }
}

#[test]
fn baked_rgba_and_unlined_strips_follow_strict_vs_presentation_and_alpha_rules() {
    let cram = words();
    let mut mutated = cram;
    for word in &mut mutated[32..64] {
        *word ^= 0x0EEE;
    }

    // Baked RGBA 4x2 strip:
    // col 0 transparent, col 1 partial alpha (200, 0, 0, 128), cols 2..4 opaque (12, 34, 56, 255).
    let baked_rgba = Sheet::from_rgba(
        4,
        2,
        vec![
            0, 0, 0, 0, 200, 0, 0, 128, 12, 34, 56, 255, 12, 34, 56, 255, // row 0
            0, 0, 0, 0, 200, 0, 0, 128, 12, 34, 56, 255, 12, 34, 56, 255, // row 1
        ],
    )
    .unwrap();
    // Unlined indexed strip with partial tRNS alpha: col 0 transparent, col 1 partial, cols 2..4 opaque.
    let unlined_partial_bytes = raw_png(
        (4, 2),
        8,
        3,
        Some(&[0, 0, 0, 0, 200, 100, 30, 140, 250]),
        Some(&[0, 128, 255]),
        &[0, 1, 2, 2, 0, 1, 2, 2],
    );
    let unlined_pic = decode_strip_picture("unlined.png", &unlined_partial_bytes, false).unwrap();

    // Lined indexed strip on line 2 (wrong-mode comparison control).
    let lined_bytes = raw_png(
        (4, 2),
        8,
        3,
        Some(&[0, 0, 0, 99, 88, 77]),
        Some(&[0, 255]),
        &[1; 8],
    );
    let lined_pic = decode_strip_picture("lined.png", &lined_bytes, true).unwrap();

    let strips = strips_map(vec![
        (
            "baked_lined",
            strip_from_picture(StripPicture::Baked(baked_rgba.clone()), Some(2), (4, 2)),
        ),
        (
            "baked_unlined",
            strip_from_picture(StripPicture::Baked(baked_rgba), None, (4, 2)),
        ),
        ("unlined_idx", strip_from_picture(unlined_pic, None, (4, 2))),
        ("lined_idx", strip_from_picture(lined_pic, Some(2), (4, 2))),
    ]);

    // 1. Baked RGBA (both lined and unlined) draws identically in Strict `compose`
    //    regardless of CRAM mutations, covering opaque pixels and uncovering partial alpha.
    for sheet_name in ["baked_lined", "baked_unlined"] {
        let sp = sprite(
            FieldObject::Leader,
            sheet_name,
            Some(0),
            Rect::new(10, 39, 4, 2),
        );
        let l1 = compose(
            &test_pictures(),
            (0, 0),
            &cram,
            true,
            std::slice::from_ref(&sp),
            &strips,
        )
        .expect("baked RGBA sprite composes on live map");
        let l2 = compose(
            &test_pictures(),
            (0, 0),
            &mutated,
            true,
            std::slice::from_ref(&sp),
            &strips,
        )
        .expect("baked RGBA sprite composes after CRAM change");

        // Transparent col 0 leaves base visible.
        assert_eq!(l1.pixel(10, 39), Some(cram_rgb(cram[1])));
        // Partial alpha col 1 stays uncovered on row 39, covered by priority overlay on row 40.
        assert_eq!(
            l1.covered(Rect::new(11, 39, 1, 1)),
            Err(Coverage::Uncovered { x: 11, y: 39 })
        );
        assert_eq!(l1.pixel(11, 40), Some(cram_rgb(cram[17])));
        // Opaque cols 2..4 draw exact baked RGB on row 39, invariant across sprite CRAM changes.
        assert_eq!(l1.pixel(12, 39), Some([12, 34, 56]));
        assert_eq!(l2.pixel(12, 39), Some([12, 34, 56]));
        l1.covered(Rect::new(12, 39, 2, 2)).unwrap();
    }

    // 2. Wrong-mode control: lined indexed strip draws live CRAM (not its [99, 88, 77] PLTE)
    //    and changes when CRAM line 2 changes.
    let live_sp = sprite(
        FieldObject::Leader,
        "lined_idx",
        Some(0),
        Rect::new(20, 20, 4, 2),
    );
    let live_a = compose(
        &test_pictures(),
        (0, 0),
        &cram,
        true,
        std::slice::from_ref(&live_sp),
        &strips,
    )
    .unwrap();
    let live_b = compose(
        &test_pictures(),
        (0, 0),
        &mutated,
        true,
        &[live_sp],
        &strips,
    )
    .unwrap();
    assert_eq!(live_a.pixel(20, 20), Some(cram_rgb(cram[33])));
    assert_ne!(live_a.pixel(20, 20), Some([99, 88, 77]));
    assert_eq!(live_b.pixel(20, 20), Some(cram_rgb(mutated[33])));
    assert_ne!(live_a.pixel(20, 20), live_b.pixel(20, 20));

    // 3. Unlined indexed strip on live CRAM: refused in Strict `compose` and `SpriteStrips::draw`,
    //    drawn with baked PLTE + partial tRNS alpha in Presentation `compose_sprites_into`.
    let unlined_sp = sprite(
        FieldObject::Object(0),
        "unlined_idx",
        Some(0),
        Rect::new(4, 4, 4, 2),
    );
    assert!(matches!(
        compose(&test_pictures(), (0, 0), &cram, true, std::slice::from_ref(&unlined_sp), &strips),
        Err(Unsupported::Art(ref msg)) if msg.contains("names no CRAM line")
    ));
    let mut direct_layer = Layer::new();
    assert!(matches!(
        strips.draw(&mut direct_layer, &unlined_sp, &cram, true),
        Err(Unsupported::Art(ref msg)) if msg.contains("names no CRAM line")
    ));

    // When unlit (live = false), direct draw succeeds, covering opaque and uncovering partial.
    strips
        .draw(&mut direct_layer, &unlined_sp, &cram, false)
        .expect("unlined partial-tRNS strip draws when unlit");
    assert_eq!(direct_layer.pixel(6, 4), Some([30, 140, 250]));
    assert_eq!(
        direct_layer.covered(Rect::new(5, 4, 1, 1)),
        Err(Coverage::Uncovered { x: 5, y: 4 })
    );

    // Presentation mode draws the unlined indexed strip's baked RGBA on a live palette.
    let mut plane = TestPlane::filled(16, 16, [0, 0, 200, 255]);
    let mut scratch = Vec::<SpritePixel>::new();
    let pass = SpritePass {
        base_size: (16, 16),
        origin: (0, 0),
        edges: CameraEdges::Clamped,
        words: &cram,
        live: true,
        clip_to_map: true,
        sprites: &[unlined_sp],
        strips: &strips,
        order: None,
        mode: RenderMode::Presentation,
    };
    compose_sprites_into(&mut plane, &pass, &mut scratch)
        .expect("presentation mode draws unlined indexed strip");
    assert_eq!(
        plane.rgba(4, 4),
        [0, 0, 200, 255],
        "transparent col 0 leaves base"
    );
    let mut expected_blend = [0, 0, 200, 255];
    over(&mut expected_blend, [0, 200, 100, 128]);
    assert_eq!(
        plane.rgba(5, 4),
        expected_blend,
        "partial tRNS blends over base"
    );
    assert!(!plane.is_covered(5, 4), "partial alpha stays uncovered");
    assert_eq!(
        plane.rgba(6, 4),
        [30, 140, 250, 255],
        "opaque col draws baked PLTE"
    );
}

#[test]
fn back_to_front_partial_alpha_composes_sprites_over_sprites_and_restores_coverage() {
    let cram = words();
    let solid_blue = Sheet::from_rgba(4, 4, [0, 0, 200, 255].repeat(16)).unwrap();
    let translucent_red = Sheet::from_rgba(4, 4, [200, 0, 0, 128].repeat(16)).unwrap();
    let solid_green = Sheet::from_rgba(4, 4, [0, 220, 0, 255].repeat(16)).unwrap();
    let strips = strips_map(vec![
        (
            "blue",
            strip_from_picture(StripPicture::Baked(solid_blue), None, (4, 4)),
        ),
        (
            "red_half",
            strip_from_picture(StripPicture::Baked(translucent_red), None, (4, 4)),
        ),
        (
            "green",
            strip_from_picture(StripPicture::Baked(solid_green), None, (4, 4)),
        ),
    ]);

    // 1. Partial-alpha front sprite (feet_y 10) blends over opaque back sprite (feet_y 8),
    //    NOT over the base colour [0, 200, 0, 255].
    let back = sprite(
        FieldObject::Object(0),
        "blue",
        Some(0),
        Rect::new(4, 4, 4, 4),
    );
    let front_half = sprite(
        FieldObject::Leader,
        "red_half",
        Some(0),
        Rect::new(4, 6, 4, 4),
    );
    let mut plane = TestPlane::filled(16, 16, [0, 200, 0, 255]);
    let mut scratch = Vec::new();
    let pass = SpritePass {
        base_size: (16, 16),
        origin: (0, 0),
        edges: CameraEdges::Clamped,
        words: &cram,
        live: true,
        clip_to_map: true,
        sprites: &[front_half.clone(), back.clone()],
        strips: &strips,
        order: None,
        mode: RenderMode::Strict,
    };
    compose_sprites_into(&mut plane, &pass, &mut scratch).unwrap();
    let mut over_blue = [0, 0, 200, 255];
    over(&mut over_blue, [200, 0, 0, 128]);
    let mut over_base = [0, 200, 0, 255];
    over(&mut over_base, [200, 0, 0, 128]);
    assert_eq!(plane.rgba(5, 5), [0, 0, 200, 255], "back sprite only");
    assert!(plane.is_covered(5, 5));
    assert_eq!(
        plane.rgba(5, 7),
        over_blue,
        "front partial blends over back sprite"
    );
    assert!(
        !plane.is_covered(5, 7),
        "partial-alpha overlap stays uncovered"
    );
    assert_eq!(
        plane.rgba(5, 9),
        over_base,
        "front partial blends over base below back"
    );
    assert!(!plane.is_covered(5, 9));

    // 2. Opaque frontmost sprite (feet_y 12) over partial-alpha middle sprite restores coverage.
    let top_opaque = sprite(
        FieldObject::Follower(1),
        "green",
        Some(0),
        Rect::new(4, 8, 4, 4),
    );
    let mut plane2 = TestPlane::filled(16, 16, [0, 200, 0, 255]);
    let pass2 = SpritePass {
        base_size: (16, 16),
        origin: (0, 0),
        edges: CameraEdges::Clamped,
        words: &cram,
        live: true,
        clip_to_map: true,
        sprites: &[top_opaque, front_half, back],
        strips: &strips,
        order: None,
        mode: RenderMode::Strict,
    };
    compose_sprites_into(&mut plane2, &pass2, &mut scratch).unwrap();
    assert_eq!(plane2.rgba(5, 9), [0, 220, 0, 255]);
    assert!(
        plane2.is_covered(5, 9),
        "opaque sprite strictly in front restores coverage over partial sprite"
    );

    // 3. Partial-alpha higher-tier sprite over an ambiguous equal-feet-Y tie stays uncovered
    //    (in Strict it zeroes; in Presentation it preserves a blended pixel while uncovered).
    let tie_a = sprite(FieldObject::Leader, "blue", Some(0), Rect::new(4, 4, 4, 4));
    let tie_b = sprite(
        FieldObject::Object(0),
        "green",
        Some(0),
        Rect::new(4, 4, 4, 4),
    );
    let front_partial = sprite(
        FieldObject::Object(1),
        "red_half",
        Some(0),
        Rect::new(4, 5, 4, 4),
    );
    for mode in [RenderMode::Strict, RenderMode::Presentation] {
        let mut p = TestPlane::filled(16, 16, [10, 20, 30, 255]);
        let pass = SpritePass {
            base_size: (16, 16),
            origin: (0, 0),
            edges: CameraEdges::Clamped,
            words: &cram,
            live: true,
            clip_to_map: true,
            sprites: &[tie_a.clone(), tie_b.clone(), front_partial.clone()],
            strips: &strips,
            order: None,
            mode,
        };
        compose_sprites_into(&mut p, &pass, &mut scratch).unwrap();
        assert!(
            !p.is_covered(5, 6),
            "{mode:?}: partial over tie stays uncovered"
        );
        if mode == RenderMode::Strict {
            assert_eq!(p.rgba(5, 6), [0, 0, 0, 0]);
        } else {
            assert_eq!(p.rgba(5, 6)[3], 255);
        }
    }
}
