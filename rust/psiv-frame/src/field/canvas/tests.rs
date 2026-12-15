use std::collections::BTreeSet;

use psiv_core::palette::PALETTE_WORDS;
use psiv_core::{Camera, CameraBounds, CameraEdges};
use psiv_data::PackOverlay;
use psiv_pack::png;

use super::atlas::CompactAtlas;
use super::budget::FieldCanvasBudget;
use super::picture::{DecodePictureRequest, PictureStorageKind, WindowRect, decode_cached_picture};
use super::{FieldCanvas, FieldViewport, RgbaPlane};
use crate::field::strips::{SpritePass, compose_sprites_into};
use crate::field::{
    FieldObject, FieldSprite, RenderMode, SpriteStrips, SpriteViewport, viewport_rect,
    wrapping_sprite_aliases_on_viewport,
};
use crate::frame::{Coverage, FieldTarget, HEIGHT, Rect, WIDTH};
use crate::map::{MapImageSource, MapPicture, TileBlit, draw_picture_in};
use crate::png_support::RawPng;
use crate::software::Unsupported;

fn strict_rect(
    object: FieldObject,
    camera: &Camera,
    viewport: SpriteViewport,
    origin: (i32, i32),
    anchor: (i32, i32),
    size: (i32, i32),
) -> Result<Rect, Unsupported> {
    viewport_rect(
        object,
        camera,
        viewport,
        origin,
        anchor,
        size,
        RenderMode::Strict,
    )
    .map(|(rect, _)| rect)
}

#[test]
fn viewport_accepts_native_and_widescreen_guard_and_refuses_out_of_range() {
    let native = FieldViewport::native((12, -4));
    assert_eq!(native.origin(), (12, -4));
    assert_eq!(native.width(), WIDTH);
    assert_eq!(native.height(), HEIGHT);
    assert_eq!(
        native.bounds(),
        Rect::new(0, 0, WIDTH as i32, HEIGHT as i32)
    );

    let max = FieldViewport::new(
        (-48, -8),
        FieldViewport::MAX_WIDTH,
        FieldViewport::MAX_HEIGHT,
    )
    .expect("416x241 widescreen + smooth-camera guard viewport fits");
    assert_eq!(max.width(), 416);
    assert_eq!(max.height(), 241);

    assert!(FieldViewport::new((0, 0), 1, 1).is_some());
    for (w, h) in [
        (0, 224),
        (320, 0),
        (FieldViewport::MAX_WIDTH + 1, 224),
        (320, FieldViewport::MAX_HEIGHT + 1),
    ] {
        assert_eq!(FieldViewport::new((0, 0), w, h), None, "size {w}x{h}");
    }
}

#[test]
fn rgba_plane_blends_partial_alpha_conservatively_and_matches_layer_conversion() {
    let mut plane = RgbaPlane::default();
    plane.resize_clear(WIDTH, HEIGHT);

    plane.put_rgb(10, 20, [0, 0, 200]);
    assert_eq!(plane.pixel(10, 20), Some([0, 0, 200]));
    assert_eq!(plane.pixel_rgba(10, 20), Some([0, 0, 200, 255]));
    plane.covered(Rect::new(10, 20, 1, 1)).unwrap();

    // Transparent pixel leaves base and coverage intact.
    plane.put_rgba(10, 20, [255, 255, 255, 0]);
    assert_eq!(plane.pixel_rgba(10, 20), Some([0, 0, 200, 255]));
    plane.covered(Rect::new(10, 20, 1, 1)).unwrap();

    // Partial alpha blends straight-alpha in RGBA8 while dropping coverage.
    plane.put_rgba(10, 20, [200, 100, 0, 128]);
    let blended = plane.pixel_rgba(10, 20).unwrap();
    assert_eq!(blended[3], 255);
    assert!(
        blended[0] > 90 && blended[0] < 110,
        "blended r={}",
        blended[0]
    );
    assert!(
        blended[2] > 90 && blended[2] < 110,
        "blended b={}",
        blended[2]
    );
    assert_eq!(
        plane.covered(Rect::new(10, 20, 1, 1)),
        Err(Coverage::Uncovered { x: 10, y: 20 })
    );
    assert_eq!(plane.pixel(10, 20), Some([0, 0, 0]));
    let layer = plane.to_layer().expect("native 320x224 converts to Layer");
    assert_eq!(
        layer.covered(Rect::new(10, 20, 1, 1)),
        Err(Coverage::Uncovered { x: 10, y: 20 })
    );

    // Opaque priority overlay restores coverage and exact RGB.
    plane.put_rgb(10, 20, [12, 34, 56]);
    plane.covered(Rect::new(10, 20, 1, 1)).unwrap();
    assert_eq!(plane.pixel(10, 20), Some([12, 34, 56]));
    assert_eq!(plane.to_layer().unwrap().pixel(10, 20), Some([12, 34, 56]));

    // Uncover clears both RGBA and coverage.
    plane.uncover(10, 20);
    assert_eq!(plane.pixel_rgba(10, 20), Some([0, 0, 0, 0]));
    assert_eq!(
        plane.covered(Rect::new(10, 20, 1, 1)),
        Err(Coverage::Uncovered { x: 10, y: 20 })
    );

    // Non-native viewport never pretends to be a 320x224 Layer.
    plane.resize_clear(400, 226);
    assert!(plane.to_layer().is_none());
}

#[test]
fn wrapping_sprite_alias_check_catches_widened_viewport_and_arbitrary_shifts() {
    let torus = CameraBounds {
        width: 512,
        height: 512,
        edges: CameraEdges::Wrapping,
    };
    // At x = 860 on a 512-wide torus, x - 512 = 348: outside 320px native,
    // inside 400px widescreen!
    let rect = Rect::new(860, 40, 16, 32);
    assert!(!wrapping_sprite_aliases_on_viewport(
        rect,
        torus,
        (WIDTH, HEIGHT)
    ));
    assert!(wrapping_sprite_aliases_on_viewport(rect, torus, (400, 226)));

    // Arbitrary multi-period shift (2 * 512 = 1024) still caught.
    let far = Rect::new(1030, 40, 16, 32);
    assert!(wrapping_sprite_aliases_on_viewport(
        far,
        torus,
        (WIDTH, HEIGHT)
    ));

    // Interior sprite with no alias in viewport passes cleanly.
    let interior = Rect::new(100, 100, 16, 32);
    assert!(!wrapping_sprite_aliases_on_viewport(
        interior,
        torus,
        (400, 226)
    ));
}

#[test]
fn viewport_rect_places_all_four_wrapping_seams_preserves_native_and_refuses_true_aliasing() {
    let torus = CameraBounds {
        width: 448,
        height: 320,
        edges: CameraEdges::Wrapping,
    };
    let mut camera = Camera::new(torus);
    camera.set_position(8, 8);
    let origin = (8, 24);
    let size = (16, 24);

    // 1. Left seam guard (viewport origin x = -32 covers [416..448) U [0..368)).
    let wide_left = SpriteViewport {
        origin: (-32, 7),
        width: 400,
        height: 226,
    };
    assert_eq!(
        strict_rect(
            FieldObject::Object(0),
            &camera,
            wide_left,
            origin,
            (432, 112),
            size
        ),
        Ok(Rect::new(8, 81, 16, 24))
    );
    // Straddling the left wrapped map seam x = 0/448 (map rect [440..448) U [0..8)).
    assert_eq!(
        strict_rect(
            FieldObject::Object(0),
            &camera,
            wide_left,
            origin,
            (0, 112),
            size
        ),
        Ok(Rect::new(24, 81, 16, 24))
    );
    // Straddling the left viewport edge across the seam (map rect [410..426) -> x = -6).
    assert_eq!(
        strict_rect(
            FieldObject::Object(0),
            &camera,
            wide_left,
            origin,
            (418, 112),
            size
        ),
        Ok(Rect::new(-6, 81, 16, 24))
    );

    // 2. Right seam guard on a 416x320 torus where anchor x = 40 >= cam_x / 2 = 32
    // (old screen_frame_top_left does not wrap it).
    let right_torus = CameraBounds {
        width: 416,
        height: 320,
        edges: CameraEdges::Wrapping,
    };
    let mut right_cam = Camera::new(right_torus);
    right_cam.set_position(64, 24);
    let wide_right = SpriteViewport {
        origin: (64, 23),
        width: 400,
        height: 226,
    };
    assert_eq!(
        strict_rect(
            FieldObject::Object(0),
            &right_cam,
            wide_right,
            origin,
            (40, 112),
            size
        ),
        Ok(Rect::new(384, 65, 16, 24))
    );
    // Straddling the right viewport edge across the seam (map rect [40..56) -> x = 392).
    assert_eq!(
        strict_rect(
            FieldObject::Object(0),
            &right_cam,
            wide_right,
            origin,
            (48, 112),
            size
        ),
        Ok(Rect::new(392, 65, 16, 24))
    );

    // 3. Top seam guard (origin y = -24 covers [296..320) U [0..202)), anchor y = 304 >= cam_y/2.
    let wide_top = SpriteViewport {
        origin: (8, -24),
        width: 400,
        height: 226,
    };
    assert_eq!(
        strict_rect(
            FieldObject::Object(0),
            &camera,
            wide_top,
            origin,
            (100, 304),
            size
        ),
        Ok(Rect::new(84, -16, 16, 24))
    );

    // 4. Bottom seam guard on a 448x256 torus where anchor y = 48 >= cam_y/2 = 32.
    let bottom_torus = CameraBounds {
        width: 448,
        height: 256,
        edges: CameraEdges::Wrapping,
    };
    let mut bottom_cam = Camera::new(bottom_torus);
    bottom_cam.set_position(8, 64);
    let wide_bottom = SpriteViewport {
        origin: (8, 64),
        width: 400,
        height: 226,
    };
    assert_eq!(
        strict_rect(
            FieldObject::Object(0),
            &bottom_cam,
            wide_bottom,
            origin,
            (100, 48),
            size
        ),
        Ok(Rect::new(84, 216, 16, 24))
    );

    // 5. Native 320x224 at exact camera position preserves retail seam-test refusal.
    let mut zero_cam = Camera::new(torus);
    zero_cam.set_position(0, 24);
    assert!(matches!(
        strict_rect(
            FieldObject::Object(0),
            &zero_cam,
            SpriteViewport::native((0, 24)),
            origin,
            (444, 112),
            size
        ),
        Err(Unsupported::Sprite(ref msg)) if msg.contains("straddling the wrapping seam")
    ));

    // 6. True horizontal aliasing (384px torus with 384px viewport, sprite straddles x = 0).
    let tight_x = CameraBounds {
        width: 384,
        height: 320,
        edges: CameraEdges::Wrapping,
    };
    let mut tight_x_cam = Camera::new(tight_x);
    tight_x_cam.set_position(0, 24);
    assert!(matches!(
        strict_rect(
            FieldObject::Object(0),
            &tight_x_cam,
            SpriteViewport {
                origin: (0, 23),
                width: 384,
                height: 226,
            },
            origin,
            (0, 112),
            size
        ),
        Err(Unsupported::Sprite(ref msg)) if msg.contains("aliases across the wrapping seam")
    ));

    // 7. True vertical aliasing (224px torus height with 224px viewport, sprite straddles y = 0).
    let tight_y = CameraBounds {
        width: 448,
        height: 224,
        edges: CameraEdges::Wrapping,
    };
    let mut tight_y_cam = Camera::new(tight_y);
    tight_y_cam.set_position(0, 0);
    assert!(matches!(
        strict_rect(
            FieldObject::Object(0),
            &tight_y_cam,
            SpriteViewport {
                origin: (-40, 0),
                width: 400,
                height: 224,
            },
            origin,
            (100, 16),
            size
        ),
        Err(Unsupported::Sprite(ref msg)) if msg.contains("aliases across the wrapping seam")
    ));

    // 8. Extreme wrapping origin wraps cleanly modulo torus period without overflow.
    let extreme_origin = (i32::MIN, i32::MAX);
    let canon_origin = (
        i64::from(extreme_origin.0).rem_euclid(448) as i32,
        i64::from(extreme_origin.1).rem_euclid(320) as i32,
    );
    assert_eq!(
        strict_rect(
            FieldObject::Object(0),
            &camera,
            SpriteViewport {
                origin: extreme_origin,
                width: 400,
                height: 226,
            },
            origin,
            (100, 112),
            size
        ),
        strict_rect(
            FieldObject::Object(0),
            &camera,
            SpriteViewport {
                origin: canon_origin,
                width: 400,
                height: 226,
            },
            origin,
            (100, 112),
            size
        )
    );
}

#[test]
fn presentation_mode_places_native_wrapping_seam_without_refusal_and_keeps_strict_refusal() {
    let torus = CameraBounds {
        width: 4096,
        height: 4096,
        edges: CameraEdges::Wrapping,
    };
    let mut camera = Camera::new(torus);
    camera.set_position(0, 100);
    let native = SpriteViewport::native((0, 100));
    let origin = (8, 24);
    let size = (24, 32);

    assert!(matches!(
        viewport_rect(
            FieldObject::Object(0),
            &camera,
            native,
            origin,
            (4092, 180),
            size,
            RenderMode::Strict,
        ),
        Err(Unsupported::Sprite(ref msg)) if msg.contains("straddling the wrapping seam")
    ));
    assert_eq!(
        viewport_rect(
            FieldObject::Object(0),
            &camera,
            native,
            origin,
            (4092, 180),
            size,
            RenderMode::Presentation,
        ),
        Ok((Rect::new(-12, 56, 24, 32), true))
    );
}

#[test]
fn presentation_mode_withheld_sprite_does_not_zero_map_rgba_pixels() {
    let mut plane = RgbaPlane::default();
    plane.resize_clear(32, 32);
    for y in 0..32 {
        for x in 0..32 {
            plane.put_rgb(x, y, [10, 20, 30]);
        }
    }
    let sprites = vec![FieldSprite {
        object: FieldObject::Object(0),
        sheet: "npc".to_owned(),
        frame: None,
        rect: Rect::new(4, 4, 8, 8),
    }];
    let strips = SpriteStrips::new();
    let words = [0u16; PALETTE_WORDS];
    let mut scratch = Vec::new();
    let pass = SpritePass {
        base_size: (32, 32),
        origin: (0, 0),
        edges: CameraEdges::Clamped,
        words: &words,
        live: false,
        clip_to_map: true,
        sprites: &sprites,
        strips: &strips,
        order: None,
        mode: RenderMode::Presentation,
    };
    compose_sprites_into(&mut plane, &pass, &mut scratch).expect("presentation pass succeeds");
    // RGBA map pixels stay intact in live presentation while strict coverage drops.
    assert_eq!(plane.pixel_rgba(6, 6), Some([10, 20, 30, 255]));
    assert_eq!(
        plane.covered(Rect::new(6, 6, 1, 1)),
        Err(Coverage::Uncovered { x: 6, y: 6 })
    );
}

#[test]
fn budget_validation_rejects_undersized_and_overflowing_ceilings() {
    assert!(FieldCanvasBudget::DEFAULT.is_valid());
    assert_eq!(FieldCanvas::default().budget(), FieldCanvasBudget::DEFAULT);

    // Negative controls: smaller than one 400x226 RGBA viewport or map < 2 * plane.
    for bad in [
        FieldCanvasBudget {
            plane_picture_max_bytes: FieldCanvasBudget::MIN_PLANE_BYTES - 1,
            ..FieldCanvasBudget::DEFAULT
        },
        FieldCanvasBudget {
            plane_picture_max_bytes: FieldCanvasBudget::MIN_PLANE_BYTES,
            map_cache_max_bytes: FieldCanvasBudget::MIN_PLANE_BYTES * 2 - 1,
            ..FieldCanvasBudget::DEFAULT
        },
        FieldCanvasBudget {
            plane_picture_max_bytes: usize::MAX,
            map_cache_max_bytes: usize::MAX,
            ..FieldCanvasBudget::DEFAULT
        },
    ] {
        assert!(!bad.is_valid(), "must reject {bad:?}");
        assert!(FieldCanvas::with_budget(bad).is_none());
    }

    let min_valid = FieldCanvasBudget {
        plane_picture_max_bytes: FieldCanvasBudget::MIN_PLANE_BYTES,
        map_cache_max_bytes: FieldCanvasBudget::MIN_PLANE_BYTES * 2,
        strip_cache_max_bytes: 0,
        strip_cache_max_entries: 0,
    };
    assert!(min_valid.is_valid());
    let canvas = FieldCanvas::with_budget(min_valid).expect("minimum valid budget accepted");
    assert_eq!(canvas.budget(), min_valid);
}

#[test]
fn window_rect_plan_and_containment_handle_clamped_wrapping_and_extreme_origins() {
    let budget = FieldCanvasBudget::DEFAULT.plane_picture_max_bytes;
    let vp_wide = FieldViewport::new((4000, 4050), 400, 226).unwrap();

    // 4096x4096 indexed (1 B/px): balanced >300px margin around 400x226 seam.
    let idx_win = WindowRect::plan(4096, 4096, 1, budget, vp_wide, CameraEdges::Wrapping);
    assert!(idx_win.width * idx_win.height <= budget);
    assert!(idx_win.covers(4096, 4096, vp_wide, CameraEdges::Wrapping));
    // Stepping inside margin hits; stepping past margin misses on both axes.
    assert!(idx_win.covers(
        4096,
        4096,
        FieldViewport::new((4000 + 200, 4050 + 200), 400, 226).unwrap(),
        CameraEdges::Wrapping
    ));
    assert!(!idx_win.covers(
        4096,
        4096,
        FieldViewport::new((4000 + 400, 4050), 400, 226).unwrap(),
        CameraEdges::Wrapping
    ));
    assert!(!idx_win.covers(
        4096,
        4096,
        FieldViewport::new((4000, 4050 - 400), 400, 226).unwrap(),
        CameraEdges::Wrapping
    ));

    // 4096x4096 baked RGBA (4 B/px): strictly <= 1 MiB with ~100px margin.
    let rgba_win = WindowRect::plan(4096, 4096, 4, budget, vp_wide, CameraEdges::Wrapping);
    assert!(rgba_win.width * rgba_win.height * 4 <= budget);
    assert!(rgba_win.covers(4096, 4096, vp_wide, CameraEdges::Wrapping));
    assert!(rgba_win.covers(
        4096,
        4096,
        FieldViewport::new((4000 + 80, 4050 + 80), 400, 226).unwrap(),
        CameraEdges::Wrapping
    ));
    assert!(!rgba_win.covers(
        4096,
        4096,
        FieldViewport::new((4000 + 150, 4050), 400, 226).unwrap(),
        CameraEdges::Wrapping
    ));

    // Clamped extreme offscreen origins never panic and are trivially covered.
    let clamped_win = WindowRect::plan(
        4096,
        4096,
        4,
        FieldCanvasBudget::MIN_PLANE_BYTES,
        FieldViewport::native((i32::MIN, i32::MAX)),
        CameraEdges::Clamped,
    );
    assert!(clamped_win.width * clamped_win.height * 4 <= FieldCanvasBudget::MIN_PLANE_BYTES);
    assert!(clamped_win.covers(
        4096,
        4096,
        FieldViewport::native((i32::MIN, i32::MAX)),
        CameraEdges::Clamped
    ));
    // Extreme wrapping origins wrap cleanly modulo full dimensions.
    let extreme_wrap = FieldViewport::new((i32::MIN, i32::MAX), 400, 226).unwrap();
    let wrap_ext = WindowRect::plan(4096, 4096, 4, budget, extreme_wrap, CameraEdges::Wrapping);
    assert!(wrap_ext.covers(4096, 4096, extreme_wrap, CameraEdges::Wrapping));
}

#[test]
fn decode_cached_picture_selects_full_tiled_or_windowed_and_validates_offscreen_pixels() {
    let words: [u16; PALETTE_WORDS] =
        std::array::from_fn(|i| ((i as u16 & 7) << 1) | (((i as u16 >> 3) & 7) << 5));
    let palette: Vec<[u8; 3]> = (0..32u8).map(|i| [i, i * 3, 255 - i * 4]).collect();

    // 1. Tile-structured 4096x4096 indexed board -> Tiled storage well below 1 MiB.
    let mut tile_board = vec![0u8; 4096 * 4096];
    for y in 0..4096usize {
        let ty = y / 16;
        let row = y * 4096;
        for x in 0..4096usize {
            let tx = x / 16;
            tile_board[row + x] = if (x % 16 == 0) && (y % 16 == 0) {
                0
            } else {
                ((tx + 3 * ty) % 31 + 1) as u8
            };
        }
    }
    let board_png = png::encode_indexed(4096, 4096, &tile_board, &palette, &[0]).unwrap();
    drop(tile_board);

    let seam_vp = FieldViewport::new((4000, 4020), 400, 226).unwrap();
    let tiled = decode_cached_picture(DecodePictureRequest {
        source: MapImageSource::Rewrite,
        path: "board.png",
        data: &board_png,
        expected_indexed: None,
        mode_mismatch_error: "mismatch",
        patch_atlas: None,
        patch_blits: &[],
        viewport: seam_vp,
        edges: CameraEdges::Wrapping,
        plane_budget: FieldCanvasBudget::DEFAULT.plane_picture_max_bytes,
        allow_tiling: true,
    })
    .expect("4096x4096 tiled board decodes");
    assert_eq!((tiled.width(), tiled.height()), (4096, 4096));
    assert_eq!(tiled.storage_kind(), PictureStorageKind::Tiled);
    assert!(
        tiled.byte_size() < 256 * 1024,
        "4096x4096 tiled board took {} bytes (expected < 256 KiB)",
        tiled.byte_size()
    );
    let mut plane = RgbaPlane::default();
    plane.resize_clear(400, 226);
    tiled.draw_into(&mut plane, seam_vp.origin(), CameraEdges::Wrapping, &words);
    // Check pixels across both sides of the wrapping corner seam.
    let live = crate::map::map_palette(&words);
    for (sx, sy) in [(0usize, 0usize), (95, 75), (96, 76), (399, 225)] {
        let mx = (4000 + sx) % 4096;
        let my = (4020 + sy) % 4096;
        if mx % 16 == 0 && my % 16 == 0 {
            assert_eq!(plane.pixel_rgba(sx, sy), Some([0, 0, 0, 0]));
        } else {
            let slot = (mx / 16 + 3 * (my / 16)) % 31 + 1;
            assert_eq!(plane.pixel(sx, sy), Some(live[slot]));
        }
    }

    // 2. Incompressible 1024x1024 baked RGBA board (4 MiB raw, every 16x16 tile unique)
    //    -> aborts tiling mid-stream and produces Windowed storage <= 1 MiB matching MapPicture.
    let mut rgba = vec![0u8; 1024 * 1024 * 4];
    for y in 0..1024usize {
        for x in 0..1024usize {
            let at = (y * 1024 + x) * 4;
            let h = (x.wrapping_mul(73) ^ y.wrapping_mul(151) ^ (x / 16).wrapping_mul(37)) as u8;
            let a = if (x + y) % 19 == 0 { 128 } else { 255 };
            rgba[at..at + 4].copy_from_slice(&[h, (x & 0xFF) as u8, (y & 0xFF) as u8, a]);
        }
    }
    let noisy_png = RawPng {
        width: 1024,
        height: 1024,
        depth: 8,
        colour: 6,
        plte: None,
        trns: None,
        pixels: &rgba,
    }
    .encode();
    drop(rgba);

    let noisy_vp = FieldViewport::new((900, 950), 400, 226).unwrap();
    let windowed = decode_cached_picture(DecodePictureRequest {
        source: MapImageSource::Baked,
        path: "noisy.png",
        data: &noisy_png,
        expected_indexed: None,
        mode_mismatch_error: "mismatch",
        patch_atlas: None,
        patch_blits: &[],
        viewport: noisy_vp,
        edges: CameraEdges::Wrapping,
        plane_budget: FieldCanvasBudget::DEFAULT.plane_picture_max_bytes,
        allow_tiling: true,
    })
    .expect("incompressible baked board falls back to bounded window");
    assert_eq!((windowed.width(), windowed.height()), (1024, 1024));
    assert_eq!(windowed.storage_kind(), PictureStorageKind::Windowed);
    assert!(windowed.byte_size() <= FieldCanvasBudget::DEFAULT.plane_picture_max_bytes);

    let reference = MapPicture::decode(MapImageSource::Baked, "noisy.png", &noisy_png).unwrap();
    let mut got_plane = RgbaPlane::default();
    got_plane.resize_clear(400, 226);
    windowed.draw_into(
        &mut got_plane,
        noisy_vp.origin(),
        CameraEdges::Wrapping,
        &words,
    );
    let mut ref_plane = RgbaPlane::default();
    ref_plane.resize_clear(400, 226);
    draw_picture_in(
        &reference,
        &mut ref_plane,
        noisy_vp.origin(),
        CameraEdges::Wrapping,
        &words,
    );
    assert_eq!(got_plane.rgba, ref_plane.rgba);
    assert_eq!(got_plane.rgb(), ref_plane.rgb());

    // 3. Negative control: an out-of-range CRAM index OUTSIDE the cropped window
    //    (at row 1023 while viewport is at row 0) MUST still be refused!
    let mut wide_pal: Vec<[u8; 3]> = (0..40u8).map(|i| [i, 0, 0]).collect();
    wide_pal[35] = [35, 0, 0];
    let mut bad_pixels = vec![1u8; 1024 * 1024];
    bad_pixels[1023 * 1024 + 500] = 35;
    let bad_png = png::encode_indexed(1024, 1024, &bad_pixels, &wide_pal, &[0]).unwrap();
    let err = decode_cached_picture(DecodePictureRequest {
        source: MapImageSource::Rewrite,
        path: "bad.png",
        data: &bad_png,
        expected_indexed: None,
        mode_mismatch_error: "mismatch",
        patch_atlas: None,
        patch_blits: &[],
        viewport: FieldViewport::native((0, 0)),
        edges: CameraEdges::Clamped,
        plane_budget: FieldCanvasBudget::MIN_PLANE_BYTES,
        allow_tiling: true,
    })
    .err()
    .expect("off-window invalid CRAM slot must still be refused");
    assert!(err.0.contains("index 35"), "{err}");
}

#[test]
fn tight_valid_budget_has_zero_atlas_spare_and_sparse_atlas_merges_with_lru_cap() {
    let tight = FieldCanvasBudget {
        plane_picture_max_bytes: 512 * 1024,
        map_cache_max_bytes: 1024 * 1024,
        ..FieldCanvasBudget::DEFAULT
    };
    assert!(tight.is_valid());
    assert_eq!(tight.atlas_max_bytes(), 0);

    // Wide baked RGBA belt atlas (2560x16x4 = 163_840 B > 128 KiB DEFAULT atlas cap)
    // forces AtlasStorage::Tiles. Paint distinct colours in tiles at x=0, 16, 32.
    let scratch = psiv_testkit::scratch_dir("canvas-sparse-atlas-lru");
    let mut pixels = vec![0u8; 2560 * 16 * 4];
    for (tile_idx, rgb) in [
        (0usize, [10u8, 200, 30]),
        (1, [200, 30, 220]),
        (2, [30, 80, 240]),
    ] {
        for y in 0..16usize {
            for x in 0..16usize {
                let at = (y * 2560 + tile_idx * 16 + x) * 4;
                pixels[at..at + 4].copy_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
            }
        }
    }
    let atlas_png = RawPng {
        width: 2560,
        height: 16,
        depth: 8,
        colour: 6,
        plte: None,
        trns: None,
        pixels: &pixels,
    }
    .encode();
    std::fs::write(scratch.join("belts.png"), atlas_png).unwrap();
    let pack = PackOverlay::base(scratch.path());

    let blit = |source_x: i32| TileBlit {
        source_x,
        x: 0,
        y: 0,
        edge: 16,
    };
    let tile_bytes = 16 * 16 * 4;
    let two_tile_cap = 2 * tile_bytes;

    let set0: BTreeSet<i32> = [0].into();
    let mut atlas = CompactAtlas::read(
        &pack,
        None,
        "belts.png",
        false,
        16,
        Some(&set0),
        two_tile_cap,
    )
    .unwrap();
    atlas.touch_blits(&[blit(0)], 1);
    assert_eq!(atlas.sparse_tile_count(), Some(1));
    assert_eq!(atlas.byte_size(), tile_bytes);

    // Merging a second disjoint tile accumulates both without discarding tile 0.
    let set16: BTreeSet<i32> = [16].into();
    let incoming16 = CompactAtlas::read(
        &pack,
        None,
        "belts.png",
        false,
        16,
        Some(&set16),
        two_tile_cap,
    )
    .unwrap();
    assert!(
        atlas
            .merge_sparse(incoming16, &set16, 2, two_tile_cap)
            .is_ok(),
        "sparse tiles merge"
    );
    assert_eq!(atlas.sparse_tile_count(), Some(2));
    assert_eq!(atlas.byte_size(), two_tile_cap);
    assert!(atlas.covers_blits(&[blit(0)]));
    assert!(atlas.covers_blits(&[blit(16)]));

    // Refresh tile 0 at tick 3, then merge tile 32 at tick 4: tile 16 (LRU) evicts.
    atlas.touch_blits(&[blit(0)], 3);
    let set32: BTreeSet<i32> = [32].into();
    let incoming32 = CompactAtlas::read(
        &pack,
        None,
        "belts.png",
        false,
        16,
        Some(&set32),
        two_tile_cap,
    )
    .unwrap();
    assert!(
        atlas
            .merge_sparse(incoming32, &set32, 4, two_tile_cap)
            .is_ok(),
        "sparse tiles merge with LRU eviction"
    );
    assert_eq!(atlas.sparse_tile_count(), Some(2));
    assert!(atlas.byte_size() <= two_tile_cap);
    assert!(atlas.covers_blits(&[blit(0)]));
    assert!(atlas.covers_blits(&[blit(32)]));
    assert!(!atlas.covers_blits(&[blit(16)]));
}

#[test]
fn decode_cached_picture_skips_tiling_when_disallowed_and_window_intersects_rect() {
    let words: [u16; PALETTE_WORDS] =
        std::array::from_fn(|i| ((i as u16 & 7) << 1) | (((i as u16 >> 3) & 7) << 5));
    let palette: Vec<[u8; 3]> = (0..32u8).map(|i| [i, i * 4, 255 - i * 3]).collect();

    // 1024x1024 indexed board (1 MiB raw > MIN_PLANE_BYTES) with 31 repeating tiles:
    // fits in Tiled when allow_tiling == true, but MUST skip tiling when allow_tiling == false.
    let mut pixels = vec![0u8; 1024 * 1024];
    for y in 0..1024usize {
        for x in 0..1024usize {
            pixels[y * 1024 + x] = ((x / 16 + 5 * (y / 16)) % 31 + 1) as u8;
        }
    }
    let board_png = png::encode_indexed(1024, 1024, &pixels, &palette, &[0]).unwrap();
    let vp = FieldViewport::new((900, 950), 400, 226).unwrap();

    let tiled = decode_cached_picture(DecodePictureRequest {
        source: MapImageSource::Rewrite,
        path: "compressible.png",
        data: &board_png,
        expected_indexed: None,
        mode_mismatch_error: "mismatch",
        patch_atlas: None,
        patch_blits: &[],
        viewport: vp,
        edges: CameraEdges::Wrapping,
        plane_budget: FieldCanvasBudget::MIN_PLANE_BYTES,
        allow_tiling: true,
    })
    .unwrap();
    assert_eq!(tiled.storage_kind(), PictureStorageKind::Tiled);

    let skipped = decode_cached_picture(DecodePictureRequest {
        source: MapImageSource::Rewrite,
        path: "compressible.png",
        data: &board_png,
        expected_indexed: None,
        mode_mismatch_error: "mismatch",
        patch_atlas: None,
        patch_blits: &[],
        viewport: vp,
        edges: CameraEdges::Wrapping,
        plane_budget: FieldCanvasBudget::MIN_PLANE_BYTES,
        allow_tiling: false,
    })
    .unwrap();
    assert_eq!(skipped.storage_kind(), PictureStorageKind::Windowed);
    assert!(skipped.byte_size() <= FieldCanvasBudget::MIN_PLANE_BYTES);

    let reference =
        MapPicture::decode(MapImageSource::Rewrite, "compressible.png", &board_png).unwrap();
    let mut got_plane = RgbaPlane::default();
    got_plane.resize_clear(400, 226);
    skipped.draw_into(&mut got_plane, vp.origin(), CameraEdges::Wrapping, &words);
    let mut ref_plane = RgbaPlane::default();
    ref_plane.resize_clear(400, 226);
    draw_picture_in(
        &reference,
        &mut ref_plane,
        vp.origin(),
        CameraEdges::Wrapping,
        &words,
    );
    assert_eq!(got_plane.rgba, ref_plane.rgba);

    // Wrapping and non-wrapping window intersection checks.
    let wrap_win = WindowRect {
        x: 900,
        y: 950,
        width: 300,
        height: 200,
    };
    assert!(wrap_win.intersects_rect(1024, 1024, 0, 0, 32, 32));
    assert!(wrap_win.intersects_rect(1024, 1024, 960, 960, 32, 32));
    assert!(!wrap_win.intersects_rect(1024, 1024, 400, 400, 32, 32));
    assert!(!wrap_win.intersects_rect(1024, 1024, 200, 0, 32, 32));
}

#[test]
fn picture_shows_through_clear_pixels_but_never_through_undetermined_ones() {
    // All four samples start clear. Uncertain samples can have the same
    // RGBA as a clear one, or a colour, if only the drawing order is unknown.
    let mut plane = RgbaPlane::default();
    plane.resize_clear(WIDTH, HEIGHT);
    plane.uncover(1, 0);
    plane.put_rgba(2, 0, [18, 19, 20, 128]);
    plane.put_rgb(3, 0, [11, 12, 13]);
    plane.mark_uncovered(3, 0);
    assert_eq!(plane.pixel_rgba(0, 0), plane.pixel_rgba(1, 0));
    let mut frame = crate::frame::Frame::new();
    let picture = [240, 56, 23];
    frame.fill(picture);
    plane.composite(&mut frame);
    frame.covered(Rect::new(0, 0, 1, 1)).unwrap();
    assert_eq!(frame.pixel(0, 0), Some(picture));
    for x in 1..=3 {
        assert_eq!(
            frame.covered(Rect::new(x, 0, 1, 1)),
            Err(Coverage::Uncovered {
                x: x as usize,
                y: 0
            })
        );
    }

    // An opaque priority tile actually hides the uncertainty, causing the
    // sample to be covered on both the independent and whole-frame paths.
    for x in 1..=3 {
        plane.put_rgba(x, 0, [20, 30, 40, 255]);
    }
    plane.composite(&mut frame);
    frame.covered(Rect::new(0, 0, 4, 1)).unwrap();
    assert_eq!(frame.pixel(1, 0), Some([20, 30, 40]));
    let layer = plane.to_layer().unwrap();
    layer.covered(Rect::new(1, 0, 3, 1)).unwrap();
    assert!(layer.covered(Rect::new(0, 0, 1, 1)).is_err());

    // Reusing the storage for a later draw restores transparency.
    plane.resize_clear(WIDTH, HEIGHT);
    frame.fill(picture);
    plane.composite(&mut frame);
    assert_eq!(frame.pixel(1, 0), Some(picture));
}
