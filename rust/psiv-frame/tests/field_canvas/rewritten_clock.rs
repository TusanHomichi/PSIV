//! Shared simulation-step observation tests for rewritten map NPC playback
//! clocks across `FieldCanvas::render_presentation`, strict observed renders,
//! repeated/skipped draws, re-entry, hidden screens, stale state and faults.

use psiv_core::{ActorRef, PresentationOp, SceneFault, SceneOp};
use psiv_data::{GameData, PackOverlay};
use psiv_frame::animation::FieldAnimation;
use psiv_frame::field::actors::TemporarySheets;
use psiv_frame::field::{FieldCanvas, FieldObject, FieldViewport, field_layer};
use psiv_frame::scene::SceneVisuals;
use psiv_frame::software::Unsupported;
use psiv_frame::{Coverage, Rect};
use psiv_pack::png;
use psiv_runtime::{Pad, RuntimeEvent, Session};
use serde_json::{Value, json};

use crate::fixture::guide_npc_json;
use crate::sandbox::{TOWN_JSON, field, world_session, wrapping_sandbox};

const FRAME0_RGB: [u8; 3] = [220, 60, 40];
const FRAME1_RGB: [u8; 3] = [40, 210, 80];
const FRAME2_RGB: [u8; 3] = [50, 120, 230];
const TEMP_SHADOW_RGB: [u8; 3] = [240, 200, 40];

fn write_three_frame_strip(path: &std::path::Path) {
    let mut pixels = Vec::with_capacity(48 * 24);
    for _y in 0..24 {
        for x in 0..48 {
            let index = match x {
                0..16 => 1,
                16..32 => 2,
                _ => 3,
            };
            pixels.push(index);
        }
    }
    let mut palette = vec![[0u8, 0, 0]; 16];
    palette[1] = FRAME0_RGB;
    palette[2] = FRAME1_RGB;
    palette[3] = FRAME2_RGB;
    std::fs::write(
        path,
        png::encode_indexed(48, 24, &pixels, &palette, &[0]).expect("three-frame strip encodes"),
    )
    .unwrap();
}

fn write_solid_strip(path: &std::path::Path, rgb: [u8; 3]) {
    let mut palette = vec![[0u8, 0, 0]; 16];
    palette[1] = rgb;
    std::fs::write(
        path,
        png::encode_indexed(16, 24, &[1u8; 16 * 24], &palette, &[0]).expect("solid strip encodes"),
    )
    .unwrap();
}

fn collapse_sheet_json(
    object_id: u16,
    art_tile: u16,
    png_rel: &str,
    load_art: Option<(&str, &str)>,
) -> Value {
    let mut entry = json!({
        "object_id": object_id,
        "art_tile": art_tile,
        "png": png_rel,
        "frame_width": 16,
        "frame_height": 24,
        "origin_x": 8,
        "origin_y": 24,
        "sequences": {
            "collapse": {
                "frames": [
                    {"index": 0, "duration_ticks": 2},
                    {"index": 1, "duration_ticks": 2},
                    {"index": 2, "duration_ticks": 2}
                ]
            }
        },
        "playback_sequence": "collapse",
        "playback_once": true
    });
    if let Some((source_rom_addr, destination_tile)) = load_art {
        entry["load_art"] = json!({
            "source_rom_addr": source_rom_addr,
            "destination_tile": destination_tile
        });
    }
    entry
}

fn rewritten_town_sandbox(
    label: &str,
    record_art_tile: u32,
    sheet_art_tile: u16,
    load_art: Option<(&str, &str)>,
    include_temp_shadow: bool,
) -> psiv_testkit::TempDir {
    let scratch = psiv_testkit::scratch_dir(label);
    psiv_testkit::editable_copy(&psiv_testkit::sandbox_pack(), scratch.path());
    let map_path = scratch.join(TOWN_JSON);
    let mut record: Value = serde_json::from_slice(&std::fs::read(&map_path).unwrap()).unwrap();
    record["npcs"][0]["art_tile"] = json!(record_art_tile);
    record["map_effects"] = json!([{
        "entry": 0,
        "decoded": true,
        "kinds": ["object_rewrite"],
        "paths": [{
            "unconditional": true,
            "writes": [{
                "kind": "object_rewrite",
                "object_index": 0,
                "object_id": 0x034Cu16
            }]
        }]
    }]);
    std::fs::write(&map_path, serde_json::to_vec_pretty(&record).unwrap()).unwrap();

    write_three_frame_strip(&scratch.join("presentation/rewritten_collapse.png"));
    let mut entries = vec![collapse_sheet_json(
        0x034C,
        sheet_art_tile,
        "presentation/rewritten_collapse.png",
        load_art,
    )];
    if include_temp_shadow {
        write_solid_strip(
            &scratch.join("presentation/temp_shadow.png"),
            TEMP_SHADOW_RGB,
        );
        entries.push(json!({
            "object_id": 0x035Cu16,
            "art_tile": 0x03BAu16,
            "png": "presentation/temp_shadow.png",
            "frame_width": 16,
            "frame_height": 24,
            "origin_x": 8,
            "origin_y": 24,
            "sequences": {
                "idle_down": {"frames": [{"index": 0, "duration_ticks": 8}]}
            }
        }));
    }
    let panels_path = scratch.join(psiv_data::PRESENTATION_FILE);
    let mut panels: Value = serde_json::from_slice(&std::fs::read(&panels_path).unwrap()).unwrap();
    panels["temporary_objects"] = json!(entries);
    std::fs::write(&panels_path, serde_json::to_vec_pretty(&panels).unwrap()).unwrap();
    scratch
}

fn rewritten_sprite(canvas: &FieldCanvas) -> &psiv_frame::field::FieldSprite {
    canvas
        .sprites()
        .iter()
        .find(|s| s.object == FieldObject::RewrittenObject(0))
        .expect("rewritten object 0 present")
}

fn assert_rewritten_frame_rgb(canvas: &FieldCanvas, expected_frame: i32, expected_rgb: [u8; 3]) {
    let sprite = rewritten_sprite(canvas);
    assert_eq!(sprite.frame, Some(expected_frame));
    let px = (sprite.rect.x + 4) as usize;
    let py = (sprite.rect.y + 4) as usize;
    assert_eq!(
        canvas.pixel_rgba(px, py),
        Some([expected_rgb[0], expected_rgb[1], expected_rgb[2], 255])
    );
}

#[test]
fn rewritten_clock_matches_across_presentation_strict_repeated_and_skipped_draws() {
    let mut customer_npc = guide_npc_json(0, 32, 26);
    customer_npc["art_tile"] = json!(0x372u32);
    let scratch = wrapping_sandbox(
        "canvas-rewritten-clock-scene94",
        24,
        20,
        json!([customer_npc]),
    );
    write_solid_strip(&scratch.join("presentation/dancer.png"), [230, 50, 190]);
    write_three_frame_strip(&scratch.join("presentation/customer_collapse.png"));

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
    temp_entries.push(collapse_sheet_json(
        0x034C,
        0x0372,
        "presentation/customer_collapse.png",
        Some(("0x14A1CC", "0x372")),
    ));
    let panels_path = scratch.join(psiv_data::PRESENTATION_FILE);
    let mut panels: Value = serde_json::from_slice(&std::fs::read(&panels_path).unwrap()).unwrap();
    panels["temporary_objects"] = json!(temp_entries);
    std::fs::write(&panels_path, serde_json::to_vec_pretty(&panels).unwrap()).unwrap();

    let overlay = PackOverlay::base(scratch.path());
    let sheets = TemporarySheets::load(&overlay).unwrap();

    // Runner A draws every tick (and repeats draws); Runner B skips every draw until post-scene.
    let mut session_a = world_session(scratch.path(), 30, 26);
    let mut anim_a = FieldAnimation::default();
    let mut scene_a = SceneVisuals::default();
    let mut canvas_a = FieldCanvas::new();
    let mut strict_canvas = FieldCanvas::new();

    let mut session_b = world_session(scratch.path(), 30, 26);
    let mut anim_b = FieldAnimation::default();
    let mut scene_b = SceneVisuals::default();
    let mut canvas_b = FieldCanvas::new();

    anim_a.enter_field_with_scene(&session_a, &mut scene_a, &sheets);
    anim_b.enter_field_with_scene(&session_b, &mut scene_b, &sheets);
    assert_eq!(scene_a.rewritten_start(0), None);
    assert_eq!(scene_b.rewritten_start(0), None);

    assert!(session_a.debug_start_event(0x0094));
    assert!(session_b.debug_start_event(0x0094));

    let mut saw_load_art_before_rewrite = false;
    let mut latched_tick = None;

    for _ in 0..1200 {
        anim_a.begin_tick(&mut scene_a, Some(session_a.activity()));
        let tick_a = anim_a.tick();
        let frame_a = session_a.frame(Pad::NEUTRAL);
        let obs_a = anim_a
            .observe_with_scene(&session_a, &frame_a, &mut scene_a, &sheets)
            .expect("runner A observes field");

        anim_b.begin_tick(&mut scene_b, Some(session_b.activity()));
        let frame_b = session_b.frame(Pad::NEUTRAL);
        anim_b
            .observe_with_scene(&session_b, &frame_b, &mut scene_b, &sheets)
            .expect("runner B observes field");

        // LoadArt arrives before SetObjectRoutine in $0094: must not latch early.
        if scene_a.art_loaded(0x14A1CC, 0x372) && scene_a.rewritten_start(0).is_none() {
            saw_load_art_before_rewrite = true;
        }
        assert_eq!(scene_a.rewritten_start(0), scene_b.rewritten_start(0));

        let vp = FieldViewport::for_session(&session_a);
        canvas_a
            .render_presentation(&obs_a, &scene_a, &overlay, vp)
            .expect("runner A renders live scene");
        if let Some(start) = scene_a.rewritten_start(0)
            && latched_tick.is_none()
        {
            latched_tick = Some(start);
            assert_eq!(start, tick_a);
            assert_rewritten_frame_rgb(&canvas_a, 0, FRAME0_RGB);
            // Repeated draw on the same tick is read-only and hits frame cache.
            let repeat = canvas_a
                .render_presentation(&obs_a, &scene_a, &overlay, vp)
                .expect("repeated live draw succeeds");
            assert!(!repeat.redrawn);
            assert_eq!(scene_a.rewritten_start(0), Some(start));
        }

        if !session_a.runtime().scene_active() {
            break;
        }
    }
    assert!(!session_a.runtime().scene_active());
    assert!(!session_b.runtime().scene_active());
    assert!(saw_load_art_before_rewrite);
    let start_tick = latched_tick.expect("rewritten customer latched on actual routine write");
    // SceneEnded reset_scene() must retain the latched start tick.
    assert_eq!(scene_a.rewritten_start(0), Some(start_tick));
    assert_eq!(scene_b.rewritten_start(0), Some(start_tick));

    // Despawn the unextracted flying coat (slot 7) so strict coverage is clean.
    let despawn = RuntimeEvent::NpcsDespawned { first: 7, count: 1 };
    let rebuild_a = anim_a.event(session_a.runtime(), &despawn);
    scene_a.observe_event(&despawn, rebuild_a);
    let rebuild_b = anim_b.event(session_b.runtime(), &despawn);
    scene_b.observe_event(&despawn, rebuild_b);

    // Advance post-scene ticks: age 2 -> frame 1, age 4 -> frame 2, age 6 -> holds frame 2.
    let mut checked_ages = Vec::new();
    while anim_a.tick() < start_tick + 6 {
        anim_a.begin_tick(&mut scene_a, Some(session_a.activity()));
        let tick_a = anim_a.tick();
        let frame_a = session_a.frame(Pad::NEUTRAL);
        let obs_a = anim_a
            .observe_with_scene(&session_a, &frame_a, &mut scene_a, &sheets)
            .unwrap();

        anim_b.begin_tick(&mut scene_b, Some(session_b.activity()));
        let frame_b = session_b.frame(Pad::NEUTRAL);
        let obs_b = anim_b
            .observe_with_scene(&session_b, &frame_b, &mut scene_b, &sheets)
            .unwrap();

        let age = tick_a - start_tick;
        let (expected_frame, expected_rgb) = match age {
            0..=1 => (0, FRAME0_RGB),
            2..=3 => (1, FRAME1_RGB),
            _ => (2, FRAME2_RGB),
        };

        let vp = FieldViewport::for_session(&session_a);
        canvas_a
            .render_presentation(&obs_a, &scene_a, &overlay, vp)
            .unwrap();
        assert_rewritten_frame_rgb(&canvas_a, expected_frame, expected_rgb);

        // Runner B draws only at age 2 and age 6 (skipped every prior draw) and matches A + strict.
        if age == 2 || age == 6 {
            checked_ages.push(age);
            canvas_b
                .render_presentation(&obs_b, &scene_b, &overlay, vp)
                .unwrap();
            strict_canvas
                .render_observed_with_scene(&obs_b, &scene_b, &overlay, vp)
                .unwrap();
            let layer = obs_b.field_layer_with_scene(&scene_b, &overlay).unwrap();

            assert_rewritten_frame_rgb(&canvas_b, expected_frame, expected_rgb);
            assert_eq!(canvas_a.rgba(), canvas_b.rgba());
            assert_eq!(canvas_b.rgba(), strict_canvas.rgba());
            assert_eq!(canvas_b.to_layer().as_ref(), Some(&layer));
            assert_eq!(strict_canvas.to_layer().as_ref(), Some(&layer));
            canvas_b
                .covered(rewritten_sprite(&canvas_b).rect)
                .expect("strict coverage proven on clean observed field");
            // Repeating draw on the same tick does not advance age or redraw.
            let again = canvas_b
                .render_presentation(&obs_b, &scene_b, &overlay, vp)
                .unwrap();
            assert!(!again.redrawn);
            assert_eq!(scene_b.rewritten_start(0), Some(start_tick));
        }
    }
    assert_eq!(checked_ages, vec![2, 6]);
}

#[test]
fn rewritten_clock_preserves_art_availability_set_art_tile_shadow_and_reentry() {
    let scratch = rewritten_town_sandbox(
        "canvas-rewritten-clock-precedence",
        0x024D,
        0x0372,
        Some(("0x14A1CC", "0x372")),
        true,
    );
    let overlay = PackOverlay::base(scratch.path());
    let sheets = TemporarySheets::load(&overlay).unwrap();
    let mut session = field(scratch.path());
    let mut anim = FieldAnimation::default();
    let mut scene = SceneVisuals::default();
    let mut live_canvas = FieldCanvas::new();
    let mut strict_canvas = FieldCanvas::new();
    let vp = FieldViewport::for_session(&session);

    fn step_tick(
        session: &mut Session,
        anim: &mut FieldAnimation,
        scene: &mut SceneVisuals,
        sheets: &TemporarySheets,
        events: &[RuntimeEvent],
    ) -> u64 {
        anim.begin_tick(scene, Some(session.activity()));
        let frame = session.frame(Pad::NEUTRAL);
        for ev in events {
            let rebuild = anim.event(session.runtime(), ev);
            scene.observe_event(ev, rebuild);
        }
        anim.observe_with_scene(session, &frame, scene, sheets)
            .expect("field observed");
        anim.tick()
    }

    // Tick 0: record tile $24D does not match ($34C, $372) sheet -> no latch.
    anim.enter_field_with_scene(&session, &mut scene, &sheets);
    assert_eq!(scene.rewritten_start(0), None);

    // Tick 1: SetArtTile to $372 without LoadArt -> still no latch; presentation marks incomplete.
    let set_tile = RuntimeEvent::ScenePresentation {
        op: SceneOp::SetArtTile {
            actor: ActorRef::Npc(0),
            tile: 0x0372,
        },
        panel_dialogue_mode: false,
    };
    {
        step_tick(&mut session, &mut anim, &mut scene, &sheets, &[set_tile]);
        assert_eq!(scene.rewritten_start(0), None);
        let obs = anim.sample(&session, None);
        live_canvas
            .render_presentation(&obs, &scene, &overlay, vp)
            .expect("presentation skips unloaded rewritten NPC");
        assert!(
            live_canvas
                .sprites()
                .iter()
                .all(|s| s.object != FieldObject::RewrittenObject(0))
        );
        assert_eq!(
            live_canvas.covered(Rect::new(0, 0, 1, 1)),
            Err(Coverage::Uncovered { x: 0, y: 0 })
        );
        assert!(matches!(
            strict_canvas.render_observed_with_scene(&obs, &scene, &overlay, vp),
            Err(Unsupported::Art(_))
        ));
    }

    // Tick 2: LoadArt arrives while slot 0 is shadowed by a 1-frame ObjectAnimation -> no latch yet!
    let temp_shadow = RuntimeEvent::ScenePresentation {
        op: SceneOp::ObjectAnimation {
            slot: 0,
            object_id: 0x035C,
            art_tile: 0x03BA,
            frames: 1,
        },
        panel_dialogue_mode: false,
    };
    let load_art = RuntimeEvent::ScenePresentation {
        op: SceneOp::LoadArt {
            rom_addr: 0x14A1CC,
            tile: 0x0372,
        },
        panel_dialogue_mode: false,
    };
    {
        step_tick(
            &mut session,
            &mut anim,
            &mut scene,
            &sheets,
            &[temp_shadow.clone(), load_art.clone()],
        );
        assert_eq!(scene.rewritten_start(0), None);
        let obs = anim.sample(&session, None);
        live_canvas
            .render_presentation(&obs, &scene, &overlay, vp)
            .unwrap();
        assert!(
            live_canvas
                .sprites()
                .iter()
                .any(|s| s.object == FieldObject::Temporary(0))
        );
    }

    // Tick 3: ObjectAnimation expires -> rewritten NPC unshadowed, latches at ACTUAL start (tick 3)!
    let actual_start = {
        let tick = step_tick(&mut session, &mut anim, &mut scene, &sheets, &[]);
        assert_eq!(tick, 3);
        assert_eq!(scene.rewritten_start(0), Some(3));
        let obs = anim.sample(&session, None);
        live_canvas
            .render_presentation(&obs, &scene, &overlay, vp)
            .unwrap();
        strict_canvas
            .render_observed_with_scene(&obs, &scene, &overlay, vp)
            .unwrap();
        assert_rewritten_frame_rgb(&live_canvas, 0, FRAME0_RGB);
        assert_eq!(live_canvas.rgba(), strict_canvas.rgba());
        tick
    };

    // Tick 4: shadowing an ALREADY-latched rewritten NPC preserves its start tick.
    step_tick(&mut session, &mut anim, &mut scene, &sheets, &[temp_shadow]);
    assert_eq!(scene.rewritten_start(0), Some(actual_start));

    // Tick 5 (age 2): temporary shadow expires -> resumes with original start tick (frame 1)!
    {
        step_tick(&mut session, &mut anim, &mut scene, &sheets, &[]);
        assert_eq!(scene.rewritten_start(0), Some(actual_start));
        let obs = anim.sample(&session, None);
        live_canvas
            .render_presentation(&obs, &scene, &overlay, vp)
            .unwrap();
        assert_rewritten_frame_rgb(&live_canvas, 1, FRAME1_RGB);
    }

    // Tick 6: SetArtTile to unmatched $24D clears the latched start.
    let unmatch_tile = RuntimeEvent::ScenePresentation {
        op: SceneOp::SetArtTile {
            actor: ActorRef::Npc(0),
            tile: 0x024D,
        },
        panel_dialogue_mode: false,
    };
    step_tick(
        &mut session,
        &mut anim,
        &mut scene,
        &sheets,
        &[unmatch_tile],
    );
    assert_eq!(scene.rewritten_start(0), None);

    // Tick 7: SetArtTile back to $372 (re-entry) latches fresh at tick 7 -> frame 0!
    let rematch_tile = RuntimeEvent::ScenePresentation {
        op: SceneOp::SetArtTile {
            actor: ActorRef::Npc(0),
            tile: 0x0372,
        },
        panel_dialogue_mode: false,
    };
    {
        step_tick(
            &mut session,
            &mut anim,
            &mut scene,
            &sheets,
            &[rematch_tile],
        );
        assert_eq!(scene.rewritten_start(0), Some(7));
        let obs = anim.sample(&session, None);
        live_canvas
            .render_presentation(&obs, &scene, &overlay, vp)
            .unwrap();
        assert_rewritten_frame_rgb(&live_canvas, 0, FRAME0_RGB);
    }

    // Tick 8: NpcsDespawned clears the slot's latched start; re-observing latches fresh at tick 8.
    let despawn0 = RuntimeEvent::NpcsDespawned { first: 0, count: 1 };
    let rebuild = anim.event(session.runtime(), &despawn0);
    scene.observe_event(&despawn0, rebuild);
    assert_eq!(scene.rewritten_start(0), None);
    {
        step_tick(&mut session, &mut anim, &mut scene, &sheets, &[]);
        assert_eq!(scene.rewritten_start(0), Some(8));
        let obs = anim.sample(&session, None);
        live_canvas
            .render_presentation(&obs, &scene, &overlay, vp)
            .unwrap();
        assert_rewritten_frame_rgb(&live_canvas, 0, FRAME0_RGB);
    }

    // Tick 9: FieldReload clears loaded_art, SetArtTile overrides, and rewritten_since.
    let field_reload = RuntimeEvent::ScenePresentation {
        op: SceneOp::Presentation(PresentationOp::FieldReload { setup: 1, fade: 0 }),
        panel_dialogue_mode: false,
    };
    step_tick(
        &mut session,
        &mut anim,
        &mut scene,
        &sheets,
        &[field_reload],
    );
    assert_eq!(scene.rewritten_start(0), None);
    assert!(!scene.art_loaded(0x14A1CC, 0x372));
    assert_eq!(scene.npc_art_tile(0), None);

    // Tick 10: re-applying SetArtTile + LoadArt after reload latches fresh at tick 10 (frame 0).
    let set_tile_again = RuntimeEvent::ScenePresentation {
        op: SceneOp::SetArtTile {
            actor: ActorRef::Npc(0),
            tile: 0x0372,
        },
        panel_dialogue_mode: false,
    };
    {
        step_tick(
            &mut session,
            &mut anim,
            &mut scene,
            &sheets,
            &[set_tile_again, load_art],
        );
        assert_eq!(scene.rewritten_start(0), Some(10));
        let obs = anim.sample(&session, None);
        live_canvas
            .render_presentation(&obs, &scene, &overlay, vp)
            .unwrap();
        assert_rewritten_frame_rgb(&live_canvas, 0, FRAME0_RGB);
    }
}

#[test]
fn rewritten_clock_honors_hidden_screens_stale_state_and_fault_controls() {
    let scratch = rewritten_town_sandbox(
        "canvas-rewritten-clock-hidden-fault",
        0x0372,
        0x0372,
        None,
        false,
    );
    let overlay = PackOverlay::base(scratch.path());
    let sheets = TemporarySheets::load(&overlay).unwrap();

    // 1. Hidden-screen policy: booting at Title must NOT latch at tick 0; latching waits
    //    until the actual field entry tick, and returning to Title + re-entering resets it.
    let data = GameData::load(scratch.path()).unwrap();
    let mut title_session = Session::start(data)
        .with_title_autostart(true)
        .power_on()
        .unwrap();
    let mut anim = FieldAnimation::default();
    let mut scene = SceneVisuals::default();
    let mut live_canvas = FieldCanvas::new();
    let mut strict_canvas = FieldCanvas::new();

    anim.enter_field_with_scene(&title_session, &mut scene, &sheets);
    assert!(title_session.title().is_some());
    assert_eq!(
        scene.rewritten_start(0),
        None,
        "Title screen must not latch rewritten NPCs at boot"
    );

    let mut entered_tick = None;
    for _ in 0..600 {
        anim.begin_tick(&mut scene, Some(title_session.activity()));
        let tick = anim.tick();
        let frame = title_session.frame(Pad::NEUTRAL);
        if let Some(obs) = anim.observe_with_scene(&title_session, &frame, &mut scene, &sheets) {
            entered_tick = Some(tick);
            assert!(tick > 10, "title ran hidden ticks before field entry");
            assert_eq!(scene.rewritten_start(0), Some(tick));
            let vp = FieldViewport::for_session(&title_session);
            live_canvas
                .render_presentation(&obs, &scene, &overlay, vp)
                .unwrap();
            strict_canvas
                .render_observed_with_scene(&obs, &scene, &overlay, vp)
                .unwrap();
            assert_rewritten_frame_rgb(&live_canvas, 0, FRAME0_RGB);
            assert_eq!(live_canvas.rgba(), strict_canvas.rgba());
            break;
        }
        assert_eq!(scene.rewritten_start(0), None);
    }
    let first_entry = entered_tick.expect("title autostart entered field");

    // Advance 2 ticks to frame 1, then return to Title and re-enter: re-entry latches fresh!
    for _ in 0..2 {
        anim.begin_tick(&mut scene, Some(title_session.activity()));
        let frame = title_session.frame(Pad::NEUTRAL);
        anim.observe_with_scene(&title_session, &frame, &mut scene, &sheets)
            .unwrap();
    }
    {
        let obs = anim.sample(&title_session, None);
        let vp = FieldViewport::for_session(&title_session);
        live_canvas
            .render_presentation(&obs, &scene, &overlay, vp)
            .unwrap();
        assert_rewritten_frame_rgb(&live_canvas, 1, FRAME1_RGB);
    }

    title_session.start_title();
    let mut reentry_tick = None;
    for _ in 0..600 {
        anim.begin_tick(&mut scene, Some(title_session.activity()));
        let tick = anim.tick();
        let frame = title_session.frame(Pad::NEUTRAL);
        if let Some(obs) = anim.observe_with_scene(&title_session, &frame, &mut scene, &sheets) {
            reentry_tick = Some(tick);
            assert!(tick > first_entry + 2);
            assert_eq!(scene.rewritten_start(0), Some(tick));
            let vp = FieldViewport::for_session(&title_session);
            live_canvas
                .render_presentation(&obs, &scene, &overlay, vp)
                .unwrap();
            assert_rewritten_frame_rgb(&live_canvas, 0, FRAME0_RGB);
            break;
        }
    }
    let reentry_start = reentry_tick.expect("second title autostart re-entered field");

    // 2. Camp menu is NOT a hidden screen: clock keeps advancing from reentry_start.
    assert!(title_session.open_camp_menu());
    for _ in 0..2 {
        anim.begin_tick(&mut scene, Some(title_session.activity()));
        let frame = title_session.frame(Pad::NEUTRAL);
        let obs = anim
            .observe_with_scene(&title_session, &frame, &mut scene, &sheets)
            .expect("camp keeps field observed");
        assert_eq!(scene.rewritten_start(0), Some(reentry_start));
        let vp = FieldViewport::for_session(&title_session);
        live_canvas
            .render_presentation(&obs, &scene, &overlay, vp)
            .unwrap();
    }
    assert_rewritten_frame_rgb(&live_canvas, 1, FRAME1_RGB);

    // 3. Unobserved snapshot and unobserved SceneVisuals refuse without mutating or guessing.
    let mut clean_session = field(scratch.path());
    let vp = FieldViewport::for_session(&clean_session);
    assert!(matches!(
        live_canvas.render_session(&clean_session, &overlay, vp),
        Err(Unsupported::Sprite(_))
    ));
    assert!(matches!(
        field_layer(&clean_session, &overlay),
        Err(Unsupported::Sprite(_))
    ));

    let mut clean_anim = FieldAnimation::default();
    let clean_tick = clean_anim.tick();
    let unobserved_field = clean_anim.enter_field(&clean_session);
    let unobserved_scene = SceneVisuals::default();
    assert!(matches!(
        live_canvas.render_presentation(&unobserved_field, &unobserved_scene, &overlay, vp),
        Err(Unsupported::Sprite(ref msg)) if msg.contains("without observed playback history")
    ));
    assert_eq!(live_canvas.viewport(), None);
    assert!(matches!(
        strict_canvas.render_observed_with_scene(&unobserved_field, &unobserved_scene, &overlay, vp),
        Err(Unsupported::Sprite(ref msg)) if msg.contains("without observed playback history")
    ));
    assert_eq!(unobserved_scene.rewritten_start(0), None);

    // 4. Stale SceneVisuals with future start tick (`start > anim.tick()`) is refused in both modes.
    assert!(reentry_start > clean_tick);
    assert!(matches!(
        live_canvas.render_presentation(&unobserved_field, &scene, &overlay, vp),
        Err(Unsupported::Sprite(ref msg)) if msg.contains("without observed playback history")
    ));
    assert_eq!(live_canvas.viewport(), None);
    assert!(matches!(
        strict_canvas.render_observed_with_scene(&unobserved_field, &scene, &overlay, vp),
        Err(Unsupported::Sprite(ref msg)) if msg.contains("without observed playback history")
    ));

    // 5. Fault controls: SceneFaulted keeps presentation rendering at observed age with uncovered
    //    coverage while strict renders refuse, and missed reload/reset stays refused everywhere.
    let mut fault_anim = FieldAnimation::default();
    let mut fault_scene = SceneVisuals::default();
    fault_anim.enter_field_with_scene(&clean_session, &mut fault_scene, &sheets);
    assert_eq!(fault_scene.rewritten_start(0), Some(0));

    let fault_ev = RuntimeEvent::SceneFaulted {
        fault: SceneFault::BadWrite,
    };
    let rebuild = fault_anim.event(clean_session.runtime(), &fault_ev);
    fault_scene.observe_event(&fault_ev, rebuild);

    for _ in 0..2 {
        fault_anim.begin_tick(&mut fault_scene, Some(clean_session.activity()));
        let frame = clean_session.frame(Pad::NEUTRAL);
        fault_anim
            .observe_with_scene(&clean_session, &frame, &mut fault_scene, &sheets)
            .unwrap();
    }
    let faulted = fault_anim.sample(&clean_session, None);
    assert_eq!(
        strict_canvas.render_observed_with_scene(&faulted, &fault_scene, &overlay, vp),
        Err(Unsupported::Overlay(
            "a faulted scene with retained visibility"
        ))
    );
    assert_eq!(strict_canvas.viewport(), None);
    assert_eq!(
        faulted.field_layer_with_scene(&fault_scene, &overlay),
        Err(Unsupported::Overlay(
            "a faulted scene with retained visibility"
        ))
    );
    live_canvas
        .render_presentation(&faulted, &fault_scene, &overlay, vp)
        .expect("faulted presentation keeps rendering at observed rewritten age");
    assert_rewritten_frame_rgb(&live_canvas, 1, FRAME1_RGB);
    assert_eq!(
        live_canvas.covered(Rect::new(0, 0, 1, 1)),
        Err(Coverage::Uncovered { x: 0, y: 0 }),
        "faulted scene must withhold strict coverage"
    );

    // Missed SceneEnded in SceneVisuals (stale state) is refused even in render_presentation.
    let ended = RuntimeEvent::SceneEnded;
    let rebuild = fault_anim.event(clean_session.runtime(), &ended);
    assert!(rebuild);
    let desynced = fault_anim.sample(&clean_session, None);
    assert!(matches!(
        live_canvas.render_presentation(&desynced, &fault_scene, &overlay, vp),
        Err(Unsupported::Sprite(ref msg)) if msg.contains("missed a scene reset")
    ));
    assert_eq!(live_canvas.viewport(), None);

    // Syncing SceneEnded clears fault, preserves rewritten_start(0) == Some(0), and restores strict coverage.
    fault_scene.observe_event(&ended, rebuild);
    assert_eq!(fault_scene.rewritten_start(0), Some(0));
    live_canvas
        .render_presentation(&desynced, &fault_scene, &overlay, vp)
        .unwrap();
    strict_canvas
        .render_observed_with_scene(&desynced, &fault_scene, &overlay, vp)
        .unwrap();
    assert_rewritten_frame_rgb(&live_canvas, 1, FRAME1_RGB);
    assert_eq!(live_canvas.rgba(), strict_canvas.rgba());
    live_canvas
        .covered(rewritten_sprite(&live_canvas).rect)
        .expect("strict coverage restored after SceneEnded");

    // Missed FieldReload in SceneVisuals is refused even in render_presentation.
    let reload = RuntimeEvent::ScenePresentation {
        op: SceneOp::Presentation(PresentationOp::FieldReload { setup: 1, fade: 0 }),
        panel_dialogue_mode: false,
    };
    let rebuild = fault_anim.event(clean_session.runtime(), &reload);
    assert!(rebuild);
    let stale_after_reload = fault_anim.sample(&clean_session, None);
    assert!(matches!(
        live_canvas.render_presentation(&stale_after_reload, &fault_scene, &overlay, vp),
        Err(Unsupported::Sprite(ref msg)) if msg.contains("missed a field reload")
    ));
    assert_eq!(live_canvas.viewport(), None);
}
