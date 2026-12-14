//! Viewport origin, widescreen guard, wrapping seam, clipping and aliasing tests.

use psiv_data::PackOverlay;
use psiv_frame::animation::FieldAnimation;
use psiv_frame::field::{FieldCanvas, FieldObject, FieldViewport};
use psiv_frame::scene::SceneVisuals;
use psiv_frame::software::Unsupported;
use psiv_frame::{Coverage, HEIGHT, Rect, WIDTH};
use psiv_runtime::{Button, Pad};
use serde_json::json;

use crate::fixture::{guide_npc_json, paint_solid_guide_strip};
use crate::sandbox::{field, world_session, wrapping_sandbox};

#[test]
fn viewport_origin_and_widescreen_guard_clipping_with_negative_controls() {
    let pack = psiv_testkit::sandbox_pack();
    let overlay = PackOverlay::base(&pack);
    let session = field(&pack);
    let mut animation = FieldAnimation::default();
    let observed = animation.enter_field(&session);
    let mut canvas = FieldCanvas::new();

    let native_vp = FieldViewport::native((0, 0));
    canvas
        .render_observed(&observed, &overlay, native_vp)
        .unwrap();
    let native_rgb = canvas.rgb();
    let native_layer = canvas.to_layer().unwrap();
    let leader_rect = canvas
        .sprites()
        .iter()
        .find(|s| s.object == FieldObject::Leader)
        .expect("leader")
        .rect;

    // Widescreen + camera guard (400x226) centered around the 320x224 clamped town.
    let wide_vp = FieldViewport::new((-40, -1), 400, 226).unwrap();
    let wide_out = canvas
        .render_observed(&observed, &overlay, wide_vp)
        .unwrap();
    assert!(wide_out.redrawn);
    assert!(
        canvas.to_layer().is_none(),
        "400x226 is not a 320x224 Layer"
    );
    assert_eq!(
        canvas.stats().map_decodes,
        1,
        "viewport resize never re-decodes map"
    );
    assert_eq!(canvas.stats().base_redraws, 2);

    // Guard border outside [40..360, 1..225] is transparent and uncovered.
    for (x, y) in [(0, 0), (39, 100), (360, 100), (200, 0), (200, 225)] {
        assert_eq!(
            canvas.pixel_rgba(x, y),
            Some([0, 0, 0, 0]),
            "border ({x},{y})"
        );
        assert_eq!(
            canvas.covered(Rect::new(x as i32, y as i32, 1, 1)),
            Err(Coverage::Uncovered { x, y })
        );
    }
    // Interior [40..360, 1..225] is fully covered and matches native pixels shifted by (+40, +1).
    canvas
        .covered(Rect::new(40, 1, WIDTH as i32, HEIGHT as i32))
        .expect("map + sprites cover interior");
    for y in [0, 48, leader_rect.y as usize + 12, HEIGHT - 1] {
        for x in [0, 77, leader_rect.x as usize + 8, WIDTH - 1] {
            assert_eq!(
                canvas.pixel(x + 40, y + 1),
                native_layer.pixel(x, y),
                "wide ({x},{y})"
            );
        }
    }

    // Explicit negative control for viewport origin: shifting origin by (+1, 0)
    // invalidates base + frame caches, shifts every pixel left by 1, and leaves
    // the right column uncovered past the clamped picture's edge.
    let before = canvas.stats();
    let shifted_vp = FieldViewport::native((1, 0));
    let shifted_out = canvas
        .render_observed(&observed, &overlay, shifted_vp)
        .unwrap();
    assert!(shifted_out.redrawn);
    assert_eq!(canvas.stats().map_decodes, before.map_decodes);
    assert_eq!(canvas.stats().base_redraws, before.base_redraws + 1);
    assert_ne!(
        canvas.rgb(),
        native_rgb,
        "1px origin shift must change pixels"
    );
    for y in [0, leader_rect.y as usize + 10, HEIGHT - 1] {
        for x in [0, leader_rect.x as usize + 6, WIDTH - 2] {
            assert_eq!(
                canvas.pixel(x, y),
                native_layer.pixel(x + 1, y),
                "shifted ({x},{y})"
            );
        }
        assert_eq!(canvas.pixel_rgba(WIDTH - 1, y), Some([0, 0, 0, 0]));
        assert_eq!(
            canvas.covered(Rect::new((WIDTH - 1) as i32, y as i32, 1, 1)),
            Err(Coverage::Uncovered { x: WIDTH - 1, y })
        );
    }
}

#[test]
fn wrapping_widescreen_guard_and_strict_refusals_on_sandbox() {
    // 14x10 chunks = 448x320 wrapping torus (> 400x226).
    let scratch = wrapping_sandbox("canvas-wrap-wide", 14, 10, json!([]));
    let overlay = PackOverlay::base(scratch.path());
    let mut session = world_session(scratch.path(), 2, 2);
    let mut animation = FieldAnimation::default();
    let mut scene = SceneVisuals::default();
    let mut canvas = FieldCanvas::new();

    let entered = animation.enter_field(&session);
    let cam = session.runtime().camera().position();
    let native_vp = FieldViewport::native(cam);
    canvas
        .render_observed(&entered, &overlay, native_vp)
        .unwrap();
    let reference = entered.field_layer(&overlay).unwrap();
    assert_eq!(canvas.to_layer().as_ref(), Some(&reference));

    // Widescreen 400x226 with (-40, -1) guard across the wrapping corner seam.
    let wide_origin = (cam.0 - 40, cam.1 - 1);
    let wide_vp = FieldViewport::new(wide_origin, 400, 226).unwrap();
    let out = canvas.render_observed(&entered, &overlay, wide_vp).unwrap();
    assert!(out.redrawn);
    assert_eq!(canvas.stats().map_decodes, 2, "base + overlay decoded once");
    canvas
        .covered(wide_vp.bounds())
        .expect("wrapping covers full 400x226");
    let leader_rect = canvas.sprites()[0].rect;
    for y in [0usize, 1, 72, 73, 225] {
        for x in [0usize, 39, 120, 359, 399] {
            let in_leader = (leader_rect.x..leader_rect.x + leader_rect.width)
                .contains(&(x as i32))
                && (leader_rect.y..leader_rect.y + leader_rect.height).contains(&(y as i32));
            if in_leader {
                continue;
            }
            let px = (i64::from(wide_origin.0) + x as i64).rem_euclid(448) as usize;
            let py = (i64::from(wide_origin.1) + y as i64).rem_euclid(320) as usize;
            let idx = if py < 8 {
                29
            } else {
                ((px / 16 + 5 * (py / 16)) % 28 + 1) as u8
            };
            assert_eq!(canvas.pixel(x, y), Some([idx, 0, 0]), "wrap ({x},{y})");
        }
    }

    // Walking across the wrapping seam never re-decodes the map.
    for _ in 0..8 {
        animation.begin_tick(&mut scene, Some(session.activity()));
        let frame = session.frame(Pad::new(Button::Left));
        let observed = animation.observe(&session, &frame).unwrap();
        let cam_now = session.runtime().camera().position();
        let vp_now = FieldViewport::new((cam_now.0 - 40, cam_now.1 - 1), 400, 226).unwrap();
        canvas.render_observed(&observed, &overlay, vp_now).unwrap();
        canvas.covered(vp_now.bounds()).unwrap();
    }
    assert_eq!(
        canvas.stats().map_decodes,
        2,
        "panning across wrap seam never re-decodes map"
    );

    // Negative control: 384x320 wrapping map is valid at 320x224, refused at 400x226,
    // and refusal clears the presented frame so stale pixels cannot be read.
    let narrower = wrapping_sandbox("canvas-wrap-narrow", 12, 10, json!([]));
    let narrow_overlay = PackOverlay::base(narrower.path());
    let narrow_session = world_session(narrower.path(), 6, 5);
    let mut narrow_anim = FieldAnimation::default();
    let narrow_field = narrow_anim.enter_field(&narrow_session);
    let narrow_cam = narrow_session.runtime().camera().position();
    canvas
        .render_observed(
            &narrow_field,
            &narrow_overlay,
            FieldViewport::native(narrow_cam),
        )
        .expect("384x320 fits 320x224");
    let err = canvas
        .render_observed(
            &narrow_field,
            &narrow_overlay,
            FieldViewport::new(narrow_cam, 400, 226).unwrap(),
        )
        .expect_err("384x320 wrapping map must refuse 400x226 viewport");
    assert!(
        matches!(err, Unsupported::Sprite(ref msg) if msg.contains("smaller than the viewport")),
        "{err:?}"
    );
    assert_eq!(canvas.viewport(), None, "refusal clears presented viewport");
    assert!(canvas.rgba().is_empty(), "refusal clears presented pixels");
    assert_eq!(canvas.pixel(0, 0), None);
}

#[test]
fn wrapping_widescreen_guard_places_sprite_across_left_seam() {
    // 14x10 chunks = 448x320 torus (> 400x226). Place Guide at cell (27, 8)
    // -> anchor (432, 112), map rect [424..440, 88..112).
    let npcs = json!([{
        "art_tile": 0,
        "dialogue_id": 0,
        "facing": { "id": 0, "name": "down" },
        "index": 0,
        "object_id": 56,
        "record_offset": "0x000000",
        "sprite": {
            "idle_sequence": "idle_down",
            "sheet": "Guide",
            "sheets": "sprites/npcs.json",
            "walk_sequence": "walk_down"
        },
        "sprite_reason": null,
        "symbol": "NPCType1",
        "x_cell": 27,
        "x_pixels": 432,
        "y_cell": 8,
        "y_pixels": 112
    }]);
    let scratch = wrapping_sandbox("canvas-wrap-left-seam-npc", 14, 10, npcs);
    let overlay = PackOverlay::base(scratch.path());
    let session = world_session(scratch.path(), 10, 8);
    let mut animation = FieldAnimation::default();
    let entered = animation.enter_field(&session);
    let cam = session.runtime().camera().position();
    assert_eq!(cam, (8, 24));

    let mut canvas = FieldCanvas::new();
    canvas
        .render_observed(&entered, &overlay, FieldViewport::native(cam))
        .expect("native 320x224 succeeds with Guide offscreen left of seam");
    assert_eq!(
        canvas.to_layer().as_ref(),
        Some(&entered.field_layer(&overlay).unwrap())
    );

    // Widescreen + 1px guard 400x226 at origin (-32, 23) covers map x in
    // [416..448) U [0..368). Guide at [424..440) lies cleanly inside the left
    // margin at viewport x in [8..24) with no aliasing on a 448px torus.
    let wide_vp = FieldViewport::new((cam.0 - 40, cam.1 - 1), 400, 226).unwrap();
    canvas
        .render_observed(&entered, &overlay, wide_vp)
        .expect("widescreen/guard must render Guide across left wrapping seam");
    canvas.covered(wide_vp.bounds()).unwrap();
    let guide = canvas
        .sprites()
        .iter()
        .find(|s| s.object == FieldObject::Object(0))
        .expect("guide sprite");
    assert_eq!(guide.rect, Rect::new(8, 65, 16, 24));
}

#[test]
fn extreme_clamped_viewport_origin_does_not_overflow_sprite_clip() {
    let pack = psiv_testkit::sandbox_pack();
    let overlay = PackOverlay::base(&pack);
    let session = field(&pack);
    let mut animation = FieldAnimation::default();
    let observed = animation.enter_field(&session);
    let mut canvas = FieldCanvas::new();

    canvas
        .render_observed(&observed, &overlay, FieldViewport::native((0, 0)))
        .unwrap();
    let max_x = canvas
        .sprites()
        .iter()
        .map(|s| s.rect.x)
        .max()
        .expect("at least one sprite");
    // Places the rightmost sprite at rect.x = i32::MAX - 4 while its y stays
    // inside 0..HEIGHT; `each_pixel_in` must not overflow `sprite.rect.x + dx`.
    let extreme_vp = FieldViewport::native((max_x - (i32::MAX - 4), 0));
    let out = canvas
        .render_observed(&observed, &overlay, extreme_vp)
        .expect("extreme offscreen clamped origin clips cleanly");
    assert!(out.redrawn);
    assert_eq!(canvas.pixel_rgba(0, 0), Some([0, 0, 0, 0]));

    // Same vertical boundary: rect.y = i32::MAX - 4 with x inside 0..WIDTH.
    let max_y = {
        canvas
            .render_observed(&observed, &overlay, FieldViewport::native((0, 0)))
            .unwrap();
        canvas
            .sprites()
            .iter()
            .map(|s| s.rect.y)
            .max()
            .expect("at least one sprite")
    };
    let extreme_y_vp = FieldViewport::native((0, max_y - (i32::MAX - 4)));
    canvas
        .render_observed(&observed, &overlay, extreme_y_vp)
        .expect("extreme vertical clamped origin clips cleanly");
    assert_eq!(canvas.pixel_rgba(0, 0), Some([0, 0, 0, 0]));

    // Positive extreme origin shifts all sprites near i32::MIN -> clips cleanly.
    canvas
        .render_observed(
            &observed,
            &overlay,
            FieldViewport::native((i32::MAX, i32::MAX)),
        )
        .expect("positive extreme clamped origin clips cleanly");
    assert_eq!(canvas.pixel_rgba(0, 0), Some([0, 0, 0, 0]));

    // Negative extreme origin pushes sprite coords past i32::MAX -> refused cleanly
    // without panicking, and clears the presented frame.
    let err = canvas
        .render_observed(
            &observed,
            &overlay,
            FieldViewport::native((i32::MIN, i32::MIN)),
        )
        .expect_err("clamped origin overflowing sprite i32 range must refuse cleanly");
    assert!(
        matches!(err, Unsupported::Sprite(ref msg) if msg.contains("viewport coordinate range")),
        "{err:?}"
    );
    assert_eq!(canvas.viewport(), None);
    assert!(canvas.rgba().is_empty());

    // Wrapping extreme origins wrap modulo torus dimensions and match their
    // canonical wrapped origin pixel-for-pixel without overflowing.
    let wrap_dir = wrapping_sandbox("canvas-extreme-wrap-origin", 14, 10, json!([]));
    let wrap_overlay = PackOverlay::base(wrap_dir.path());
    let wrap_session = world_session(wrap_dir.path(), 4, 4);
    let mut wrap_anim = FieldAnimation::default();
    let wrap_obs = wrap_anim.enter_field(&wrap_session);
    let extreme_wrap = FieldViewport::new((i32::MIN, i32::MAX), 400, 226).unwrap();
    let canon_wrap = FieldViewport::new(
        (
            i64::from(i32::MIN).rem_euclid(448) as i32,
            i64::from(i32::MAX).rem_euclid(320) as i32,
        ),
        400,
        226,
    )
    .unwrap();
    canvas
        .render_observed(&wrap_obs, &wrap_overlay, extreme_wrap)
        .expect("extreme wrapping origin renders cleanly");
    canvas.covered(extreme_wrap.bounds()).unwrap();
    let extreme_rgba = canvas.rgba().to_vec();
    let extreme_sprites = canvas.sprites().to_vec();
    canvas
        .render_observed(&wrap_obs, &wrap_overlay, canon_wrap)
        .unwrap();
    assert_eq!(extreme_rgba, canvas.rgba());
    assert_eq!(extreme_sprites, canvas.sprites());
}

#[test]
fn wrapping_widescreen_guard_all_four_edges_wrapped_edges_native_parity_and_true_aliasing() {
    let guide_rgb = [18, 210, 95];

    // 1. Left seam + wrapped left map seam (x = 0/448) + native interior parity.
    // 14x10 chunks = 448x320 torus. Leader at (10, 8) -> cam = (8, 24).
    // Object(0) at cell (27, 8) -> map rect [424..440, 88..112) (left guard).
    // Object(1) at cell (0, 8) -> anchor (0, 112), map rect [-8..8, 88..112) (wrapped seam x=0).
    // Object(2) at cell (12, 8) -> interior visible in native 320x224.
    let left_dir = wrapping_sandbox(
        "canvas-wrap-4edge-left",
        14,
        10,
        json!([
            guide_npc_json(0, 27, 8),
            guide_npc_json(1, 0, 8),
            guide_npc_json(2, 12, 8),
        ]),
    );
    paint_solid_guide_strip(left_dir.path(), guide_rgb);
    let left_overlay = PackOverlay::base(left_dir.path());
    let left_session = world_session(left_dir.path(), 10, 8);
    let mut left_anim = FieldAnimation::default();
    let left_obs = left_anim.enter_field(&left_session);
    let left_cam = left_session.runtime().camera().position();
    assert_eq!(left_cam, (8, 24));

    let native_ref = left_obs.field_layer(&left_overlay).unwrap();
    let mut canvas = FieldCanvas::new();
    canvas
        .render_observed(&left_obs, &left_overlay, FieldViewport::native(left_cam))
        .unwrap();
    assert_eq!(canvas.to_layer().as_ref(), Some(&native_ref));

    // Wide 400x226 at (-32, 23): Object(0) lands at [8..24, 65..89), Object(1) at [24..40, 65..89).
    let left_wide = FieldViewport::new((left_cam.0 - 40, left_cam.1 - 1), 400, 226).unwrap();
    canvas
        .render_observed(&left_obs, &left_overlay, left_wide)
        .unwrap();
    canvas.covered(left_wide.bounds()).unwrap();
    let rect_of = |canvas: &FieldCanvas, obj: FieldObject| {
        canvas
            .sprites()
            .iter()
            .find(|s| s.object == obj)
            .unwrap()
            .rect
    };
    assert_eq!(
        rect_of(&canvas, FieldObject::Object(0)),
        Rect::new(8, 65, 16, 24)
    );
    assert_eq!(
        rect_of(&canvas, FieldObject::Object(1)),
        Rect::new(24, 65, 16, 24)
    );
    assert_eq!(canvas.pixel(12, 70), Some(guide_rgb));
    assert_eq!(canvas.pixel(30, 70), Some(guide_rgb));
    // Native 320x224 interior [40..360, 1..225) matches `field_layer` pixel-for-pixel.
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            assert_eq!(
                canvas.pixel(x + 40, y + 1),
                native_ref.pixel(x, y),
                "native interior parity at ({x}, {y})"
            );
        }
    }

    // 2. Right seam guard on 13x10 (416x320) torus where ax = 40 >= cam_x/2 = 32.
    // Leader at (13, 8) -> anchor (208, 112), cam = (56, 24), cam_x/2 = 28.
    // Object(0) at cell (2, 8) -> anchor (32, 112), map rect [24..40) -> right margin [384..400)
    // for viewport origin (56, 23), 400x226 (covers [56..416) U [0..40)).
    let right_dir = wrapping_sandbox(
        "canvas-wrap-4edge-right",
        13,
        10,
        json!([guide_npc_json(0, 2, 8), guide_npc_json(1, 0, 8)]),
    );
    paint_solid_guide_strip(right_dir.path(), guide_rgb);
    let right_overlay = PackOverlay::base(right_dir.path());
    let right_session = world_session(right_dir.path(), 13, 8);
    let mut right_anim = FieldAnimation::default();
    let right_obs = right_anim.enter_field(&right_session);
    let right_cam = right_session.runtime().camera().position();
    assert_eq!(right_cam, (56, 24));
    let right_wide = FieldViewport::new((right_cam.0, right_cam.1 - 1), 400, 226).unwrap();
    canvas
        .render_observed(&right_obs, &right_overlay, right_wide)
        .expect("right seam guard places sprite past cam/2 cleanly");
    canvas.covered(right_wide.bounds()).unwrap();
    assert_eq!(
        rect_of(&canvas, FieldObject::Object(0)),
        Rect::new(384, 65, 16, 24)
    );
    assert_eq!(
        rect_of(&canvas, FieldObject::Object(1)),
        Rect::new(352, 65, 16, 24)
    );
    assert_eq!(canvas.pixel(390, 70), Some(guide_rgb));
    assert_eq!(canvas.pixel(356, 70), Some(guide_rgb));

    // 3. Top seam guard on 14x10 (448x320) torus.
    // Leader at (10, 7) -> anchor (160, 96), cam = (8, 8), cam_y/2 = 4.
    // Object(0) at cell (10, 0) -> anchor (160, -16) -> wrapped ay = 304 >= 4, map rect [152..168, 280..304).
    // Viewport origin (8, -24), 400x226 covers map y [296..320) U [0..202) -> Object(0)
    // lands clipped across top viewport edge at y = -16 (rows 0..8 visible).
    let top_dir = wrapping_sandbox(
        "canvas-wrap-4edge-top",
        14,
        10,
        json!([guide_npc_json(0, 10, 0), guide_npc_json(1, 14, 1)]),
    );
    paint_solid_guide_strip(top_dir.path(), guide_rgb);
    let top_overlay = PackOverlay::base(top_dir.path());
    let top_session = world_session(top_dir.path(), 10, 7);
    let mut top_anim = FieldAnimation::default();
    let top_obs = top_anim.enter_field(&top_session);
    assert_eq!(top_session.runtime().camera().position(), (8, 8));
    let top_wide = FieldViewport::new((8, -24), 400, 226).unwrap();
    canvas
        .render_observed(&top_obs, &top_overlay, top_wide)
        .expect("top seam guard places sprite cleanly");
    canvas.covered(top_wide.bounds()).unwrap();
    assert_eq!(
        rect_of(&canvas, FieldObject::Object(0)),
        Rect::new(144, -16, 16, 24)
    );
    assert_eq!(
        rect_of(&canvas, FieldObject::Object(1)),
        Rect::new(208, 0, 16, 24)
    );
    assert_eq!(canvas.pixel(150, 4), Some(guide_rgb));
    assert_eq!(canvas.pixel(214, 12), Some(guide_rgb));

    // 4. Bottom seam guard on 14x8 (448x256) torus where ay = 48 >= cam_y/2 = 32.
    // Leader at (10, 10) -> anchor (160, 144), cam = (8, 56), cam_y/2 = 28.
    // Object(0) at cell (10, 4) -> anchor (160, 48 >= 28), map rect [152..168, 24..48).
    // Viewport origin (8, 56), 400x226 covers map y [56..256) U [0..26) -> Object(0)
    // lands clipped across bottom viewport edge at y = 224 (rows 224..226 visible).
    let bottom_dir = wrapping_sandbox(
        "canvas-wrap-4edge-bottom",
        14,
        8,
        json!([guide_npc_json(0, 10, 4), guide_npc_json(1, 14, 2)]),
    );
    paint_solid_guide_strip(bottom_dir.path(), guide_rgb);
    let bottom_overlay = PackOverlay::base(bottom_dir.path());
    let bottom_session = world_session(bottom_dir.path(), 10, 10);
    let mut bottom_anim = FieldAnimation::default();
    let bottom_obs = bottom_anim.enter_field(&bottom_session);
    assert_eq!(bottom_session.runtime().camera().position(), (8, 56));
    let bottom_wide = FieldViewport::new((8, 56), 400, 226).unwrap();
    canvas
        .render_observed(&bottom_obs, &bottom_overlay, bottom_wide)
        .expect("bottom seam guard places sprite cleanly");
    canvas.covered(bottom_wide.bounds()).unwrap();
    assert_eq!(
        rect_of(&canvas, FieldObject::Object(0)),
        Rect::new(144, 224, 16, 24)
    );
    assert_eq!(
        rect_of(&canvas, FieldObject::Object(1)),
        Rect::new(208, 192, 16, 24)
    );
    assert_eq!(canvas.pixel(150, 225), Some(guide_rgb));
    // Object(1) sits at rows [192..216); rows [200..208) are covered by wrapped overlay index 29.
    assert_eq!(canvas.pixel(214, 196), Some(guide_rgb));
    assert_eq!(canvas.pixel(214, 204), Some([29, 0, 0]));

    // 5. True horizontal aliasing MUST still be refused and clear the canvas:
    // 12x10 (384x320) torus with 384x226 viewport at origin (0, 24); Guide at x_cell=0
    // occupies [-8..8) on left edge AND [376..392) on right edge simultaneously.
    let alias_x_dir = wrapping_sandbox(
        "canvas-wrap-true-alias-x",
        12,
        10,
        json!([guide_npc_json(0, 0, 8)]),
    );
    let alias_x_overlay = PackOverlay::base(alias_x_dir.path());
    let alias_x_session = world_session(alias_x_dir.path(), 10, 8);
    let mut alias_x_anim = FieldAnimation::default();
    let alias_x_obs = alias_x_anim.enter_field(&alias_x_session);
    let alias_x_vp = FieldViewport::new((0, 24), 384, 226).unwrap();
    let err = canvas
        .render_observed(&alias_x_obs, &alias_x_overlay, alias_x_vp)
        .expect_err("true horizontal aliasing on 384px torus must refuse");
    assert!(
        matches!(err, Unsupported::Sprite(ref msg) if msg.contains("aliases across the wrapping seam")),
        "{err:?}"
    );
    assert_eq!(canvas.viewport(), None);
    assert!(canvas.rgba().is_empty());
    // Shifting origin by +8px moves Guide cleanly to [368..384) -> single copy succeeds.
    let clean_x_vp = FieldViewport::new((8, 24), 384, 226).unwrap();
    canvas
        .render_observed(&alias_x_obs, &alias_x_overlay, clean_x_vp)
        .expect("non-aliasing 384px viewport succeeds");
    canvas.covered(clean_x_vp.bounds()).unwrap();

    // 6. True vertical aliasing MUST also be refused:
    // 14x7 (448x224) torus with 400x224 viewport at origin (-40, 0); Guide at y_cell=2
    // occupies [-8..16) on top edge AND [216..240) on bottom edge simultaneously.
    let alias_y_dir = wrapping_sandbox(
        "canvas-wrap-true-alias-y",
        14,
        7,
        json!([guide_npc_json(0, 10, 2)]),
    );
    let alias_y_overlay = PackOverlay::base(alias_y_dir.path());
    let alias_y_session = world_session(alias_y_dir.path(), 10, 5);
    let mut alias_y_anim = FieldAnimation::default();
    let alias_y_obs = alias_y_anim.enter_field(&alias_y_session);
    let alias_y_vp = FieldViewport::new((-40, 0), 400, 224).unwrap();
    let err = canvas
        .render_observed(&alias_y_obs, &alias_y_overlay, alias_y_vp)
        .expect_err("true vertical aliasing on 224px-tall torus must refuse");
    assert!(
        matches!(err, Unsupported::Sprite(ref msg) if msg.contains("aliases across the wrapping seam")),
        "{err:?}"
    );
    assert_eq!(canvas.viewport(), None);
}

#[test]
fn max_smooth_guard_viewport_renders_clamped_and_wrapping_seams_and_refuses_tight_tori() {
    let pack = psiv_testkit::sandbox_pack();
    let overlay = PackOverlay::base(&pack);
    let session = field(&pack);
    let mut animation = FieldAnimation::default();
    let observed = animation.enter_field(&session);
    let mut canvas = FieldCanvas::new();

    let native_layer = observed.field_layer(&overlay).unwrap();
    let max_clamped = FieldViewport::new(
        (-48, -8),
        FieldViewport::MAX_WIDTH,
        FieldViewport::MAX_HEIGHT,
    )
    .expect("416x241 fits FieldViewport limits");
    let out = canvas
        .render_observed(&observed, &overlay, max_clamped)
        .unwrap();
    assert!(out.redrawn);
    assert_eq!(
        (canvas.width(), canvas.height()),
        (FieldViewport::MAX_WIDTH, FieldViewport::MAX_HEIGHT)
    );
    assert!(canvas.to_layer().is_none());
    canvas
        .covered(Rect::new(48, 8, WIDTH as i32, HEIGHT as i32))
        .expect("interior of 416x241 clamped guard is covered");
    for (x, y) in [(0, 0), (47, 100), (368, 100), (200, 7), (200, 232)] {
        assert_eq!(canvas.pixel_rgba(x, y), Some([0, 0, 0, 0]));
    }
    for (x, y) in [(0, 0), (77, 48), (WIDTH - 1, HEIGHT - 1)] {
        assert_eq!(canvas.pixel(x + 48, y + 8), native_layer.pixel(x, y));
    }

    // 14x10 chunks = 448x320 wrapping torus (> 416x241): full coverage across corner seam.
    let wide_dir = wrapping_sandbox("canvas-wrap-max-smooth", 14, 10, json!([]));
    let wide_overlay = PackOverlay::base(wide_dir.path());
    let wide_session = world_session(wide_dir.path(), 2, 2);
    let mut wide_anim = FieldAnimation::default();
    let wide_obs = wide_anim.enter_field(&wide_session);
    let wide_cam = wide_session.runtime().camera().position();
    let max_wrap = FieldViewport::new(
        (wide_cam.0 - 48, wide_cam.1 - 8),
        FieldViewport::MAX_WIDTH,
        FieldViewport::MAX_HEIGHT,
    )
    .unwrap();
    canvas
        .render_observed(&wide_obs, &wide_overlay, max_wrap)
        .expect("448x320 torus covers full 416x241 smooth guard");
    canvas
        .covered(max_wrap.bounds())
        .expect("416x241 wrapping guard fully covered");

    // Negative controls: wrapping maps smaller than 416 wide or 241 tall refuse 416x241.
    let short_dir = wrapping_sandbox("canvas-wrap-short-smooth", 14, 7, json!([]));
    let short_overlay = PackOverlay::base(short_dir.path());
    let short_session = world_session(short_dir.path(), 2, 2);
    let mut short_anim = FieldAnimation::default();
    let short_obs = short_anim.enter_field(&short_session);
    let short_cam = short_session.runtime().camera().position();
    let short_vp = FieldViewport::new(
        (short_cam.0 - 48, short_cam.1 - 8),
        FieldViewport::MAX_WIDTH,
        FieldViewport::MAX_HEIGHT,
    )
    .unwrap();
    assert!(
        canvas
            .render_observed(&short_obs, &short_overlay, short_vp)
            .is_err(),
        "448x224 wrapping map must refuse 416x241 viewport"
    );
    assert_eq!(canvas.viewport(), None);
}
