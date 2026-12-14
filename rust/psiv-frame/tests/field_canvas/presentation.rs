//! Live scene draws and strict field coverage are separate contracts.

use psiv_core::CameraPlane;
use psiv_data::{GameData, PackOverlay};
use psiv_frame::animation::FieldAnimation;
use psiv_frame::field::actors::TemporarySheets;
use psiv_frame::field::{FieldCanvas, FieldObject, FieldViewport};
use psiv_frame::scene::SceneVisuals;
use psiv_frame::software::Unsupported;
use psiv_frame::{Coverage, HEIGHT, Rect, WIDTH};
use psiv_pack::png;
use psiv_runtime::{Button, Pad, RuntimeEvent, Session};
use serde_json::{Value, json};

use crate::fixture::{NATIVE_RECT, guide_npc_json, set_sprite_cram_lines};
use crate::sandbox::{TOWN_JSON, field, lit_field, lit_sandbox, world_session, wrapping_sandbox};

#[test]
fn live_scene_moves_temporary_actors_and_then_recovers_strict_coverage() {
    let mut customer_npc = guide_npc_json(0, 32, 26);
    customer_npc["art_tile"] = json!(0x372u32);
    // 24x20 chunks = 768x640 wrapping map so $0094's camera pan to ($220,$1C0)
    // and walking dancers ($160..$240, $190..$210) stay cleanly on screen.
    let scratch = wrapping_sandbox("canvas-live-real-scene", 24, 20, json!([customer_npc]));

    // Provide packed temporary sheets for the walking/dancing strippers
    // ($0344/$035C/$0360/$0364) and rewritten customer ($034C), deliberately
    // omitting the flying coats ($0348) so live presentation exercises both
    // real moving temporary actors and incomplete-sheet negative coverage controls.
    let write_solid_strip = |rel: &str, rgb: [u8; 3]| {
        let mut pal = vec![[0u8, 0, 0]; 16];
        pal[1] = rgb;
        std::fs::write(
            scratch.join(rel),
            png::encode_indexed(16, 24, &[1u8; 16 * 24], &pal, &[0]).unwrap(),
        )
        .unwrap();
    };
    let dancer_rgb = [230, 50, 190];
    let customer_rgb = [50, 210, 230];
    write_solid_strip("presentation/dancer.png", dancer_rgb);
    write_solid_strip("presentation/customer.png", customer_rgb);
    let panels_path = scratch.join(psiv_data::PRESENTATION_FILE);
    let mut panels: Value = serde_json::from_slice(&std::fs::read(&panels_path).unwrap()).unwrap();
    let seqs = json!({
        "idle_down": {"frames": [{"index": 0, "duration_ticks": 8}]},
        "idle_up": {"frames": [{"index": 0, "duration_ticks": 8}]},
        "idle_left": {"frames": [{"index": 0, "duration_ticks": 8}]},
        "idle_right": {"frames": [{"index": 0, "duration_ticks": 8}]},
        "walk_down": {"frames": [{"index": 0, "duration_ticks": 8}]},
        "walk_up": {"frames": [{"index": 0, "duration_ticks": 8}]},
        "walk_left": {"frames": [{"index": 0, "duration_ticks": 8}]},
        "walk_right": {"frames": [{"index": 0, "duration_ticks": 8}]},
        "walk_facing_0x10": {"frames": [{"index": 0, "duration_ticks": 8}]}
    });
    let mut temp_entries: Vec<Value> = [0x0344u16, 0x035C, 0x0360, 0x0364]
        .into_iter()
        .map(|object_id| {
            json!({
                "object_id": object_id,
                "art_tile": 0x03BAu16,
                "png": "presentation/dancer.png",
                "frame_width": 16,
                "frame_height": 24,
                "origin_x": 8,
                "origin_y": 24,
                "sequences": seqs
            })
        })
        .collect();
    temp_entries.push(json!({
        "object_id": 0x034Cu16,
        "art_tile": 0x0372u16,
        "png": "presentation/customer.png",
        "frame_width": 16,
        "frame_height": 24,
        "origin_x": 8,
        "origin_y": 24,
        "sequences": {
            "idle_down": {"frames": [{"index": 0, "duration_ticks": 8}]}
        },
        "load_art": {"source_rom_addr": "0x14A1CC", "destination_tile": "0x372"}
    }));
    panels["temporary_objects"] = json!(temp_entries);
    std::fs::write(&panels_path, serde_json::to_vec_pretty(&panels).unwrap()).unwrap();

    let overlay = PackOverlay::base(scratch.path());
    let sheets = TemporarySheets::load(&overlay).unwrap();
    let mut session = world_session(scratch.path(), 30, 26);
    let mut animation = FieldAnimation::default();
    let mut scene = SceneVisuals::default();
    let mut live_canvas = FieldCanvas::new();
    let mut strict_canvas = FieldCanvas::new();

    // Pre-scene field: `render_presentation` matches strict `render_observed_with_scene`
    // and proves full coverage.
    let initial = animation.enter_field_with_scene(&session, &mut scene, &sheets);
    let vp0 = FieldViewport::for_session(&session);
    live_canvas
        .render_presentation(&initial, &scene, &overlay, vp0)
        .expect("pre-scene presentation draws");
    strict_canvas
        .render_observed_with_scene(&initial, &scene, &overlay, vp0)
        .expect("pre-scene strict draws");
    assert!(live_canvas.map_visible());
    live_canvas
        .covered(NATIVE_RECT)
        .expect("pre-scene field fully covered");
    assert_eq!(live_canvas.to_layer(), strict_canvas.to_layer());
    assert_eq!(live_canvas.rgba(), strict_canvas.rgba());

    // Start real field scene $0094 (`Event_StrippersAppearing`).
    assert!(session.debug_start_event(0x0094));
    assert!(session.runtime().scene_active());

    let mut saw_active_frames = 0usize;
    let mut saw_stationary_reuse = false;
    let mut dancer_positions = std::collections::BTreeSet::new();
    let mut saw_dancer_pixel = false;
    let mut saw_rewritten_customer = false;
    let decodes_before_scene = live_canvas.stats().map_decodes;

    for _ in 0..1200 {
        animation.begin_tick(&mut scene, Some(session.activity()));
        let frame = session.frame(Pad::NEUTRAL);
        let observed = animation
            .observe_with_scene(&session, &frame, &mut scene, &sheets)
            .expect("field remains observed through scene");
        let vp = FieldViewport::for_session(&session);
        let out = live_canvas
            .render_presentation(&observed, &scene, &overlay, vp)
            .expect("live presentation keeps drawing during active scene");
        if session.runtime().scene_active() {
            saw_active_frames += 1;
            if !out.redrawn {
                saw_stationary_reuse = true;
            }
            // Deliberate negative coverage control: active scene frames NEVER
            // claim strict coverage even while RGBA8 presents the live field.
            assert_eq!(
                live_canvas.covered(Rect::new(0, 0, 1, 1)),
                Err(Coverage::Uncovered { x: 0, y: 0 }),
                "active scene must stay uncovered"
            );
            assert_eq!(
                live_canvas.pixel_rgba(0, 0).unwrap()[3],
                255,
                "active scene still renders opaque map pixels in RGBA8"
            );
            // Strict verification stays genuinely refused and clears its canvas.
            assert!(matches!(
                strict_canvas.render_observed_with_scene(&observed, &scene, &overlay, vp),
                Err(Unsupported::Overlay(_))
            ));
            assert_eq!(strict_canvas.viewport(), None);

            if let Some(dancer) = live_canvas
                .sprites()
                .iter()
                .find(|s| s.object == FieldObject::Temporary(1))
            {
                dancer_positions.insert((dancer.rect.x, dancer.rect.y));
                let px = dancer.rect.x + 4;
                let py = dancer.rect.y + 4;
                if (0..WIDTH as i32).contains(&px)
                    && (0..HEIGHT as i32).contains(&py)
                    && live_canvas.pixel_rgba(px as usize, py as usize)
                        == Some([dancer_rgb[0], dancer_rgb[1], dancer_rgb[2], 255])
                {
                    saw_dancer_pixel = true;
                }
            }
            if live_canvas
                .sprites()
                .iter()
                .any(|s| s.object == FieldObject::RewrittenObject(0))
            {
                saw_rewritten_customer = true;
            }
        } else {
            break;
        }
    }
    assert!(!session.runtime().scene_active(), "scene $0094 must finish");
    assert!(saw_active_frames > 100);
    assert!(
        saw_stationary_reuse,
        "idle scene wait ticks hit frame cache"
    );
    assert!(
        dancer_positions.len() > 10,
        "WalkObject moved temporary actor across multiple positions, got {}",
        dancer_positions.len()
    );
    assert!(saw_dancer_pixel, "temporary actor rendered into RGBA8");
    assert!(
        saw_rewritten_customer,
        "rewritten NPC rendered during scene"
    );
    assert_eq!(
        live_canvas.stats().map_decodes,
        decodes_before_scene,
        "active scene never re-decodes the map"
    );

    // Post-scene negative coverage control: coat slot 7 ($0348) remains active
    // without a packed sheet, so live presentation draws the field + dancers +
    // rewritten customer in RGBA8 while withholding strict coverage, and strict
    // verification still refuses the missing temporary sheet.
    let post_scene = animation.sample(&session, None);
    let vp_post = FieldViewport::for_session(&session);
    live_canvas
        .render_presentation(&post_scene, &scene, &overlay, vp_post)
        .expect("live presentation draws despite missing coat sheet");
    assert_eq!(
        live_canvas.covered(Rect::new(0, 0, 1, 1)),
        Err(Coverage::Uncovered { x: 0, y: 0 }),
        "missing temporary sheet must withhold strict coverage"
    );
    assert!(matches!(
        strict_canvas.render_observed_with_scene(&post_scene, &scene, &overlay, vp_post),
        Err(Unsupported::Sprite(ref msg)) if msg.contains("without temporary sheet")
    ));

    // Once the unextracted coat slot 7 is despawned, every remaining persistent
    // actor (dancers 1..=3 and rewritten customer 0) is strictly backed, so
    // `render_presentation` restores full strict coverage and matches
    // `field_layer_with_scene` pixel-for-pixel!
    let despawn = RuntimeEvent::NpcsDespawned { first: 7, count: 1 };
    let rebuild = animation.event(session.runtime(), &despawn);
    scene.observe_event(&despawn, rebuild);
    let clean_post = animation.sample(&session, None);
    let restored = live_canvas
        .render_presentation(&clean_post, &scene, &overlay, vp_post)
        .expect("clean post-scene presentation draws");
    assert!(
        restored.redrawn,
        "transitioning from uncovered to strictly covered must invalidate frame cache"
    );
    let strict_ref = clean_post
        .field_layer_with_scene(&scene, &overlay)
        .expect("strict layer succeeds once missing sheet actor is gone");
    assert_eq!(live_canvas.to_layer().as_ref(), Some(&strict_ref));
    let customer_rect = live_canvas
        .sprites()
        .iter()
        .find(|s| s.object == FieldObject::RewrittenObject(0))
        .expect("rewritten customer present")
        .rect;
    live_canvas
        .covered(customer_rect)
        .expect("rewritten customer pixel region is strictly covered");
    assert_eq!(
        live_canvas.pixel(customer_rect.x as usize + 4, customer_rect.y as usize + 4),
        Some(customer_rgb)
    );
}

#[test]
fn live_panels_blanking_actor_hides_and_display_off_preserve_layer_visibility() {
    use psiv_core::{PresentationOp, SceneOp};

    let tmp = lit_sandbox("canvas-live-covers-blanking", false);
    set_sprite_cram_lines(tmp.path());
    let overlay = PackOverlay::base(tmp.path());
    let sheets = TemporarySheets::load(&overlay).unwrap();
    let mut session = lit_field(tmp.path());
    let mut animation = FieldAnimation::default();
    let mut scene = SceneVisuals::default();
    let mut live_canvas = FieldCanvas::new();
    let mut strict_canvas = FieldCanvas::new();

    let entered = animation.enter_field(&session);
    let vp = FieldViewport::for_session(&session);
    live_canvas
        .render_presentation(&entered, &scene, &overlay, vp)
        .unwrap();
    let leader_rect = live_canvas
        .sprites()
        .iter()
        .find(|s| s.object == FieldObject::Leader)
        .expect("leader")
        .rect;
    let map_only_at_leader = {
        let mut hide_scene = SceneVisuals::default();
        let leader_id = session.runtime().game().party_members()[0].0;
        hide_scene.set_character_visible(leader_id, false);
        let mut probe = FieldCanvas::new();
        probe
            .render_presentation(&entered, &hide_scene, &overlay, vp)
            .expect("character visibility hide draws in live presentation");
        assert!(
            probe
                .sprites()
                .iter()
                .all(|s| s.object != FieldObject::Leader),
            "hidden party member omitted from sprites"
        );
        assert_eq!(
            probe.covered(Rect::new(0, 0, 1, 1)),
            Err(Coverage::Uncovered { x: 0, y: 0 }),
            "retained character visibility hide must stay uncovered"
        );
        assert!(matches!(
            strict_canvas.render_observed_with_scene(&entered, &hide_scene, &overlay, vp),
            Err(Unsupported::Overlay(
                "a retained scene character visibility hide"
            ))
        ));
        probe
            .pixel_rgba(leader_rect.x as usize + 8, leader_rect.y as usize + 12)
            .unwrap()
    };
    assert_eq!(map_only_at_leader[3], 255);

    // 1. Start a real panel cutscene ($8005, event & 0x8000 != 0).
    assert!(session.debug_start_event(0x8005));
    assert!(session.runtime().scene_active());
    let mut saw_panel_cutscene = false;
    let mut saw_panel_sprites_hidden = false;
    let mut saw_vram_blanked = false;
    let mut saw_display_off = false;
    let decodes_start = live_canvas.stats().map_decodes;
    let mut blanked_reuse = false;

    for _ in 0..80 {
        animation.begin_tick(&mut scene, Some(session.activity()));
        let frame = session.frame(Pad::NEUTRAL);
        let observed = animation
            .observe_with_scene(&session, &frame, &mut scene, &sheets)
            .expect("observed");
        let vp_now = FieldViewport::for_session(&session);
        let out = live_canvas
            .render_presentation(&observed, &scene, &overlay, vp_now)
            .expect("live presentation draws behind panel cutscene");
        saw_panel_cutscene = true;
        assert_eq!(
            live_canvas.covered(Rect::new(0, 0, 1, 1)),
            Err(Coverage::Uncovered { x: 0, y: 0 })
        );
        assert!(matches!(
            strict_canvas.render_observed_with_scene(&observed, &scene, &overlay, vp_now),
            Err(Unsupported::Overlay(_))
        ));
        if !session.runtime().cram().display {
            saw_display_off = true;
        }
        if session.runtime().panel_dialogue_mode() && scene.map_visible() {
            saw_panel_sprites_hidden = true;
            assert!(
                live_canvas.sprites().is_empty(),
                "panel_dialogue_mode hides all field sprites while map draws"
            );
            assert!(live_canvas.map_visible());
            assert_eq!(live_canvas.pixel_rgba(0, 0).unwrap()[3], 255);
        }
        if scene.vram_blanked() {
            let base_before = live_canvas.stats().base_redraws;
            if saw_vram_blanked && !out.redrawn {
                blanked_reuse = true;
            }
            saw_vram_blanked = true;
            assert!(!live_canvas.map_visible());
            assert!(live_canvas.sprites().is_empty());
            assert_eq!(live_canvas.pixel_rgba(0, 0), Some([0, 0, 0, 0]));
            assert_eq!(
                live_canvas.pixel_rgba(leader_rect.x as usize + 8, leader_rect.y as usize + 12),
                Some([0, 0, 0, 0])
            );
            assert_eq!(
                live_canvas.stats().base_redraws,
                base_before,
                "blanked frames must not redraw base_plane"
            );
        }
        if saw_panel_sprites_hidden && saw_vram_blanked && blanked_reuse {
            break;
        }
    }
    assert!(saw_panel_cutscene);
    assert!(
        saw_vram_blanked || saw_display_off,
        "panel cutscene $8005 must exercise VRAM blanking or display-off"
    );
    assert_eq!(live_canvas.stats().map_decodes, decodes_start);

    // 2. ClearPlanes (and picture DMA via set_map_blanked(true)) hides the map
    // planes while keeping visible sprites drawn over transparent [0, 0, 0, 0]!
    let clean_session = lit_field(tmp.path());
    let mut clean_anim = FieldAnimation::default();
    let clean_obs = clean_anim.enter_field(&clean_session);
    let mut plane_scene = SceneVisuals::default();
    let mut plane_canvas = FieldCanvas::new();
    plane_canvas
        .render_presentation(&clean_obs, &plane_scene, &overlay, vp)
        .unwrap();
    let base_redraws_before_blank = plane_canvas.stats().base_redraws;
    let map_decodes_before_blank = plane_canvas.stats().map_decodes;
    let clear_planes = RuntimeEvent::ScenePresentation {
        op: SceneOp::Presentation(PresentationOp::ClearPlanes),
        panel_dialogue_mode: false,
    };
    let rebuild = clean_anim.event(clean_session.runtime(), &clear_planes);
    plane_scene.observe_event(&clear_planes, rebuild);
    let blanked_obs = clean_anim.sample(&clean_session, None);

    // Strict mode refuses the scene-blanked map.
    assert_eq!(
        strict_canvas.render_observed_with_scene(&blanked_obs, &plane_scene, &overlay, vp),
        Err(Unsupported::Overlay("a scene-blanked field map"))
    );

    // Live presentation draws transparent background + opaque sprites!
    let out = plane_canvas
        .render_presentation(&blanked_obs, &plane_scene, &overlay, vp)
        .expect("ClearPlanes keeps sprites drawn over transparent map");
    assert!(out.redrawn);
    assert!(!plane_canvas.map_visible());
    assert_eq!(plane_canvas.pixel_rgba(0, 0), Some([0, 0, 0, 0]));
    assert_eq!(
        plane_canvas.covered(Rect::new(0, 0, 1, 1)),
        Err(Coverage::Uncovered { x: 0, y: 0 })
    );
    let leader_blanked = plane_canvas
        .sprites()
        .iter()
        .find(|s| s.object == FieldObject::Leader)
        .expect("leader stays visible during ClearPlanes");
    let mut opaque_leader_pixels = 0usize;
    for y in leader_blanked.rect.y..leader_blanked.rect.y + leader_blanked.rect.height {
        for x in leader_blanked.rect.x..leader_blanked.rect.x + leader_blanked.rect.width {
            if plane_canvas.pixel_rgba(x as usize, y as usize).unwrap()[3] == 255 {
                opaque_leader_pixels += 1;
            }
        }
    }
    assert!(
        opaque_leader_pixels > 0,
        "party leader renders opaque pixels over ClearPlanes"
    );
    assert_eq!(plane_canvas.stats().base_redraws, base_redraws_before_blank);

    // Stationary ClearPlanes tick hits full-frame cache.
    assert!(
        !plane_canvas
            .render_presentation(&blanked_obs, &plane_scene, &overlay, vp)
            .unwrap()
            .redrawn
    );

    // ReloadMapChunks restores map visibility and reuses cached base_plane!
    let reload_chunks = RuntimeEvent::ScenePresentation {
        op: SceneOp::Presentation(PresentationOp::ReloadMapChunks),
        panel_dialogue_mode: false,
    };
    let rebuild = clean_anim.event(clean_session.runtime(), &reload_chunks);
    plane_scene.observe_event(&reload_chunks, rebuild);
    let restored_obs = clean_anim.sample(&clean_session, None);
    let restored = plane_canvas
        .render_presentation(&restored_obs, &plane_scene, &overlay, vp)
        .expect("ReloadMapChunks restores map");
    assert!(restored.redrawn);
    assert!(plane_canvas.map_visible());
    assert_eq!(
        plane_canvas.stats().base_redraws,
        base_redraws_before_blank,
        "cached base_plane survived ClearPlanes blanking without redraw"
    );
    assert_eq!(plane_canvas.stats().map_decodes, map_decodes_before_blank);
    plane_canvas
        .covered(NATIVE_RECT)
        .expect("strict coverage restored after ReloadMapChunks");
}

#[test]
fn interrupted_scenes_fallback_npcs_and_ties_preserve_strict_refusals() {
    use psiv_core::{CharId, PresentationOp, SceneFault, SceneOp};

    let scratch = psiv_testkit::scratch_dir("canvas-live-fault-and-neg");
    psiv_testkit::editable_copy(&psiv_testkit::sandbox_pack(), scratch.path());
    // Add one packed temporary sheet ($035C/$03BA) so we can test both an
    // unrecorded temporary-node feet-Y tie and a FallbackMapNpc on slot 0.
    let mut temp_pal = vec![[0u8, 0, 0]; 16];
    temp_pal[1] = [15, 240, 180];
    std::fs::write(
        scratch.join("presentation/temp_tie.png"),
        png::encode_indexed(16, 24, &[1u8; 16 * 24], &temp_pal, &[0]).unwrap(),
    )
    .unwrap();
    let panels_path = scratch.join(psiv_data::PRESENTATION_FILE);
    let mut panels: Value = serde_json::from_slice(&std::fs::read(&panels_path).unwrap()).unwrap();
    panels["temporary_objects"] = json!([{
        "object_id": 0x035Cu16,
        "art_tile": 0x03BAu16,
        "png": "presentation/temp_tie.png",
        "frame_width": 16,
        "frame_height": 24,
        "origin_x": 8,
        "origin_y": 24,
        "sequences": {
            "idle_down": {"frames": [{"index": 0, "duration_ticks": 8}]}
        }
    }]);
    std::fs::write(&panels_path, serde_json::to_vec_pretty(&panels).unwrap()).unwrap();

    let overlay = PackOverlay::base(scratch.path());
    let session = field(scratch.path());
    let mut animation = FieldAnimation::default();
    let mut scene = SceneVisuals::default();
    let mut live_canvas = FieldCanvas::new();
    let mut strict_canvas = FieldCanvas::new();
    let vp = FieldViewport::for_session(&session);

    let entered = animation.enter_field(&session);
    live_canvas
        .render_presentation(&entered, &scene, &overlay, vp)
        .unwrap();
    let leader_rect = live_canvas
        .sprites()
        .iter()
        .find(|s| s.object == FieldObject::Leader)
        .unwrap()
        .rect;
    let leader_anchor = (leader_rect.x + 8, leader_rect.y + leader_rect.height);

    // 1. Unrecorded temporary-node equal-feet-Y tie on an ordinary field:
    // live presentation keeps opaque sprite pixels in RGBA8 (no hole!) while
    // leaving the overlap pixel strictly uncovered; strict mode zeroes/uncovers it.
    let create_tie = RuntimeEvent::ScenePresentation {
        op: SceneOp::CreateFieldObject {
            slot: 9,
            object_id: 0x035C,
            art_tile: 0x03BA,
            x: leader_anchor.0,
            y: leader_anchor.1,
        },
        panel_dialogue_mode: false,
    };
    let rebuild = animation.event(session.runtime(), &create_tie);
    scene.observe_event(&create_tie, rebuild);
    let tied = animation.sample(&session, None);

    live_canvas
        .render_presentation(&tied, &scene, &overlay, vp)
        .expect("live presentation draws unrecorded tie");
    strict_canvas
        .render_observed_with_scene(&tied, &scene, &overlay, vp)
        .expect("strict canvas runs on unrecorded tie");
    let (overlap_x, overlap_y) = match strict_canvas.covered(leader_rect) {
        Err(Coverage::Uncovered { x, y }) => (x, y),
        other => panic!("expected an uncovered tie overlap pixel in leader_rect, got {other:?}"),
    };
    assert_eq!(
        live_canvas.covered(Rect::new(overlap_x as i32, overlap_y as i32, 1, 1)),
        Err(Coverage::Uncovered {
            x: overlap_x,
            y: overlap_y
        }),
        "unrecorded tie stays uncovered in live presentation"
    );
    assert_eq!(
        live_canvas.pixel_rgba(overlap_x, overlap_y).unwrap()[3],
        255,
        "live presentation preserves opaque sprite pixel instead of punching a transparent hole"
    );
    assert_eq!(
        strict_canvas.pixel_rgba(overlap_x, overlap_y),
        Some([0, 0, 0, 0]),
        "strict verification keeps exact uncover zeroing"
    );

    // Live draws never mutate animation or sprite order; observation via
    // `sample_with_scene` records temporary slots and resolves the tie before draw.
    let before = animation.sprite_order().clone();
    let mut surface = FieldCanvas::new();
    let draw = |surface: &mut FieldCanvas, anim: &FieldAnimation, visuals: &SceneVisuals| {
        surface
            .present_live(&session, anim, visuals, &overlay, vp, None)
            .unwrap()
    };
    draw(&mut surface, &animation, &scene);
    assert_eq!(animation.sprite_order(), &before);
    assert_eq!(surface.rgba(), live_canvas.rgba());
    let draws = surface.stats().frame_redraws;
    let sheets = TemporarySheets::load(&overlay).unwrap();
    let _ = animation.sample_with_scene(&session, None, &mut scene, &sheets);
    assert_ne!(animation.sprite_order(), &before);
    let after = animation.sprite_order().clone();
    assert!(draw(&mut surface, &animation, &scene).redrawn);
    assert!(!draw(&mut surface, &animation, &scene).redrawn);
    assert_eq!(surface.stats().frame_redraws, draws + 1);
    assert_eq!(animation.sprite_order(), &after);
    assert!(
        surface.covered(leader_rect).is_err(),
        "unbound poses cannot certify pixels"
    );

    let proven = animation.sample_with_scene(&session, None, &mut scene, &sheets);
    live_canvas
        .render_presentation(&proven, &scene, &overlay, vp)
        .unwrap();
    live_canvas
        .covered(leader_rect)
        .expect("observed temporary node tie restores strict coverage");
    assert_eq!(surface.rgba(), live_canvas.rgba());
    assert_eq!(
        live_canvas.to_layer().as_ref(),
        Some(&proven.field_layer_with_scene(&scene, &overlay).unwrap())
    );

    // 2. Interrupted / faulted scene retains:
    // - ClearPlanes map blanking
    // - SetCharacterVisible hide on leader
    // - FallbackMapNpc temporary object on map NPC slot 0 moved to a new destination!
    let ops = [
        RuntimeEvent::ScenePresentation {
            op: SceneOp::Presentation(PresentationOp::ClearPlanes),
            panel_dialogue_mode: false,
        },
        RuntimeEvent::ScenePresentation {
            op: SceneOp::Presentation(PresentationOp::SetCharacterVisible {
                who: CharId(0),
                visible: false,
            }),
            panel_dialogue_mode: false,
        },
        RuntimeEvent::ScenePresentation {
            op: SceneOp::ObjectAnimation {
                slot: 0,
                object_id: 0x0214,
                art_tile: 0x0179,
                frames: 20,
            },
            panel_dialogue_mode: false,
        },
        RuntimeEvent::ScenePresentation {
            op: SceneOp::Presentation(PresentationOp::SetObjectDestination {
                slot: 0,
                x: 200,
                y: 120,
            }),
            panel_dialogue_mode: false,
        },
        RuntimeEvent::SceneFaulted {
            fault: SceneFault::BadWrite,
        },
    ];
    for ev in &ops {
        let rebuild = animation.event(session.runtime(), ev);
        scene.observe_event(ev, rebuild);
    }
    let faulted = animation.sample(&session, None);

    // Strict mode refuses the faulted scene and clears its canvas.
    assert_eq!(
        strict_canvas.render_observed_with_scene(&faulted, &scene, &overlay, vp),
        Err(Unsupported::Overlay(
            "a faulted scene with retained visibility"
        ))
    );
    assert_eq!(strict_canvas.viewport(), None);

    // Live presentation keeps drawing the retained blanked map, hidden leader,
    // and FallbackMapNpc moved to (200, 120), while withholding strict coverage.
    live_canvas
        .render_presentation(&faulted, &scene, &overlay, vp)
        .expect("live presentation keeps drawing after SceneFaulted");
    assert!(!live_canvas.map_visible());
    assert_eq!(live_canvas.pixel_rgba(0, 0), Some([0, 0, 0, 0]));
    assert!(
        live_canvas
            .sprites()
            .iter()
            .all(|s| s.object != FieldObject::Leader),
        "retained leader hide honored after fault"
    );
    let fallback_npc = live_canvas
        .sprites()
        .iter()
        .find(|s| s.object == FieldObject::Object(0))
        .expect("FallbackMapNpc drives map NPC slot 0");
    assert_eq!(fallback_npc.rect.x + 8, 200);
    assert_eq!(fallback_npc.rect.y + fallback_npc.rect.height, 120);
    assert_eq!(
        live_canvas.covered(Rect::new(0, 0, 1, 1)),
        Err(Coverage::Uncovered { x: 0, y: 0 })
    );

    // 3. Deliberate negative controls: non-observable strict errors MUST still
    // be refused even in `render_presentation` and clear the presented frame!
    // (a) Out-of-sync SceneVisuals (missed SceneEnded reset).
    let ended = RuntimeEvent::SceneEnded;
    let rebuild = animation.event(session.runtime(), &ended);
    assert!(rebuild);
    let desynced = animation.sample(&session, None);
    let err = live_canvas
        .render_presentation(&desynced, &scene, &overlay, vp)
        .expect_err("out-of-sync SceneVisuals must be refused in live presentation");
    assert!(
        matches!(err, Unsupported::Sprite(ref msg) if msg.contains("missed a scene reset")),
        "{err:?}"
    );
    assert_eq!(live_canvas.viewport(), None);
    assert!(live_canvas.rgba().is_empty());

    // Once SceneVisuals catches up on SceneEnded, live presentation recovers cleanly
    // and restores full strict coverage.
    scene.observe_event(&ended, rebuild);
    live_canvas
        .render_presentation(&desynced, &scene, &overlay, vp)
        .expect("synced SceneEnded recovers cleanly");
    assert!(live_canvas.map_visible());
    live_canvas
        .covered(NATIVE_RECT)
        .expect("strict coverage restored after SceneEnded");

    // (b) Non-field mode (Title screen) is still refused and clears canvas.
    let title = Session::start(GameData::load(scratch.path()).unwrap())
        .power_on()
        .unwrap();
    let mut title_anim = FieldAnimation::default();
    let title_field = title_anim.sample(&title, None);
    assert_eq!(
        live_canvas.render_presentation(&title_field, &SceneVisuals::default(), &overlay, vp),
        Err(Unsupported::Mode("title"))
    );
    assert_eq!(live_canvas.viewport(), None);
    assert!(live_canvas.rgba().is_empty());

    // (c) Wrapping map smaller than viewport is still refused in live presentation.
    let narrow = wrapping_sandbox("canvas-live-narrow-wrap", 12, 10, json!([]));
    let narrow_overlay = PackOverlay::base(narrow.path());
    let narrow_session = world_session(narrow.path(), 6, 5);
    let mut narrow_anim = FieldAnimation::default();
    let narrow_field = narrow_anim.enter_field(&narrow_session);
    let narrow_cam = narrow_session.runtime().camera().position();
    let err = live_canvas
        .render_presentation(
            &narrow_field,
            &SceneVisuals::default(),
            &narrow_overlay,
            FieldViewport::new(narrow_cam, 400, 226).unwrap(),
        )
        .expect_err("wrapping map smaller than viewport must still refuse");
    assert!(
        matches!(err, Unsupported::Sprite(ref msg) if msg.contains("smaller than the viewport")),
        "{err:?}"
    );
    assert_eq!(live_canvas.viewport(), None);
}

#[test]
fn live_presentation_renders_scroll_tunnels_and_effect_gaps_without_strict_coverage() {
    let cases: [(&str, &str, Value, &str); 5] = [
        (
            "canvas-live-tunnels",
            "map_updates",
            json!([{
                "index": 1,
                "routine": "MapUpdate_Tunnels",
                "address": "0x054C00",
                "program": {"kind": "tunnels"}
            }]),
            "line scroll",
        ),
        (
            "canvas-live-scroll",
            "map_updates",
            json!([{
                "index": 2,
                "routine": "MapUpdate_SineScroll",
                "address": "0x055000",
                "program": {"kind": "scroll", "mode": "signed", "samples": vec![0u8; 256]}
            }]),
            "line scroll",
        ),
        (
            "canvas-live-unsupported-update",
            "map_updates",
            json!([{
                "index": 3,
                "routine": "MapUpdate_Unmodeled",
                "address": "0x055100",
                "program": {"kind": "unsupported", "missing": "test scroll buffer"}
            }]),
            "map update 0x03, which needs test scroll buffer",
        ),
        (
            "canvas-live-unresolved-layout",
            "map_effects",
            json!([{
                "entry": 1,
                "decoded": true,
                "paths": [{
                    "unconditional": true,
                    "writes": [{"kind": "layout_write"}]
                }]
            }]),
            "layout writes the pack has not resolved",
        ),
        (
            "canvas-live-undecoded-effect",
            "map_effects",
            json!([{
                "entry": 1,
                "decoded": false,
                "reason": "synthetic undecoded"
            }]),
            "map effect entries the pack has not decoded",
        ),
    ];

    for (label, field_key, patch_value, expected_refusal) in cases {
        let scratch = psiv_testkit::scratch_dir(label);
        psiv_testkit::editable_copy(&psiv_testkit::sandbox_pack(), scratch.path());
        let record_path = scratch.join(TOWN_JSON);
        let mut record: Value =
            serde_json::from_slice(&std::fs::read(&record_path).unwrap()).unwrap();
        record[field_key] = patch_value;
        if field_key == "map_updates" {
            record["map_update_palette"] = json!(vec![0_u16; 64]);
            set_sprite_cram_lines(scratch.path());
        }
        std::fs::write(&record_path, serde_json::to_vec_pretty(&record).unwrap()).unwrap();

        let overlay = PackOverlay::base(scratch.path());
        let session = field(scratch.path());
        let mut animation = FieldAnimation::default();
        let scene = SceneVisuals::default();
        let mut live_canvas = FieldCanvas::new();
        let mut strict_canvas = FieldCanvas::new();

        let entered = animation.enter_field(&session);
        let vp = FieldViewport::for_session(&session);

        // Strict verification still refuses every unmodeled map effect.
        assert_eq!(
            strict_canvas.render_observed_with_scene(&entered, &scene, &overlay, vp),
            Err(Unsupported::Effect(expected_refusal.to_owned())),
            "{label}: strict canvas must keep refusing {expected_refusal}"
        );
        assert_eq!(strict_canvas.viewport(), None);

        // Live presentation renders the active map picture and sprites into
        // RGBA8 while withholding strict verification coverage.
        let first = live_canvas
            .render_presentation(&entered, &scene, &overlay, vp)
            .unwrap_or_else(|err| panic!("{label}: live presentation refused: {err}"));
        assert!(first.redrawn, "{label}: initial draw must rasterize");
        assert!(live_canvas.map_visible(), "{label}: map stays visible");
        assert_eq!(
            live_canvas.pixel_rgba(0, 0).unwrap()[3],
            255,
            "{label}: base pixels stay opaque"
        );
        assert!(
            live_canvas
                .sprites()
                .iter()
                .any(|sprite| sprite.object == FieldObject::Leader),
            "{label}: leader sprite stays placed"
        );
        assert_eq!(
            live_canvas.covered(Rect::new(0, 0, 1, 1)),
            Err(Coverage::Uncovered { x: 0, y: 0 }),
            "{label}: effect gap must withhold strict coverage"
        );
        assert_eq!(
            live_canvas.pixel(0, 0),
            Some([0, 0, 0]),
            "{label}: strict pixel read sees uncovered"
        );

        // Stationary repeat hits the frame cache without redrawing.
        let repeat = live_canvas
            .render_presentation(&entered, &scene, &overlay, vp)
            .expect("stationary repeat");
        assert!(!repeat.redrawn, "{label}: stationary repeat hits cache");
    }
}

#[test]
fn live_presentation_tracks_damped_split_camera_planes_and_withholds_coverage() {
    let scratch = wrapping_sandbox("canvas-live-split-planes", 14, 10, json!([]));
    let record_path = scratch.join("maps/000_SandboxWorld.json");
    let mut record: Value = serde_json::from_slice(&std::fs::read(&record_path).unwrap()).unwrap();
    record["map_update_palette"] = json!(vec![0_u16; 64]);
    set_sprite_cram_lines(scratch.path());
    record["map_updates"] = json!([{
        "index": 5,
        "routine": "MapUpdate_CameraDamp",
        "address": "0x054B9C",
        "program": {"kind": "camera", "foreground": false, "x_shift": 1, "y_shift": 1}
    }]);
    std::fs::write(&record_path, serde_json::to_vec_pretty(&record).unwrap()).unwrap();

    let overlay = PackOverlay::base(scratch.path());
    let sheets = TemporarySheets::load(&overlay).unwrap();
    let mut session = world_session(scratch.path(), 6, 5);
    let mut animation = FieldAnimation::default();
    let mut scene = SceneVisuals::default();
    let mut live_canvas = FieldCanvas::new();
    let mut strict_canvas = FieldCanvas::new();

    // Before walking, FG and BG share the exact same camera position, so live
    // presentation proves full strict coverage and matches strict rendering.
    let initial = animation.enter_field_with_scene(&session, &mut scene, &sheets);
    let vp0 = FieldViewport::for_session(&session);
    assert_eq!(
        session
            .runtime()
            .camera()
            .position_on(CameraPlane::Foreground),
        session
            .runtime()
            .camera()
            .position_on(CameraPlane::Background)
    );
    live_canvas
        .render_presentation(&initial, &scene, &overlay, vp0)
        .expect("aligned initial presentation draws");
    strict_canvas
        .render_observed_with_scene(&initial, &scene, &overlay, vp0)
        .expect("aligned initial strict draws");
    live_canvas
        .covered(NATIVE_RECT)
        .expect("aligned camera proves full strict coverage");
    assert_eq!(live_canvas.to_layer(), strict_canvas.to_layer());

    // Walking right triggers `UpdateProgram::Camera` damping on BG so FG and BG
    // scroll apart, matching retail parallax/damped maps (e.g. map 132).
    let mut saw_split = false;
    let decodes_before = live_canvas.stats().map_decodes;
    for _ in 0..16 {
        animation.begin_tick(&mut scene, Some(session.activity()));
        let frame = session.frame(Pad::new(Button::Right));
        let observed = animation
            .observe_with_scene(&session, &frame, &mut scene, &sheets)
            .expect("field observed");
        let camera = session.runtime().camera();
        let vp = FieldViewport::for_session(&session);
        let out = live_canvas
            .render_presentation(&observed, &scene, &overlay, vp)
            .expect("live presentation keeps drawing across split FG/BG planes");
        if camera.position_on(CameraPlane::Foreground)
            != camera.position_on(CameraPlane::Background)
        {
            saw_split = true;
            assert!(out.redrawn);
            assert!(live_canvas.map_visible());
            assert_eq!(live_canvas.pixel_rgba(0, 0).unwrap()[3], 255);
            assert!(
                live_canvas
                    .sprites()
                    .iter()
                    .any(|sprite| sprite.object == FieldObject::Leader)
            );
            assert_eq!(
                live_canvas.covered(Rect::new(0, 0, 1, 1)),
                Err(Coverage::Uncovered { x: 0, y: 0 }),
                "split FG/BG planes must withhold strict coverage"
            );
            let strict_err = strict_canvas
                .render_observed_with_scene(&observed, &scene, &overlay, vp)
                .expect_err("strict canvas must keep refusing split FG/BG planes");
            assert!(
                matches!(strict_err, Unsupported::Effect(ref msg) if msg.contains("the planes scrolled apart")),
                "{strict_err:?}"
            );
            assert_eq!(strict_canvas.viewport(), None);

            // Repeating the same split-plane frame hits the frame cache.
            let repeat = live_canvas
                .render_presentation(&observed, &scene, &overlay, vp)
                .expect("stationary split-plane repeat");
            assert!(!repeat.redrawn);
            break;
        }
    }
    assert!(
        saw_split,
        "walking with BG camera damping must split FG and BG"
    );
    assert_eq!(
        live_canvas.stats().map_decodes,
        decodes_before,
        "split-plane camera pan never re-decodes the map"
    );
}
