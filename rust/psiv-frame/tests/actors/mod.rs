//! Barrier beams and rewritten map NPCs on the sandbox pack.

use super::*;

#[test]
fn barrier_beams_draw_visible_mappings_omit_hidden_and_refuse_bad_art() {
    let beam1_id = psiv_data::FIELD_OBJECT_SYMBOLS
        .iter()
        .position(|&s| s == "BarrierBeam1")
        .expect("BarrierBeam1 symbol") as u16
        * 4;
    let beam2_id = psiv_data::FIELD_OBJECT_SYMBOLS
        .iter()
        .position(|&s| s == "BarrierBeam2")
        .expect("BarrierBeam2 symbol") as u16
        * 4;
    let rows = (50, 54);
    let scratch = lit_with_sprites("frame-beam-field", Some(2), rows);
    let map_path = scratch.join(TOWN_JSON);
    let mut record: Value = serde_json::from_slice(&std::fs::read(&map_path).unwrap()).unwrap();
    record["npcs"][0]["object_id"] = json!(beam1_id);
    record["npcs"][0]["symbol"] = json!("BarrierBeam1");
    record["npcs"][1]["object_id"] = json!(beam2_id);
    record["npcs"][1]["symbol"] = json!("BarrierBeam2");
    std::fs::write(&map_path, serde_json::to_vec_pretty(&record).unwrap()).unwrap();

    let npcs_path = scratch.join("sprites/npcs.json");
    let mut npcs_json: Value = serde_json::from_slice(&std::fs::read(&npcs_path).unwrap()).unwrap();
    // Non-5 durations prove beam mapping lookup ignores sequence durations.
    npcs_json["sheets"][0]["sequences"]["walk_down"]["frames"] = json!([
        {"index": 1, "duration_ticks": 12},
        {"index": 3, "duration_ticks": 12},
        {"index": 5, "duration_ticks": 12},
        {"index": 7, "duration_ticks": 12}
    ]);
    std::fs::write(&npcs_path, serde_json::to_vec_pretty(&npcs_json).unwrap()).unwrap();

    let mut session = field(scratch.path());
    assert!(session.runtime().cram().live);
    let overlay = PackOverlay::base(scratch.path());
    let mut animation = FieldAnimation::default();
    let initial = animation.enter_field(&session);

    let snap_sprites = field_sprites(&session).expect("snapshot places beams");
    let anim_sprites = initial.field_sprites().expect("observed places beams");
    let beam0 = sprite(&anim_sprites, FieldObject::Object(0));
    assert_eq!(beam0.frame, Some(1), "mapping 0 selects walk_down[0]");
    assert_eq!(beam0.rect, Rect::new(120, 40, 16, 24));
    assert_eq!(sprite(&snap_sprites, FieldObject::Object(0)), beam0);
    // BarrierBeam2 (even: true) starts hidden and is omitted rather than uncovered.
    assert!(
        anim_sprites
            .iter()
            .all(|s| s.object != FieldObject::Object(1))
    );
    assert!(
        snap_sprites
            .iter()
            .all(|s| s.object != FieldObject::Object(1))
    );

    let layer = initial.field_layer(&overlay).expect("beam layer draws");
    let map = map_layer(&session, &overlay).expect("map draws");
    let shadow = words();
    let guide_strip = strip(scratch.path(), "sprites/guide.png");
    layer.covered(beam0.rect).expect("visible beam is covered");
    let mut over_base = 0usize;
    let mut under_overlay = 0usize;
    for (x, y) in pixels(beam0.rect) {
        let own = guide_strip.at(1, beam0.rect.width, (x - beam0.rect.x, y - beam0.rect.y));
        let expected = if (rows.0..rows.1).contains(&y) {
            under_overlay += usize::from(own.is_some());
            cram_rgb(shadow[20])
        } else if let Some(index) = own {
            over_base += 1;
            cram_rgb(shadow[48 + usize::from(index)])
        } else {
            map.pixel(x as usize, y as usize).expect("base")
        };
        assert_eq!(
            layer.pixel(x as usize, y as usize),
            Some(expected),
            "({x}, {y})"
        );
    }
    assert!(over_base > 0 && under_overlay > 0);
    // Hidden beam leaves the base map covered and undisturbed.
    let hidden_rect = Rect::new(184, 56, 16, 24);
    layer
        .covered(hidden_rect)
        .expect("hidden beam keeps base covered");
    for (x, y) in pixels(hidden_rect) {
        assert_eq!(
            layer.pixel(x as usize, y as usize),
            map.pixel(x as usize, y as usize),
            "hidden ({x}, {y})"
        );
    }

    // Outside the retail $2D0..=$320 beam box, one tick hides BarrierBeam1 too.
    let mut scene = SceneVisuals::default();
    animation.begin_tick(&mut scene, Some(session.activity()));
    let frame = session.frame(Pad::NEUTRAL);
    let after = animation.observe(&session, &frame).unwrap();
    assert!(
        field_sprites(&session)
            .unwrap()
            .iter()
            .all(|s| s.object != FieldObject::Object(0))
    );
    assert!(
        after
            .field_sprites()
            .unwrap()
            .iter()
            .all(|s| s.object != FieldObject::Object(0))
    );
    let hidden_layer = after.field_layer(&overlay).unwrap();
    hidden_layer.covered(beam0.rect).expect("now hidden");
    for (x, y) in pixels(beam0.rect) {
        assert_eq!(
            hidden_layer.pixel(x as usize, y as usize),
            map.pixel(x as usize, y as usize)
        );
    }

    // Negative control: sheet lacking walk_down refuses beam placement.
    let bad_seq = psiv_testkit::scratch_dir("frame-beam-no-walk-down");
    psiv_testkit::editable_copy(scratch.path(), bad_seq.path());
    let mut bad_npcs: Value =
        serde_json::from_slice(&std::fs::read(bad_seq.join("sprites/npcs.json")).unwrap()).unwrap();
    let mut extra = bad_npcs["sheets"][0].clone();
    extra["id"] = json!("BeamNoWalkDown");
    extra["sequences"] =
        json!({"idle_down": {"frames": [{"index": 0, "duration_ticks": 8}], "loop": true}});
    bad_npcs["sheet_count"] = json!(2);
    bad_npcs["sheets"].as_array_mut().unwrap().push(extra);
    std::fs::write(
        bad_seq.join("sprites/npcs.json"),
        serde_json::to_vec_pretty(&bad_npcs).unwrap(),
    )
    .unwrap();
    let mut bad_map: Value =
        serde_json::from_slice(&std::fs::read(bad_seq.join(TOWN_JSON)).unwrap()).unwrap();
    bad_map["npcs"][0]["sprite"]["sheet"] = json!("BeamNoWalkDown");
    bad_map["npcs"][0]["sprite"]["walk_sequence"] = json!("idle_down");
    std::fs::write(
        bad_seq.join(TOWN_JSON),
        serde_json::to_vec_pretty(&bad_map).unwrap(),
    )
    .unwrap();
    assert!(matches!(
        field_sprites(&field(bad_seq.path())),
        Err(Unsupported::Art(_))
    ));

    // Negative control: active beam with no map sprite is refused.
    let no_sprite = psiv_testkit::scratch_dir("frame-beam-no-sprite");
    psiv_testkit::editable_copy(scratch.path(), no_sprite.path());
    let mut no_sprite_map: Value =
        serde_json::from_slice(&std::fs::read(no_sprite.join(TOWN_JSON)).unwrap()).unwrap();
    no_sprite_map["npcs"][0]["sprite"] = Value::Null;
    no_sprite_map["npcs"][0]["sprite_reason"] = json!("synthetic missing beam sprite");
    std::fs::write(
        no_sprite.join(TOWN_JSON),
        serde_json::to_vec_pretty(&no_sprite_map).unwrap(),
    )
    .unwrap();
    assert!(matches!(
        field_sprites(&field(no_sprite.path())),
        Err(Unsupported::Art(_))
    ));

    // Negative control: live palette with no CRAM line on the beam sheet is refused.
    let unlined = psiv_testkit::scratch_dir("frame-beam-unlined");
    psiv_testkit::editable_copy(scratch.path(), unlined.path());
    let mut unlined_npcs: Value =
        serde_json::from_slice(&std::fs::read(unlined.join("sprites/npcs.json")).unwrap()).unwrap();
    unlined_npcs["sheets"][0]
        .as_object_mut()
        .unwrap()
        .remove("palette");
    std::fs::write(
        unlined.join("sprites/npcs.json"),
        serde_json::to_vec_pretty(&unlined_npcs).unwrap(),
    )
    .unwrap();
    assert!(matches!(
        field_layer(&field(unlined.path()), &PackOverlay::base(unlined.path())),
        Err(Unsupported::Art(_))
    ));
}

#[test]
fn rewritten_npcs_draw_with_scene_state_and_refuse_missing_state_art_or_history() {
    use psiv_frame::field::actors::TemporarySheets;

    let rows = (50, 54);
    let scratch = lit_with_sprites("frame-rewritten-npc", Some(2), rows);
    let map_path = scratch.join(TOWN_JSON);
    let mut record: Value = serde_json::from_slice(&std::fs::read(&map_path).unwrap()).unwrap();
    record["npcs"][0]["art_tile"] = json!(0x372u32);
    record["map_effects"] = json!([{
        "entry": 0,
        "decoded": true,
        "kinds": ["object_rewrite"],
        "paths": [{
            "unconditional": true,
            "writes": [{
                "kind": "object_rewrite",
                "object_index": 0,
                "object_id": 0x34Cu16
            }]
        }]
    }]);
    std::fs::write(&map_path, serde_json::to_vec_pretty(&record).unwrap()).unwrap();

    // Two 16x24 frames side by side: frame 0 has index 5 on left half (0..8),
    // frame 1 has index 6 everywhere.
    let mut strip_pixels = Vec::with_capacity(32 * 24);
    for _y in 0..24 {
        for x in 0..32 {
            let index = match x {
                0..8 => 5,
                16..32 => 6,
                _ => 0,
            };
            strip_pixels.push(index);
        }
    }
    let palette: Vec<[u8; 3]> = (0..16u8).map(|i| [i, 1, 2]).collect();
    let png_bytes = png::encode_indexed(32, 24, &strip_pixels, &palette, &[0])
        .expect("rewritten strip encodes");
    std::fs::write(scratch.join("presentation/rewritten_34c.png"), png_bytes).unwrap();

    let panels_path = scratch.join(psiv_data::PRESENTATION_FILE);
    let write_panels = |extra: Value| {
        let mut panels: Value =
            serde_json::from_slice(&std::fs::read(&panels_path).unwrap()).unwrap();
        panels["temporary_objects"] = json!([extra]);
        std::fs::write(&panels_path, serde_json::to_vec_pretty(&panels).unwrap()).unwrap();
    };
    write_panels(json!({
        "object_id": 0x34Cu16,
        "art_tile": 0x372u16,
        "png": "presentation/rewritten_34c.png",
        "frame_width": 16,
        "frame_height": 24,
        "origin_x": 8,
        "origin_y": 24,
        "sequences": {
            "idle_down": {"frames": [{"index": 0, "duration_ticks": 8}]},
            "idle_up": {"frames": [{"index": 1, "duration_ticks": 8}]}
        },
        "load_art": {"source_rom_addr": "0x14A1CC", "destination_tile": "0x372"},
        "palette": {"cram_line": 3}
    }));

    let mut session = field(scratch.path());
    let overlay = PackOverlay::base(scratch.path());
    let mut animation = FieldAnimation::default();
    let start_tick = animation.tick();
    let field_draw = animation.enter_field(&session);
    let mut scene = SceneVisuals::default();

    // Without scene visuals both snapshot and observed layers refuse the rewritten NPC.
    assert!(matches!(
        field_sprites(&session),
        Err(Unsupported::Sprite(_))
    ));
    assert!(matches!(
        field_layer(&session, &overlay),
        Err(Unsupported::Sprite(_))
    ));
    assert!(matches!(
        field_draw.field_sprites(),
        Err(Unsupported::Sprite(_))
    ));
    assert!(matches!(
        field_draw.field_layer(&overlay),
        Err(Unsupported::Sprite(_))
    ));
    // With scene visuals, unloaded LoadArt is refused.
    assert!(matches!(
        field_draw.field_layer_with_scene(&scene, &overlay),
        Err(Unsupported::Art(_))
    ));

    // Once LoadArt is observed, the rewritten NPC draws on CRAM line 3 and suppresses Guide.
    scene.load_art(0x14A1CC, 0x372);
    let sheets = TemporarySheets::load(&overlay).unwrap();
    let sprites = field_draw
        .field_sprites_with_scene(&scene, &sheets)
        .unwrap();
    assert!(
        sprites.iter().all(|s| s.object != FieldObject::Object(0)),
        "original map sprite is suppressed"
    );
    let rewritten = sprite(&sprites, FieldObject::RewrittenObject(0));
    assert_eq!(rewritten.sheet, "temporary:0x034c:0x0372");
    assert_eq!(rewritten.frame, Some(0));
    assert_eq!(rewritten.rect, Rect::new(120, 40, 16, 24));

    let before = observed(&session);
    let layer = field_draw.field_layer_with_scene(&scene, &overlay).unwrap();
    assert_eq!(
        field_draw.field_layer_with_scene(&scene, &overlay).unwrap(),
        layer
    );
    assert_eq!(observed(&session), before);

    let map = map_layer(&session, &overlay).unwrap();
    let shadow = words();
    layer
        .covered(rewritten.rect)
        .expect("rewritten NPC covered");
    assert_eq!(layer.pixel(120, 40), Some(cram_rgb(shadow[48 + 5])));
    assert_eq!(layer.pixel(127, 55), Some(cram_rgb(shadow[48 + 5])));
    assert_eq!(layer.pixel(128, 40), map.pixel(128, 40));
    assert_eq!(layer.pixel(120, 50), Some(cram_rgb(shadow[20])));

    // Negative control: SetArtTile to an unmatched tile (like Event_RanchOwner) is refused.
    scene.set_npc_art_tile(0, 0x24D);
    assert!(matches!(
        field_draw.field_layer_with_scene(&scene, &overlay),
        Err(Unsupported::Sprite(_))
    ));
    scene.set_npc_art_tile(0, 0x372);
    assert!(field_draw.field_layer_with_scene(&scene, &overlay).is_ok());

    // Negative control: temporary scene object with no matching sheet stays refused.
    scene.create_field_object(5, 0x188, 0x3A5, 64, 64);
    assert!(matches!(
        field_draw.field_layer_with_scene(&scene, &overlay),
        Err(Unsupported::Sprite(_))
    ));

    // Authored play-once playback_sequence requires observed start tick and holds last frame.
    write_panels(json!({
        "object_id": 0x34Cu16,
        "art_tile": 0x372u16,
        "png": "presentation/rewritten_34c.png",
        "frame_width": 16,
        "frame_height": 24,
        "origin_x": 8,
        "origin_y": 24,
        "sequences": {
            "collapse": {"frames": [
                {"index": 0, "duration_ticks": 2},
                {"index": 1, "duration_ticks": 2}
            ]}
        },
        "playback_sequence": "collapse",
        "playback_once": true,
        "load_art": {"source_rom_addr": "0x14A1CC", "destination_tile": "0x372"},
        "palette": {"cram_line": 3}
    }));
    let playback_sheets = TemporarySheets::load(&overlay).unwrap();
    let mut playback_scene = SceneVisuals::default();
    playback_scene.load_art(0x14A1CC, 0x372);
    // Unobserved rewritten_start is refused without mutating playback_scene.
    assert!(matches!(
        field_draw.field_layer_with_scene(&playback_scene, &overlay),
        Err(Unsupported::Sprite(_))
    ));
    assert_eq!(playback_scene.rewritten_start(0), None);
    // Shared observation latches start at tick 0; frame 0 draws at tick 0, then frame 1 at ticks 2 and 6.
    let tick0_draw =
        animation.sample_with_scene(&session, None, &mut playback_scene, &playback_sheets);
    assert_eq!(playback_scene.rewritten_start(0), Some(start_tick));
    let tick0 = tick0_draw
        .field_layer_with_scene(&playback_scene, &overlay)
        .unwrap();
    assert_eq!(tick0.pixel(128, 40), map.pixel(128, 40));

    for tick in 1..=6 {
        animation.begin_tick(&mut playback_scene, Some(session.activity()));
        let frame = session.frame(Pad::NEUTRAL);
        let step = animation
            .observe_with_scene(&session, &frame, &mut playback_scene, &playback_sheets)
            .unwrap();
        if tick == 2 || tick == 6 {
            let drawn = step
                .field_layer_with_scene(&playback_scene, &overlay)
                .unwrap();
            assert_eq!(
                drawn.pixel(128, 40),
                Some(cram_rgb(shadow[48 + 6])),
                "tick {tick} shows/holds frame 1"
            );
        }
    }

    // Negative control: missing CRAM line on live palette is refused.
    write_panels(json!({
        "object_id": 0x34Cu16,
        "art_tile": 0x372u16,
        "png": "presentation/rewritten_34c.png",
        "frame_width": 16,
        "frame_height": 24,
        "origin_x": 8,
        "origin_y": 24,
        "sequences": {
            "collapse": {"frames": [{"index": 0, "duration_ticks": 2}]}
        },
        "playback_sequence": "collapse",
        "playback_once": true,
        "load_art": {"source_rom_addr": "0x14A1CC", "destination_tile": "0x372"}
    }));
    let step = animation.sample(&session, None);
    assert!(matches!(
        step.field_layer_with_scene(&playback_scene, &overlay),
        Err(Unsupported::Art(_))
    ));
}

#[test]
fn scene_created_temporary_objects_draw_with_full_state_and_refuse_unsafe_cases() {
    use psiv_core::{PresentationOp, SceneFault, SceneOp};
    use psiv_frame::field::actors::TemporarySheets;
    use psiv_frame::field::temporary::MOVING_PLATFORM_OBJECT_ID;
    use psiv_runtime::RuntimeEvent;

    let rows = (50, 54);
    let scratch = lit_with_sprites("frame-temporary-objects", Some(2), rows);

    // Three 16x24 frames side by side:
    // - frame 0: index 5 on left half (0..8)
    // - frame 1: index 6 everywhere (16..32)
    // - frame 2: index 7 on right half (40..48)
    let mut strip_pixels = Vec::with_capacity(48 * 24);
    for _y in 0..24 {
        for x in 0..48 {
            let index = match x {
                0..8 => 5,
                16..32 => 6,
                40..48 => 7,
                _ => 0,
            };
            strip_pixels.push(index);
        }
    }
    let palette: Vec<[u8; 3]> = (0..16u8).map(|i| [i, 1, 2]).collect();
    let png_bytes = png::encode_indexed(48, 24, &strip_pixels, &palette, &[0])
        .expect("temporary strip encodes");
    std::fs::write(scratch.join("presentation/temp_actor.png"), png_bytes).unwrap();

    let panels_path = scratch.join(psiv_data::PRESENTATION_FILE);
    let write_panels = |entries: Value| {
        let mut panels: Value =
            serde_json::from_slice(&std::fs::read(&panels_path).unwrap()).unwrap();
        panels["temporary_objects"] = entries;
        std::fs::write(&panels_path, serde_json::to_vec_pretty(&panels).unwrap()).unwrap();
    };
    write_panels(json!([
        {
            "object_id": 0x35Cu16,
            "art_tile": 0x3BAu16,
            "png": "presentation/temp_actor.png",
            "frame_width": 16,
            "frame_height": 24,
            "origin_x": 8,
            "origin_y": 24,
            "sequences": {
                "dance": {"frames": [
                    {"index": 0, "duration_ticks": 2},
                    {"index": 1, "duration_ticks": 2}
                ]},
                "walk_right": {"frames": [{"index": 2, "duration_ticks": 4}]},
                "idle_right": {"frames": [{"index": 2, "duration_ticks": 4}]},
                "walk_facing_0x10": {"frames": [{"index": 1, "duration_ticks": 4}]}
            },
            "playback_sequence": "dance",
            "playback_once": true,
            "load_art": {"source_rom_addr": "0x150000", "destination_tile": "0x3BA"},
            "palette": {"cram_line": 3}
        },
        {
            "object_id": MOVING_PLATFORM_OBJECT_ID,
            "art_tile": 0u16,
            "png": "presentation/temp_actor.png",
            "frame_width": 16,
            "frame_height": 24,
            "origin_x": 8,
            "origin_y": 24,
            "sequences": {
                "idle_down": {"frames": [{"index": 1, "duration_ticks": 8}]}
            },
            "palette": {"cram_line": 3}
        }
    ]));

    let mut session = field(scratch.path());
    let overlay = PackOverlay::base(scratch.path());
    let sheets = TemporarySheets::load(&overlay).unwrap();
    let mut animation = FieldAnimation::default();
    let mut scene = SceneVisuals::default();
    animation.enter_field(&session);

    // 1. Persistent temporary object in slot 0 suppresses map NPC 0, requires LoadArt,
    //    draws on CRAM line 3 under the priority overlay, and advances play-once elapsed.
    scene.create_field_object(0, 0x35C, 0x3BA, 48, 64);
    assert!(matches!(
        animation
            .sample(&session, None)
            .field_layer_with_scene(&scene, &overlay),
        Err(Unsupported::Art(_))
    ));
    scene.load_art(0x150000, 0x3BA);

    let before = observed(&session);
    let sprites = animation
        .sample(&session, None)
        .field_sprites_with_scene(&scene, &sheets)
        .unwrap();
    assert!(
        sprites.iter().all(|s| s.object != FieldObject::Object(0)),
        "temporary object suppresses underlying map NPC 0"
    );
    let temp0 = sprite(&sprites, FieldObject::Temporary(0));
    assert_eq!(temp0.sheet, "temporary:0x035c:0x03ba");
    assert_eq!(temp0.frame, Some(0));
    assert_eq!(temp0.rect, Rect::new(40, 40, 16, 24));

    let map = map_layer(&session, &overlay).unwrap();
    let shadow = words();
    let tick0 = animation
        .sample(&session, None)
        .field_layer_with_scene(&scene, &overlay)
        .unwrap();
    assert_eq!(
        animation
            .sample(&session, None)
            .field_layer_with_scene(&scene, &overlay)
            .unwrap(),
        tick0
    );
    assert_eq!(observed(&session), before);
    tick0.covered(temp0.rect).expect("temporary actor covered");
    assert_eq!(tick0.pixel(40, 40), Some(cram_rgb(shadow[48 + 5])));
    assert_eq!(tick0.pixel(48, 40), map.pixel(48, 40));
    assert_eq!(tick0.pixel(40, 50), Some(cram_rgb(shadow[20])));

    // Two field ticks advance activity-gated elapsed from 0 -> 2 (play-once holds frame 1).
    for _ in 0..2 {
        animation.begin_tick(&mut scene, Some(session.activity()));
        let frame = session.frame(Pad::NEUTRAL);
        animation
            .observe_with_scene(&session, &frame, &mut scene, &sheets)
            .unwrap();
    }
    let tick2 = animation
        .sample(&session, None)
        .field_layer_with_scene(&scene, &overlay)
        .unwrap();
    assert_eq!(tick2.pixel(48, 40), Some(cram_rgb(shadow[48 + 6])));

    // WalkObject moves right at 2px/tick and switches to walk_right (frame 2: right half index 7).
    scene.walk_object(0, 52, 64, false);
    animation.begin_tick(&mut scene, Some(session.activity()));
    let frame = session.frame(Pad::NEUTRAL);
    let walked = animation
        .observe_with_scene(&session, &frame, &mut scene, &sheets)
        .unwrap();
    let walked_sprites = walked.field_sprites_with_scene(&scene, &sheets).unwrap();
    let moved = sprite(&walked_sprites, FieldObject::Temporary(0));
    assert_eq!(moved.rect, Rect::new(42, 40, 16, 24));
    assert_eq!(moved.frame, Some(2));
    // SetObjectFacingWord(0x10) overrides walk_dir with walk_facing_0x10 (frame 1).
    scene.set_object_facing_word(0, 0x10);
    let faced = animation
        .sample(&session, None)
        .field_sprites_with_scene(&scene, &sheets)
        .unwrap();
    assert_eq!(sprite(&faced, FieldObject::Temporary(0)).frame, Some(1));

    // 2. $124 moving platform (z_index = 4) draws strictly behind party leader (z_index = 5),
    //    keeping leader-on-plank pixels covered; an ordinary Temporary (z_index = 5) at equal
    //    feet-Y without reused-node history stays uncovered.
    let leader_rect = sprite(&faced, FieldObject::Leader).rect;
    scene.create_field_object(
        4,
        MOVING_PLATFORM_OBJECT_ID,
        0,
        leader_rect.x + 8,
        leader_rect.y + leader_rect.height,
    );
    let with_platform_sprites = animation
        .sample(&session, None)
        .field_sprites_with_scene(&scene, &sheets)
        .unwrap();
    assert!(
        with_platform_sprites
            .iter()
            .any(|s| s.object == FieldObject::TemporaryPlatform(4))
    );
    let with_platform = animation
        .sample(&session, None)
        .field_layer_with_scene(&scene, &overlay)
        .unwrap();
    with_platform
        .covered(leader_rect)
        .expect("leader over $124 moving platform stays covered");
    // Ordinary z_index = 5 temporary actor at equal feet-Y without node history uncovers overlap.
    scene.create_field_object(
        4,
        0x35C,
        0x3BA,
        leader_rect.x + 8,
        leader_rect.y + leader_rect.height,
    );
    scene.set_object_facing_word(4, 0x10);
    let with_tied_temp = animation
        .sample(&session, None)
        .field_layer_with_scene(&scene, &overlay)
        .unwrap();
    assert!(with_tied_temp.covered(leader_rect).is_err());
    scene.despawn_objects(4, 1);

    // 3. Expired ObjectAnimation (`frames_left == 0`) is omitted and restores underlying NPC 0.
    scene.object_animation(0, 0x35C, 0x3BA, 0);
    let expired_sprites = animation
        .sample(&session, None)
        .field_sprites_with_scene(&scene, &sheets)
        .unwrap();
    assert!(
        expired_sprites
            .iter()
            .all(|s| s.object != FieldObject::Temporary(0))
    );
    assert!(
        expired_sprites
            .iter()
            .any(|s| s.object == FieldObject::Object(0)),
        "expired temporary animation restores map NPC 0"
    );

    // 4. Controlled failure: Spawn without destination/cast/map-base (`NoPosition`) is refused.
    scene.spawn_cast_object(9, 0x35C, 0x3BA);
    assert!(matches!(
        animation
            .sample(&session, None)
            .field_sprites_with_scene(&scene, &sheets),
        Err(Unsupported::Sprite(_))
    ));
    scene.despawn_objects(9, 1);

    // 5. Controlled failure: missing sheet on map NPC slot (`FallbackMapNpc`) is refused.
    scene.create_field_object(0, 0x999, 0x111, 48, 64);
    assert!(matches!(
        animation
            .sample(&session, None)
            .field_sprites_with_scene(&scene, &sheets),
        Err(Unsupported::Sprite(_))
    ));
    scene.despawn_objects(0, 1);

    // 6. Controlled failure: retained character visibility hide is refused until reset.
    let leader_char = session.runtime().game().party_members()[0].0;
    scene.set_character_visible(leader_char, false);
    assert!(matches!(
        animation
            .sample(&session, None)
            .field_sprites_with_scene(&scene, &sheets),
        Err(Unsupported::Overlay(_))
    ));
    scene.set_character_visible(leader_char, true);
    assert!(
        animation
            .sample(&session, None)
            .field_sprites_with_scene(&scene, &sheets)
            .is_ok()
    );

    // 7. Controlled failure: faulted scene is refused even with scene visuals, until reset/FieldReload.
    let fault = RuntimeEvent::SceneFaulted {
        fault: SceneFault::BadWrite,
    };
    let rebuild = animation.event(session.runtime(), &fault);
    scene.observe_event(&fault, rebuild);
    assert!(matches!(
        animation
            .sample(&session, None)
            .field_layer_with_scene(&scene, &overlay),
        Err(Unsupported::Overlay(_))
    ));
    // FieldReload clears fault and temporary state; missed reset in scene would be refused.
    let reload = RuntimeEvent::ScenePresentation {
        op: SceneOp::Presentation(PresentationOp::FieldReload { setup: 1, fade: 0 }),
        panel_dialogue_mode: false,
    };
    let rebuild = animation.event(session.runtime(), &reload);
    assert!(matches!(
        animation
            .sample(&session, None)
            .field_sprites_with_scene(&scene, &sheets),
        Err(Unsupported::Sprite(_))
    ));
    scene.observe_event(&reload, rebuild);
    assert!(
        animation
            .sample(&session, None)
            .field_sprites_with_scene(&scene, &sheets)
            .is_ok()
    );

    // 8. Controlled failure: missing authored playback sequence is refused.
    write_panels(json!([{
        "object_id": 0x35Cu16,
        "art_tile": 0x3BAu16,
        "png": "presentation/temp_actor.png",
        "frame_width": 16,
        "frame_height": 24,
        "origin_x": 8,
        "origin_y": 24,
        "sequences": {"idle_down": {"frames": [{"index": 0, "duration_ticks": 4}]}},
        "playback_sequence": "missing_dance",
        "playback_once": true,
        "palette": {"cram_line": 3}
    }]));
    scene.create_field_object(5, 0x35C, 0x3BA, 48, 64);
    assert!(matches!(
        animation
            .sample(&session, None)
            .field_layer_with_scene(&scene, &overlay),
        Err(Unsupported::Art(_))
    ));

    // 9. Controlled failure: unlined temporary sheet on a live palette is refused.
    write_panels(json!([{
        "object_id": 0x35Cu16,
        "art_tile": 0x3BAu16,
        "png": "presentation/temp_actor.png",
        "frame_width": 16,
        "frame_height": 24,
        "origin_x": 8,
        "origin_y": 24,
        "sequences": {"idle_down": {"frames": [{"index": 0, "duration_ticks": 4}]}}
    }]));
    assert!(matches!(
        animation
            .sample(&session, None)
            .field_layer_with_scene(&scene, &overlay),
        Err(Unsupported::Art(_))
    ));

    // 10. Controlled failure: active scene stays refused even with scene visuals.
    assert!(session.debug_start_event(0x0094));
    assert!(session.runtime().scene_active());
    assert!(matches!(
        animation
            .sample(&session, None)
            .field_sprites_with_scene(&scene, &sheets),
        Err(Unsupported::Overlay(_))
    ));
    assert!(matches!(
        animation
            .sample(&session, None)
            .field_layer_with_scene(&scene, &overlay),
        Err(Unsupported::Overlay(_))
    ));
}
