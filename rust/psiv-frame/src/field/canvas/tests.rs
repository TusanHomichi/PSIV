use psiv_core::{Camera, CameraBounds, CameraEdges};

use super::{FieldViewport, RgbaPlane};
use crate::field::{
    FieldObject, SpriteViewport, viewport_rect, wrapping_sprite_aliases_on_viewport,
};
use crate::frame::{Coverage, FieldTarget, HEIGHT, Rect, WIDTH};
use crate::software::Unsupported;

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
        (-40, -1),
        FieldViewport::MAX_WIDTH,
        FieldViewport::MAX_HEIGHT,
    )
    .expect("400x226 widescreen + guard viewport fits");
    assert_eq!(max.width(), 400);
    assert_eq!(max.height(), 226);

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
        viewport_rect(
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
        viewport_rect(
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
        viewport_rect(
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
        viewport_rect(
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
        viewport_rect(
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
        viewport_rect(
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
        viewport_rect(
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
        viewport_rect(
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
        viewport_rect(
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
        viewport_rect(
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
        viewport_rect(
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
        viewport_rect(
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
