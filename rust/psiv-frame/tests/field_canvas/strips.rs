//! Sandbox and zero-private-input tests for Godot field sprite strip rules
//! (baked RGBA, unlined indexed, live-CRAM indexed, partial-alpha blending and
//! `FieldCanvas` / `StripCache` invalidation).

use psiv_core::SceneOp;
use psiv_data::color::cram_rgb;
use psiv_data::{PRESENTATION_FILE, PackOverlay};
use psiv_frame::animation::FieldAnimation;
use psiv_frame::field::{FieldCanvas, FieldObject, FieldViewport, field_layer};
use psiv_frame::scene::SceneVisuals;
use psiv_frame::software::Unsupported;
use psiv_frame::{Coverage, Rect};
use psiv_pack::png;
use psiv_runtime::{Pad, RuntimeEvent};
use serde_json::{Value, json};

use crate::fixture::{
    NATIVE_RECT, encode_rgba_png, lit_session_with_palette, set_sprite_cram_lines,
};
use crate::png_support::RawPng;
use crate::sandbox::{field, lit_field, lit_sandbox, words, world_session, wrapping_sandbox};

fn straight_over(dst: [u8; 4], src: [u8; 4]) -> [u8; 4] {
    if src[3] == 0 {
        return dst;
    }
    if src[3] == 255 || dst[3] == 0 {
        return src;
    }
    let top = u32::from(src[3]) * 255;
    let bottom = u32::from(dst[3]) * (255 - u32::from(src[3]));
    let sum = top + bottom;
    let mut out = [0u8; 4];
    for i in 0..3 {
        out[i] = ((top * u32::from(src[i]) + bottom * u32::from(dst[i]) + sum / 2) / sum) as u8;
    }
    out[3] = ((sum + 127) / 255) as u8;
    out
}

fn encode_indexed_raw(
    width: u32,
    height: u32,
    pixels: &[u8],
    palette: &[[u8; 3]],
    trns: &[u8],
) -> Vec<u8> {
    let plte: Vec<u8> = palette.iter().copied().flatten().collect();
    RawPng {
        width,
        height,
        depth: 8,
        colour: 3,
        plte: Some(&plte),
        trns: Some(trns),
        pixels,
    }
    .encode()
}

#[test]
fn baked_rgba_strips_compose_on_lit_field_with_partial_alpha_and_cram_cache_reuse() {
    let tmp = lit_sandbox("canvas-baked-rgba-strips", false);
    set_sprite_cram_lines(tmp.path());

    // Hero (cram_line: 2): baked RGBA mod art (128x24 = 8 frames of 16x24).
    // Within each 16px frame: cols 0..4 transparent, 4..8 partial alpha, 8..16 opaque RGB.
    let hero_partial = [220u8, 40, 20, 128];
    let hero_opaque = [15u8, 210, 195, 255];
    let mut hero_rgba = Vec::with_capacity(128 * 24 * 4);
    for _y in 0..24 {
        for x in 0..128 {
            let px = match x % 16 {
                0..4 => [0, 0, 0, 0],
                4..8 => hero_partial,
                _ => hero_opaque,
            };
            hero_rgba.extend_from_slice(&px);
        }
    }
    std::fs::write(
        tmp.join("sprites/hero.png"),
        encode_rgba_png(128, 24, &hero_rgba),
    )
    .unwrap();

    // Guide (cram_line: 3): live-indexed PNG whose baked PLTE [99, 88, 77] differs
    // from live CRAM line 3 slot 49 (wrong-mode control).
    let mut guide_pal = vec![[0u8, 0, 0]; 16];
    guide_pal[1] = [99, 88, 77];
    std::fs::write(
        tmp.join("sprites/guide.png"),
        png::encode_indexed(128, 24, &[1u8; 128 * 24], &guide_pal, &[0]).unwrap(),
    )
    .unwrap();

    // Unlined baked RGBA temporary object (16x24): top half opaque, bottom half partial alpha.
    let temp_opaque = [245u8, 180, 30, 255];
    let temp_partial = [30u8, 180, 245, 128];
    let mut temp_rgba = Vec::with_capacity(16 * 24 * 4);
    for y in 0..24 {
        for _x in 0..16 {
            temp_rgba.extend_from_slice(if y < 12 { &temp_opaque } else { &temp_partial });
        }
    }
    std::fs::write(
        tmp.join("presentation/baked_temp.png"),
        encode_rgba_png(16, 24, &temp_rgba),
    )
    .unwrap();
    let panels_path = tmp.join(PRESENTATION_FILE);
    let mut panels: Value = serde_json::from_slice(&std::fs::read(&panels_path).unwrap()).unwrap();
    panels["temporary_objects"] = json!([{
        "object_id": 0x035Cu16,
        "art_tile": 0x03BAu16,
        "png": "presentation/baked_temp.png",
        "frame_width": 16,
        "frame_height": 24,
        "origin_x": 8,
        "origin_y": 24,
        "sequences": {
            "idle_down": {"frames": [{"index": 0, "duration_ticks": 8}]}
        }
    }]);
    std::fs::write(&panels_path, serde_json::to_vec_pretty(&panels).unwrap()).unwrap();

    let overlay = PackOverlay::base(tmp.path());
    let base_words = words();
    let session = lit_session_with_palette(tmp.path(), &base_words);
    let mut animation = FieldAnimation::default();
    let mut scene = SceneVisuals::default();
    let entered = animation.enter_field(&session);

    // Find Guide 0's anchor and place the baked temporary object 4px south of Guide 0
    // so the temporary object's top opaque half and bottom partial half overlap Guide 0 in front.
    let initial_sprites = entered.field_sprites().unwrap();
    let guide_rect = initial_sprites
        .iter()
        .find(|s| s.object == FieldObject::Object(0))
        .expect("guide 0")
        .rect;
    let create_temp = RuntimeEvent::ScenePresentation {
        op: SceneOp::CreateFieldObject {
            slot: 9,
            object_id: 0x035C,
            art_tile: 0x03BA,
            x: guide_rect.x + 8,
            y: guide_rect.y + guide_rect.height + 4,
        },
        panel_dialogue_mode: false,
    };
    let rebuild = animation.event(session.runtime(), &create_temp);
    scene.observe_event(&create_temp, rebuild);
    let observed = animation.sample(&session, None);

    let vp = FieldViewport::for_session(&session);
    let mut canvas = FieldCanvas::new();
    let mut live_canvas = FieldCanvas::new();
    let first = canvas
        .render_observed_with_scene(&observed, &scene, &overlay, vp)
        .expect("strict canvas draws baked RGBA regular and unlined temporary strips");
    assert!(first.redrawn);
    live_canvas
        .render_presentation(&observed, &scene, &overlay, vp)
        .expect("presentation canvas matches strict");
    let expected_layer = observed
        .field_layer_with_scene(&scene, &overlay)
        .expect("field_layer_with_scene matches");
    assert_eq!(canvas.to_layer().as_ref(), Some(&expected_layer));
    assert_eq!(live_canvas.to_layer().as_ref(), Some(&expected_layer));
    assert_eq!(live_canvas.rgba(), canvas.rgba());

    let hero_rect = canvas
        .sprites()
        .iter()
        .find(|s| s.object == FieldObject::Leader)
        .unwrap()
        .rect;
    let temp_rect = canvas
        .sprites()
        .iter()
        .find(|s| s.object == FieldObject::Temporary(9))
        .unwrap()
        .rect;

    // Hero transparent col 0..4 leaves live-CRAM map base covered; partial col 4..8
    // blends over the map base in RGBA8 while staying uncovered; opaque col 8..16 covers.
    let base_under_hero = canvas
        .pixel_rgba(hero_rect.x as usize + 1, hero_rect.y as usize + 4)
        .unwrap();
    assert_eq!(base_under_hero[3], 255);
    canvas
        .covered(Rect::new(hero_rect.x + 1, hero_rect.y + 4, 1, 1))
        .expect("transparent hero column keeps base covered");
    let partial_x = (hero_rect.x + 5) as usize;
    let partial_y = (hero_rect.y + 4) as usize;
    assert_eq!(
        canvas.covered(Rect::new(partial_x as i32, partial_y as i32, 1, 1)),
        Err(Coverage::Uncovered {
            x: partial_x,
            y: partial_y
        })
    );
    assert_eq!(canvas.pixel(partial_x, partial_y), Some([0, 0, 0]));
    let blended_hero = canvas.pixel_rgba(partial_x, partial_y).unwrap();
    assert_eq!(blended_hero[3], 255);
    assert_ne!(blended_hero, [0, 0, 0, 0]);
    assert_ne!(blended_hero, hero_opaque);
    let opaque_x = (hero_rect.x + 10) as usize;
    let opaque_y = (hero_rect.y + 4) as usize;
    canvas
        .covered(Rect::new(opaque_x as i32, opaque_y as i32, 1, 1))
        .expect("opaque baked hero column covered");
    assert_eq!(canvas.pixel(opaque_x, opaque_y), Some([15, 210, 195]));

    // Wrong-mode control: Guide 0 is live-indexed on CRAM line 3 (slot 49), NOT baked [99, 88, 77].
    let guide_live_rgb = cram_rgb(base_words[49]);
    assert_ne!(guide_live_rgb, [99, 88, 77]);
    let guide_top_x = (guide_rect.x + 4) as usize;
    let guide_top_y = (guide_rect.y + 1) as usize;
    assert_eq!(canvas.pixel(guide_top_x, guide_top_y), Some(guide_live_rgb));

    // Partial-alpha sprite-over-sprite control: temporary object (4px south) has
    // opaque rows [temp_rect.y..temp_rect.y+12] covering Guide 0, and partial rows
    // [temp_rect.y+12..guide_rect.y+24] blending straight-alpha OVER Guide 0's live CRAM!
    let overlap_opaque_y = (temp_rect.y + 2) as usize;
    canvas
        .covered(Rect::new(guide_top_x as i32, overlap_opaque_y as i32, 1, 1))
        .expect("opaque front temporary sprite covers Guide 0");
    assert_eq!(
        canvas.pixel(guide_top_x, overlap_opaque_y),
        Some([245, 180, 30])
    );
    let overlap_partial_y = (temp_rect.y + 14) as usize;
    assert!(overlap_partial_y < (guide_rect.y + guide_rect.height) as usize);
    assert_eq!(
        canvas.covered(Rect::new(
            guide_top_x as i32,
            overlap_partial_y as i32,
            1,
            1
        )),
        Err(Coverage::Uncovered {
            x: guide_top_x,
            y: overlap_partial_y
        })
    );
    let expected_over_guide = straight_over(
        [guide_live_rgb[0], guide_live_rgb[1], guide_live_rgb[2], 255],
        temp_partial,
    );
    assert_eq!(
        canvas.pixel_rgba(guide_top_x, overlap_partial_y),
        Some(expected_over_guide),
        "partial-alpha front sprite must blend over live-CRAM back sprite"
    );

    // Cache invalidation control 1: mutating ONLY CRAM line 2 (the baked RGBA hero's
    // declared line, unused by any live-indexed sprite) hits the frame cache with zero redraw!
    let stats_before_line2 = canvas.stats();
    let mut line2_words = base_words.clone();
    for word in &mut line2_words[32..48] {
        *word ^= 0x0EEE;
    }
    let session_line2 = lit_session_with_palette(tmp.path(), &line2_words);
    let mut anim_line2 = FieldAnimation::default();
    anim_line2.enter_field(&session_line2);
    let mut scene_line2 = SceneVisuals::default();
    let rebuild2 = anim_line2.event(session_line2.runtime(), &create_temp);
    scene_line2.observe_event(&create_temp, rebuild2);
    let obs_line2 = anim_line2.sample(&session_line2, None);
    let out_line2 = canvas
        .render_observed_with_scene(&obs_line2, &scene_line2, &overlay, vp)
        .unwrap();
    assert!(
        !out_line2.redrawn,
        "mutating CRAM line 2 with only a baked RGBA sprite on line 2 must hit frame cache"
    );
    assert_eq!(canvas.pixel(opaque_x, opaque_y), Some([15, 210, 195]));
    assert_eq!(canvas.stats().base_redraws, stats_before_line2.base_redraws);
    assert_eq!(
        canvas.stats().strip_decodes,
        stats_before_line2.strip_decodes
    );

    // Cache invalidation control 2: mutating CRAM line 3 (used by live-indexed Guide 0)
    // redraws the frame while reusing base_plane, updates Guide 0 and re-blends the
    // translucent temporary sprite over Guide 0's new CRAM colour, leaving baked hero fixed!
    let mut line3_words = line2_words;
    line3_words[49] ^= 0x0EEE;
    let session_line3 = lit_session_with_palette(tmp.path(), &line3_words);
    let mut anim_line3 = FieldAnimation::default();
    anim_line3.enter_field(&session_line3);
    let mut scene_line3 = SceneVisuals::default();
    let rebuild3 = anim_line3.event(session_line3.runtime(), &create_temp);
    scene_line3.observe_event(&create_temp, rebuild3);
    let obs_line3 = anim_line3.sample(&session_line3, None);
    let out_line3 = canvas
        .render_observed_with_scene(&obs_line3, &scene_line3, &overlay, vp)
        .unwrap();
    assert!(
        out_line3.redrawn,
        "mutating live-indexed Guide's CRAM line 3 must redraw frame"
    );
    assert_eq!(
        canvas.stats().base_redraws,
        stats_before_line2.base_redraws,
        "sprite CRAM line 3 update must reuse cached base_plane"
    );
    assert_eq!(
        canvas.stats().strip_decodes,
        stats_before_line2.strip_decodes
    );
    let new_guide_rgb = cram_rgb(line3_words[49]);
    assert_ne!(new_guide_rgb, guide_live_rgb);
    assert_eq!(canvas.pixel(guide_top_x, guide_top_y), Some(new_guide_rgb));
    assert_eq!(canvas.pixel(opaque_x, opaque_y), Some([15, 210, 195]));
    let expected_reblended = straight_over(
        [new_guide_rgb[0], new_guide_rgb[1], new_guide_rgb[2], 255],
        temp_partial,
    );
    assert_eq!(
        canvas.pixel_rgba(guide_top_x, overlap_partial_y),
        Some(expected_reblended)
    );
}

#[test]
fn unlined_indexed_strips_refuse_in_strict_and_draw_baked_in_presentation_without_coverage() {
    let tmp = lit_sandbox("canvas-unlined-indexed-pres", false);
    // Give Robin a valid CRAM line 2, leave Guide unlined (no palette field), and give
    // a temporary object an out-of-range cram_line: 4 (which normalizes to unlined).
    let party_path = tmp.join("sprites/party.json");
    let mut party: Value = serde_json::from_slice(&std::fs::read(&party_path).unwrap()).unwrap();
    party["sheets"][0]["palette"] = json!({ "cram_line": 2 });
    std::fs::write(&party_path, serde_json::to_vec_pretty(&party).unwrap()).unwrap();

    let mut hero_pal = vec![[0u8, 0, 0]; 16];
    hero_pal[1] = [11, 22, 33];
    std::fs::write(
        tmp.join("sprites/hero.png"),
        png::encode_indexed(128, 24, &[1u8; 128 * 24], &hero_pal, &[0]).unwrap(),
    )
    .unwrap();

    let guide_baked_rgb = [230u8, 70, 180];
    let mut guide_pal = vec![[0u8, 0, 0]; 16];
    guide_pal[1] = guide_baked_rgb;
    std::fs::write(
        tmp.join("sprites/guide.png"),
        png::encode_indexed(128, 24, &[1u8; 128 * 24], &guide_pal, &[0]).unwrap(),
    )
    .unwrap();

    // Unlined temporary indexed PNG with partial tRNS alpha on index 1 and opaque on index 2.
    let temp_pixels: Vec<u8> = (0..16 * 24)
        .map(|i| if (i % 16) < 8 { 1 } else { 2 })
        .collect();
    std::fs::write(
        tmp.join("presentation/unlined_temp.png"),
        encode_indexed_raw(
            16,
            24,
            &temp_pixels,
            &[[0, 0, 0], [40, 220, 80], [200, 180, 40]],
            &[0, 128, 255],
        ),
    )
    .unwrap();
    let panels_path = tmp.join(PRESENTATION_FILE);
    let mut panels: Value = serde_json::from_slice(&std::fs::read(&panels_path).unwrap()).unwrap();
    panels["temporary_objects"] = json!([{
        "object_id": 0x035Cu16,
        "art_tile": 0x03BAu16,
        "png": "presentation/unlined_temp.png",
        "frame_width": 16,
        "frame_height": 24,
        "origin_x": 8,
        "origin_y": 24,
        "palette": { "cram_line": 4 },
        "sequences": {
            "idle_down": {"frames": [{"index": 0, "duration_ticks": 8}]}
        }
    }]);
    std::fs::write(&panels_path, serde_json::to_vec_pretty(&panels).unwrap()).unwrap();

    let overlay = PackOverlay::base(tmp.path());
    let base_words = words();
    let session = lit_session_with_palette(tmp.path(), &base_words);
    let mut animation = FieldAnimation::default();
    let mut scene = SceneVisuals::default();
    animation.enter_field(&session);
    let create_temp = RuntimeEvent::ScenePresentation {
        op: SceneOp::CreateFieldObject {
            slot: 8,
            object_id: 0x035C,
            art_tile: 0x03BA,
            x: 48,
            y: 64,
        },
        panel_dialogue_mode: false,
    };
    let rebuild = animation.event(session.runtime(), &create_temp);
    scene.observe_event(&create_temp, rebuild);
    let observed = animation.sample(&session, None);
    let vp = FieldViewport::for_session(&session);

    // 1. Strict mode refuses unlined indexed sheets on a live palette and clears canvas.
    let mut strict_canvas = FieldCanvas::new();
    assert!(matches!(
        strict_canvas.render_observed_with_scene(&observed, &scene, &overlay, vp),
        Err(Unsupported::Art(ref msg)) if msg.contains("names no CRAM line")
    ));
    assert_eq!(strict_canvas.viewport(), None);
    assert!(strict_canvas.rgba().is_empty());
    assert!(matches!(
        observed.field_layer_with_scene(&scene, &overlay),
        Err(Unsupported::Art(ref msg)) if msg.contains("names no CRAM line")
    ));

    // 2. Presentation mode draws Robin on live CRAM line 2, Guide in baked PLTE,
    //    and temporary object in baked PLTE + partial tRNS alpha, while withholding coverage!
    let mut live_canvas = FieldCanvas::new();
    let first = live_canvas
        .render_presentation(&observed, &scene, &overlay, vp)
        .expect("presentation draws unlined indexed strips in baked colours");
    assert!(first.redrawn);
    assert_eq!(
        live_canvas.covered(Rect::new(0, 0, 1, 1)),
        Err(Coverage::Uncovered { x: 0, y: 0 }),
        "unlined live indexed strip must withhold strict coverage"
    );

    let hero_rect = live_canvas
        .sprites()
        .iter()
        .find(|s| s.object == FieldObject::Leader)
        .unwrap()
        .rect;
    let guide_rect = live_canvas
        .sprites()
        .iter()
        .find(|s| s.object == FieldObject::Object(0))
        .unwrap()
        .rect;
    let temp_rect = live_canvas
        .sprites()
        .iter()
        .find(|s| s.object == FieldObject::Temporary(8))
        .unwrap()
        .rect;

    let hero_cram = cram_rgb(base_words[33]);
    assert_ne!(hero_cram, [11, 22, 33]);
    assert_eq!(
        live_canvas.pixel_rgba(hero_rect.x as usize + 4, hero_rect.y as usize + 4),
        Some([hero_cram[0], hero_cram[1], hero_cram[2], 255]),
        "lined Robin still draws live CRAM line 2"
    );
    assert_eq!(
        live_canvas.pixel_rgba(guide_rect.x as usize + 4, guide_rect.y as usize + 4),
        Some([
            guide_baked_rgb[0],
            guide_baked_rgb[1],
            guide_baked_rgb[2],
            255
        ]),
        "unlined Guide draws baked PNG palette"
    );
    assert_eq!(
        live_canvas.pixel_rgba(temp_rect.x as usize + 12, temp_rect.y as usize + 4),
        Some([200, 180, 40, 255]),
        "out-of-range cram_line: 4 temporary object draws baked opaque pixel"
    );
    let temp_partial_px = live_canvas
        .pixel_rgba(temp_rect.x as usize + 2, temp_rect.y as usize + 4)
        .unwrap();
    assert_eq!(
        temp_partial_px[3], 255,
        "partial tRNS blended over opaque base"
    );
    assert_ne!(temp_partial_px, [40, 220, 80, 255]);

    // Stationary repeat hits frame cache.
    assert!(
        !live_canvas
            .render_presentation(&observed, &scene, &overlay, vp)
            .unwrap()
            .redrawn
    );

    // Mutating CRAM line 3 (not read by unlined Guide or line-2 Robin) hits frame cache.
    let mut line3_words = base_words.clone();
    for word in &mut line3_words[48..64] {
        *word ^= 0x0EEE;
    }
    let session_l3 = lit_session_with_palette(tmp.path(), &line3_words);
    let mut anim_l3 = FieldAnimation::default();
    anim_l3.enter_field(&session_l3);
    let mut scene_l3 = SceneVisuals::default();
    let rebuild_l3 = anim_l3.event(session_l3.runtime(), &create_temp);
    scene_l3.observe_event(&create_temp, rebuild_l3);
    let obs_l3 = anim_l3.sample(&session_l3, None);
    assert!(
        !live_canvas
            .render_presentation(&obs_l3, &scene_l3, &overlay, vp)
            .unwrap()
            .redrawn,
        "mutating CRAM line 3 with unlined Guide must hit frame cache"
    );

    // 3. Recovery control: once all sheets gain valid CRAM lines and binary tRNS,
    //    presentation mode automatically invalidates and restores full strict coverage.
    let lined_dir = psiv_testkit::scratch_dir("canvas-unlined-recovery");
    psiv_testkit::editable_copy(tmp.path(), lined_dir.path());
    set_sprite_cram_lines(lined_dir.path());
    std::fs::write(
        lined_dir.join("presentation/unlined_temp.png"),
        png::encode_indexed(16, 24, &[1u8; 16 * 24], &guide_pal, &[0]).unwrap(),
    )
    .unwrap();
    let mut lined_panels: Value =
        serde_json::from_slice(&std::fs::read(lined_dir.join(PRESENTATION_FILE)).unwrap()).unwrap();
    lined_panels["temporary_objects"][0]["palette"] = json!({ "cram_line": 3 });
    std::fs::write(
        lined_dir.join(PRESENTATION_FILE),
        serde_json::to_vec_pretty(&lined_panels).unwrap(),
    )
    .unwrap();
    let lined_overlay = PackOverlay::base(lined_dir.path());
    let lined_session = lit_session_with_palette(lined_dir.path(), &base_words);
    let mut lined_anim = FieldAnimation::default();
    let mut lined_scene = SceneVisuals::default();
    lined_anim.enter_field(&lined_session);
    let rebuild_lined = lined_anim.event(lined_session.runtime(), &create_temp);
    lined_scene.observe_event(&create_temp, rebuild_lined);
    let lined_obs = lined_anim.sample(&lined_session, None);

    let recovered = live_canvas
        .render_presentation(&lined_obs, &lined_scene, &lined_overlay, vp)
        .expect("lined pack recovers cleanly");
    assert!(recovered.redrawn);
    live_canvas
        .covered(NATIVE_RECT)
        .expect("full strict coverage restored once all strips are lined");
    assert_eq!(
        live_canvas.to_layer().as_ref(),
        Some(
            &lined_obs
                .field_layer_with_scene(&lined_scene, &lined_overlay)
                .unwrap()
        )
    );
}

#[test]
fn strip_cache_invalidates_across_live_toggle_overlay_swap_and_rejects_bad_live_indexed_art() {
    // One pack containing BOTH unlit SandboxTown (map 0x010) and lit SandboxWorld (map 0x000),
    // with Robin lined on CRAM line 2, so the SAME PackOverlay toggles `cram.live` false <-> true.
    let pack_dir = wrapping_sandbox("canvas-live-toggle-strip-cache", 14, 10, json!([]));
    set_sprite_cram_lines(pack_dir.path());
    let world_json = pack_dir.join("maps/000_SandboxWorld.json");
    let mut world_rec: Value =
        serde_json::from_slice(&std::fs::read(&world_json).unwrap()).unwrap();
    let shadow = words();
    world_rec["map_update_palette"] = json!(shadow);
    std::fs::write(&world_json, serde_json::to_vec_pretty(&world_rec).unwrap()).unwrap();

    // Paint Robin with a 24-colour indexed PNG using opaque index 20 (valid when unlit,
    // invalid past CRAM line 2 when live!).
    let mut wide_pal = vec![[0u8, 0, 0]; 24];
    wide_pal[20] = [17, 222, 88];
    std::fs::write(
        pack_dir.join("sprites/hero.png"),
        png::encode_indexed(128, 24, &[20u8; 128 * 24], &wide_pal, &[0]).unwrap(),
    )
    .unwrap();

    let overlay = PackOverlay::base(pack_dir.path());
    let unlit_session = field(pack_dir.path());
    assert!(!unlit_session.runtime().cram().live);
    let mut unlit_anim = FieldAnimation::default();
    let unlit_obs = unlit_anim.enter_field(&unlit_session);

    let mut lit_world = world_session(pack_dir.path(), 6, 5);
    for _ in 0..120 {
        if lit_world.runtime().cram().live && lit_world.runtime().cram().words[..] == shadow[..] {
            break;
        }
        lit_world.frame(Pad::NEUTRAL);
    }
    assert!(lit_world.runtime().cram().live);
    let mut lit_anim = FieldAnimation::default();
    let lit_obs = lit_anim.enter_field(&lit_world);

    let mut canvas = FieldCanvas::new();
    // 1. Unlit town caches Robin as a baked 24-colour indexed strip and draws [17, 222, 88].
    canvas
        .render_observed(
            &unlit_obs,
            &overlay,
            FieldViewport::for_session(&unlit_session),
        )
        .expect("24-colour indexed strip succeeds on unlit town");
    let unlit_hero = canvas
        .sprites()
        .iter()
        .find(|s| s.object == FieldObject::Leader)
        .unwrap()
        .rect;
    assert_eq!(
        canvas.pixel(unlit_hero.x as usize + 4, unlit_hero.y as usize + 4),
        Some([17, 222, 88])
    );

    // 2. Switching to the lit world under the SAME PackOverlay flips `wants_live` false -> true,
    //    forcing StripCache to re-decode and refuse opaque index 20 (never serving stale unlit art!).
    let err = canvas
        .render_observed(&lit_obs, &overlay, FieldViewport::for_session(&lit_world))
        .expect_err("live world must refuse opaque index 20 rather than reuse unlit cache");
    assert!(
        matches!(err, Unsupported::Art(ref msg) if msg.contains("index 20")),
        "{err:?}"
    );
    assert_eq!(canvas.viewport(), None);
    assert!(canvas.rgba().is_empty());

    // 3. Indexed PNG with partial tRNS alpha on a live lined sheet is refused in BOTH Strict
    //    and Presentation modes (never silently falls back to baked).
    let partial_dir = lit_sandbox("canvas-live-indexed-partial-trns", false);
    set_sprite_cram_lines(partial_dir.path());
    std::fs::write(
        partial_dir.join("sprites/hero.png"),
        encode_indexed_raw(
            128,
            24,
            &[1u8; 128 * 24],
            &[[0, 0, 0], [100, 150, 200]],
            &[0, 128],
        ),
    )
    .unwrap();
    let partial_overlay = PackOverlay::base(partial_dir.path());
    let partial_session = lit_field(partial_dir.path());
    let mut partial_anim = FieldAnimation::default();
    let partial_obs = partial_anim.enter_field(&partial_session);
    let partial_vp = FieldViewport::for_session(&partial_session);
    let scene = SceneVisuals::default();
    assert!(matches!(
        canvas.render_observed(&partial_obs, &partial_overlay, partial_vp),
        Err(Unsupported::Art(ref msg)) if msg.contains("partial alpha")
    ));
    assert!(matches!(
        canvas.render_presentation(&partial_obs, &scene, &partial_overlay, partial_vp),
        Err(Unsupported::Art(ref msg)) if msg.contains("partial alpha")
    ));
    assert!(matches!(
        field_layer(&partial_session, &partial_overlay),
        Err(Unsupported::Art(ref msg)) if msg.contains("partial alpha")
    ));

    // 4. Overlay swap from valid live-indexed hero to baked RGBA hero invalidates StripCache
    //    automatically; in-place disk edit still requires explicit `invalidate()`.
    let idx_dir = lit_sandbox("canvas-swap-idx-to-baked-a", false);
    set_sprite_cram_lines(idx_dir.path());
    let mut valid_pal = vec![[0u8, 0, 0]; 16];
    valid_pal[1] = [12, 13, 14];
    std::fs::write(
        idx_dir.join("sprites/hero.png"),
        png::encode_indexed(128, 24, &[1u8; 128 * 24], &valid_pal, &[0]).unwrap(),
    )
    .unwrap();
    let baked_dir = psiv_testkit::scratch_dir("canvas-swap-idx-to-baked-b");
    psiv_testkit::editable_copy(idx_dir.path(), baked_dir.path());
    let baked_a: Vec<u8> = [210u8, 60, 140, 255].repeat(128 * 24);
    std::fs::write(
        baked_dir.join("sprites/hero.png"),
        encode_rgba_png(128, 24, &baked_a),
    )
    .unwrap();

    let session_lit = lit_field(idx_dir.path());
    let mut anim_lit = FieldAnimation::default();
    let obs_lit = anim_lit.enter_field(&session_lit);
    let vp_lit = FieldViewport::for_session(&session_lit);
    let overlay_idx = PackOverlay::base(idx_dir.path());
    let overlay_baked = PackOverlay::base(baked_dir.path());

    canvas
        .render_observed(&obs_lit, &overlay_idx, vp_lit)
        .unwrap();
    let hero_rect = canvas
        .sprites()
        .iter()
        .find(|s| s.object == FieldObject::Leader)
        .unwrap()
        .rect;
    let hx = (hero_rect.x + 4) as usize;
    let hy = (hero_rect.y + 4) as usize;
    assert_eq!(canvas.pixel(hx, hy), Some(cram_rgb(shadow[33])));

    let swapped = canvas
        .render_observed(&obs_lit, &overlay_baked, vp_lit)
        .unwrap();
    assert!(swapped.redrawn);
    assert_eq!(canvas.pixel(hx, hy), Some([210, 60, 140]));

    // In-place disk edit under the same PackOverlay stays cached until `invalidate()`.
    let baked_b: Vec<u8> = [45u8, 230, 95, 255].repeat(128 * 24);
    std::fs::write(
        baked_dir.join("sprites/hero.png"),
        encode_rgba_png(128, 24, &baked_b),
    )
    .unwrap();
    assert!(
        !canvas
            .render_observed(&obs_lit, &overlay_baked, vp_lit)
            .unwrap()
            .redrawn
    );
    assert_eq!(canvas.pixel(hx, hy), Some([210, 60, 140]));

    canvas.invalidate();
    let reloaded = canvas
        .render_observed(&obs_lit, &overlay_baked, vp_lit)
        .unwrap();
    assert!(reloaded.redrawn);
    assert_eq!(canvas.pixel(hx, hy), Some([45, 230, 95]));
}
