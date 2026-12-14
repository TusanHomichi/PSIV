//! Cache invalidation tests: CRAM lines, sprite order, hot-reload and overlays.

use psiv_core::{CharId, GameState, RetailLocation, RetailSave};
use psiv_data::color::cram_rgb;
use psiv_data::{GameData, PackOverlay};
use psiv_frame::animation::FieldAnimation;
use psiv_frame::field::{FieldCanvas, FieldObject, FieldViewport, field_layer};
use psiv_frame::scene::SceneVisuals;
use psiv_frame::software::Unsupported;
use psiv_frame::{Coverage, HEIGHT, Rect, WIDTH};
use psiv_pack::png;
use psiv_runtime::{Pad, RuntimeEvent, Session};
use serde_json::{Value, json};

use crate::fixture::{
    NATIVE_RECT, encode_rgba_png, lit_session_with_palette, set_sprite_cram_lines, updated_lit_town,
};
use crate::sandbox::{
    TOWN_JSON, TOWN_PNG, field, lit_field, lit_sandbox, words, world_session, wrapping_sandbox,
};

#[test]
fn lit_patches_belts_cycles_palette_and_baked_partial_alpha_dirty_invalidation() {
    let tmp = updated_lit_town("canvas-lit-updates", false);
    let overlay = PackOverlay::base(tmp.path());
    let mut session = lit_field(tmp.path());
    let mut animation = FieldAnimation::default();
    let mut scene = SceneVisuals::default();
    let mut canvas = FieldCanvas::new();
    let vp = FieldViewport::native((0, 0));

    let entered = animation.enter_field(&session);
    canvas.render_observed(&entered, &overlay, vp).unwrap();
    assert_eq!(
        canvas.to_layer().as_ref(),
        Some(&entered.field_layer(&overlay).unwrap())
    );

    // Step through multiple art-cycle phases and belt phases; verify parity on
    // every frame and prove art-cycle frames and belt atlas are decoded ONCE.
    let mut decodes_after_first_cycle = None;
    let mut saw_phases = std::collections::BTreeSet::new();
    let mut saw_odd_reuse = false;
    for _ in 0..24 {
        animation.begin_tick(&mut scene, Some(session.activity()));
        let frame = session.frame(Pad::NEUTRAL);
        let observed = animation.observe(&session, &frame).unwrap();
        let out = canvas.render_observed(&observed, &overlay, vp).unwrap();
        let expected = observed.field_layer(&overlay).unwrap();
        assert_eq!(canvas.to_layer().as_ref(), Some(&expected));
        saw_phases.insert(session.runtime().tile_art_frame());
        if saw_phases.len() == 3 && decodes_after_first_cycle.is_none() {
            decodes_after_first_cycle = Some(canvas.stats().map_decodes);
        }
        if !out.redrawn {
            saw_odd_reuse = true;
        }
    }
    assert_eq!(saw_phases, [0, 1, 2].into());
    assert!(
        saw_odd_reuse,
        "stationary odd ticks must hit full-frame cache"
    );
    assert_eq!(
        canvas.stats().map_decodes,
        decodes_after_first_cycle.unwrap(),
        "revisiting art-cycle frames and advancing belt blits must never re-decode map art"
    );

    // Explicit negative controls for CRAM palette dirty invalidation on a lit map:
    let pal_tmp = lit_sandbox("canvas-lit-palette-dirty", false);
    set_sprite_cram_lines(pal_tmp.path());
    let pal_overlay = PackOverlay::base(pal_tmp.path());
    let mut pal_canvas = FieldCanvas::new();

    let base_words = words();
    let session_a = lit_session_with_palette(pal_tmp.path(), &base_words);
    let mut anim_a = FieldAnimation::default();
    let field_a = anim_a.enter_field(&session_a);
    pal_canvas
        .render_observed(&field_a, &pal_overlay, vp)
        .unwrap();
    let before_sprite_pal = pal_canvas.stats();

    // 1. Mutating CRAM line 2 (sprite line) only: redraws frame while reusing map base cache!
    let mut sprite_words = base_words.clone();
    for word in &mut sprite_words[32..48] {
        *word ^= 0x000E;
    }
    let session_b = lit_session_with_palette(pal_tmp.path(), &sprite_words);
    let mut anim_b = FieldAnimation::default();
    let field_b = anim_b.enter_field(&session_b);
    let out_b = pal_canvas
        .render_observed(&field_b, &pal_overlay, vp)
        .unwrap();
    assert!(out_b.redrawn, "sprite CRAM change must redraw frame");
    assert_eq!(
        pal_canvas.stats().base_redraws,
        before_sprite_pal.base_redraws,
        "sprite-only CRAM line 2 change must reuse map base cache"
    );
    assert_eq!(
        pal_canvas.stats().map_decodes,
        before_sprite_pal.map_decodes
    );
    assert_eq!(
        pal_canvas.to_layer().as_ref(),
        Some(&field_b.field_layer(&pal_overlay).unwrap())
    );

    // 2. Mutating CRAM line 0 (map line): invalidates both base and frame without re-decoding map!
    let before_map_pal = pal_canvas.stats();
    let mut map_words = sprite_words;
    for word in &mut map_words[..16] {
        *word ^= 0x000E;
    }
    let session_c = lit_session_with_palette(pal_tmp.path(), &map_words);
    let mut anim_c = FieldAnimation::default();
    let field_c = anim_c.enter_field(&session_c);
    let out_c = pal_canvas
        .render_observed(&field_c, &pal_overlay, vp)
        .unwrap();
    assert!(out_c.redrawn, "map CRAM change must redraw frame");
    assert_eq!(
        pal_canvas.stats().base_redraws,
        before_map_pal.base_redraws + 1
    );
    assert_eq!(pal_canvas.stats().map_decodes, before_map_pal.map_decodes);
    assert_eq!(
        pal_canvas.to_layer().as_ref(),
        Some(&field_c.field_layer(&pal_overlay).unwrap())
    );
    assert_ne!(
        pal_canvas.pixel(0, 0),
        field_b.field_layer(&pal_overlay).unwrap().pixel(0, 0),
        "map line 0 change must update map pixels"
    );
    let _ = cram_rgb(map_words[0]);

    // Baked partial-alpha overlay patch: blended in RGBA8 while conservative coverage is uncovered.
    let tmp_baked = updated_lit_town("canvas-lit-baked-partial", true);
    let baked_overlay = PackOverlay::base(tmp_baked.path());
    let baked_session = lit_field(tmp_baked.path());
    let mut baked_anim = FieldAnimation::default();
    let baked_field = baked_anim.enter_field(&baked_session);
    let mut baked_canvas = FieldCanvas::new();
    baked_canvas
        .render_observed(&baked_field, &baked_overlay, vp)
        .unwrap();
    assert_eq!(
        baked_canvas.to_layer().as_ref(),
        Some(&baked_field.field_layer(&baked_overlay).unwrap())
    );
    assert_eq!(
        baked_canvas.covered(Rect::new(94, 63, 1, 1)),
        Err(Coverage::Uncovered { x: 94, y: 63 })
    );
    let blended = baked_canvas.pixel_rgba(94, 63).unwrap();
    assert_eq!(
        blended[3], 255,
        "partial-alpha overlay blended over opaque base"
    );
    assert_ne!(blended, [0, 0, 0, 0]);
    assert_eq!(baked_canvas.pixel(95, 63), Some([120, 220, 160]));
}

#[test]
fn sprite_order_change_invalidates_cache_explicit_negative_control() {
    // Place an NPC on the wrapping sandbox at the exact same cell/feet-Y as the
    // leader so their opaque bodies overlap cleanly.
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
        "x_cell": 6,
        "x_pixels": 96,
        "y_cell": 6,
        "y_pixels": 80
    }]);
    let scratch = wrapping_sandbox("canvas-order-neg", 14, 10, npcs);
    // Add a second party sheet so a 2-member party loads cleanly.
    let party_path = scratch.join("sprites/party.json");
    let mut party: Value = serde_json::from_slice(&std::fs::read(&party_path).unwrap()).unwrap();
    let mut follower = party["sheets"][0].clone();
    follower["id"] = json!("Scout");
    party["sheets"].as_array_mut().unwrap().push(follower);
    party["sheet_count"] = json!(2);
    std::fs::write(&party_path, serde_json::to_vec_pretty(&party).unwrap()).unwrap();
    let overlay = PackOverlay::base(scratch.path());

    // Boot a 2-member party: `enter_field` runs `rebuild_npcs()` then
    // `sync_followers(2)` (which moves `Leader` to the end of `Field`'s children),
    // so `Leader` initially draws IN FRONT of `Object(0)` on the equal-feet-Y tie.
    let mut game = GameState::new();
    game.set_party([Some(CharId(0)), Some(CharId(1)), None, None, None]);
    let session = Session::start(GameData::load(scratch.path()).unwrap())
        .from_save(RetailSave {
            snapshot: game.snapshot(),
            location: RetailLocation {
                world_index: 0,
                map_index_2: 0,
                map_index: 0,
                char_x: 6 * 16,
                char_y: 6 * 16,
            },
        })
        .unwrap();
    let mut animation = FieldAnimation::default();
    let mut canvas = FieldCanvas::new();

    let first_field = animation.enter_field(&session);
    let vp = FieldViewport::for_session(&session);
    let r1 = canvas.render_observed(&first_field, &overlay, vp).unwrap();
    assert!(r1.redrawn);
    let before_layer = canvas.to_layer().unwrap();
    assert_eq!(before_layer, first_field.field_layer(&overlay).unwrap());
    let before_sprites = canvas.sprites().to_vec();
    let leader_rect = before_sprites
        .iter()
        .find(|s| s.object == FieldObject::Leader)
        .unwrap()
        .rect;
    let npc_rect = before_sprites
        .iter()
        .find(|s| s.object == FieldObject::Object(0))
        .unwrap()
        .rect;
    assert_eq!(
        leader_rect.y + leader_rect.height,
        npc_rect.y + npc_rect.height,
        "leader and NPC must tie on feet-Y"
    );

    // Pure negative control: `MapRefreshed` rebuilds NPC nodes at the end of
    // `Field`'s children WITHOUT changing any sprite position, frame, camera,
    // or palette — ONLY `FieldSpriteOrder` flips (`Object(0)` now in front of
    // `Leader`). The cache MUST detect the order change and redraw!
    let stats_before = canvas.stats();
    assert!(animation.event(session.runtime(), &RuntimeEvent::MapRefreshed));
    let second_field = animation.sample(&session, None);
    let r2 = canvas.render_observed(&second_field, &overlay, vp).unwrap();
    assert!(
        r2.redrawn,
        "sprite order change must invalidate frame cache"
    );
    assert_eq!(
        canvas.sprites(),
        before_sprites.as_slice(),
        "sprites themselves are identical — only FieldSpriteOrder changed"
    );
    assert_eq!(
        canvas.stats().base_redraws,
        stats_before.base_redraws,
        "sprite order change must reuse map base cache"
    );
    let after_layer = canvas.to_layer().unwrap();
    assert_eq!(after_layer, second_field.field_layer(&overlay).unwrap());

    let ox0 = leader_rect.x.max(npc_rect.x) as usize;
    let oy0 = leader_rect.y.max(npc_rect.y) as usize;
    let ox1 = (leader_rect.x + leader_rect.width).min(npc_rect.x + npc_rect.width) as usize;
    let oy1 = (leader_rect.y + leader_rect.height).min(npc_rect.y + npc_rect.height) as usize;
    let mut flipped = 0usize;
    for y in oy0..oy1 {
        for x in ox0..ox1 {
            if before_layer.pixel(x, y) != after_layer.pixel(x, y) {
                flipped += 1;
            }
        }
    }
    assert!(
        flipped > 0,
        "equal-feet-Y tie flip must visibly change overlap pixels"
    );
}

#[test]
fn explicit_invalidation_reloads_modded_art_and_refusals_clear_stale_frames() {
    let scratch = psiv_testkit::scratch_dir("canvas-hot-reload");
    psiv_testkit::editable_copy(&psiv_testkit::sandbox_pack(), scratch.path());
    let overlay = PackOverlay::base(scratch.path());
    let session = field(scratch.path());
    let mut animation = FieldAnimation::default();
    let observed = animation.enter_field(&session);
    let mut canvas = FieldCanvas::new();
    let vp = FieldViewport::for_session(&session);

    // Snapshot render withholds leader outside camp, matching `field_layer`.
    canvas.render_session(&session, &overlay, vp).unwrap();
    assert_eq!(
        canvas.to_layer().as_ref(),
        Some(&field_layer(&session, &overlay).unwrap())
    );

    // Observed render draws full town.
    canvas.render_observed(&observed, &overlay, vp).unwrap();
    let original_pixel = canvas.pixel(0, 0).unwrap();
    assert_ne!(original_pixel, [12, 234, 56]);

    // Edit the map PNG on disk to simulate a mod hot-reload.
    let solid = vec![[12u8, 234, 56, 255]; WIDTH * HEIGHT]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
    std::fs::write(
        scratch.join(TOWN_PNG),
        encode_rgba_png(WIDTH as u32, HEIGHT as u32, &solid),
    )
    .unwrap();

    // Negative control: before `invalidate()`, stationary cache hit returns old pixels.
    let before_inv = canvas.render_observed(&observed, &overlay, vp).unwrap();
    assert!(!before_inv.redrawn);
    assert_eq!(canvas.pixel(0, 0), Some(original_pixel));

    // After `invalidate()`, caches clear and next render decodes the new mod PNG.
    canvas.invalidate();
    let cleared = canvas.stats();
    assert_eq!(cleared.invalidations, 1);
    assert_eq!(cleared.cached_map_id, None);
    assert_eq!(cleared.cached_strips, 0);
    assert_eq!(canvas.viewport(), None);
    assert!(canvas.rgba().is_empty());

    let after_inv = canvas.render_observed(&observed, &overlay, vp).unwrap();
    assert!(after_inv.redrawn);
    assert_eq!(canvas.pixel(0, 0), Some([12, 234, 56]));
    assert!(canvas.stats().map_decodes > cleared.map_decodes);
    assert!(canvas.stats().strip_decodes > cleared.strip_decodes);

    // Strict refusal (title screen) returns Unsupported and clears presented frame.
    let title = Session::start(GameData::load(scratch.path()).unwrap())
        .power_on()
        .unwrap();
    assert_eq!(
        canvas.render_session(&title, &overlay, vp),
        Err(Unsupported::Mode("title"))
    );
    assert_eq!(canvas.viewport(), None);
    assert!(canvas.rgba().is_empty());
    assert_eq!(canvas.sprites(), &[]);
    assert_eq!(
        canvas.covered(NATIVE_RECT),
        Err(Coverage::Outside(NATIVE_RECT))
    );

    // Returning to valid field recovers cleanly without panicking or leaking errors.
    let recovered = canvas.render_observed(&observed, &overlay, vp).unwrap();
    assert!(recovered.redrawn);
    assert_eq!(canvas.pixel(0, 0), Some([12, 234, 56]));
}

#[test]
fn pack_overlay_swap_invalidates_cached_map_and_sprite_strips() {
    let dir_a = psiv_testkit::scratch_dir("canvas-pack-swap-a");
    psiv_testkit::editable_copy(&psiv_testkit::sandbox_pack(), dir_a.path());
    let dir_b = psiv_testkit::scratch_dir("canvas-pack-swap-b");
    psiv_testkit::editable_copy(&psiv_testkit::sandbox_pack(), dir_b.path());

    // Replace both town base map and hero sprite strip in `dir_b` at identical
    // relative paths and dimensions (simulating an art-only mod overlay swap).
    let solid_map: Vec<u8> = vec![[12u8, 234, 56, 255]; WIDTH * HEIGHT]
        .into_iter()
        .flatten()
        .collect();
    std::fs::write(
        dir_b.join(TOWN_PNG),
        encode_rgba_png(WIDTH as u32, HEIGHT as u32, &solid_map),
    )
    .unwrap();
    let mut hero_palette = vec![[0u8, 0, 0]; 16];
    hero_palette[1] = [9, 201, 77];
    std::fs::write(
        dir_b.join("sprites/hero.png"),
        png::encode_indexed(128, 24, &[1u8; 128 * 24], &hero_palette, &[0]).unwrap(),
    )
    .unwrap();

    let overlay_a = PackOverlay::base(dir_a.path());
    let overlay_b = PackOverlay::base(dir_b.path());
    let session = field(dir_a.path());
    let mut animation = FieldAnimation::default();
    let observed = animation.enter_field(&session);
    let vp = FieldViewport::for_session(&session);
    let mut canvas = FieldCanvas::new();

    canvas.render_observed(&observed, &overlay_a, vp).unwrap();
    assert_eq!(
        canvas.to_layer().as_ref(),
        Some(&observed.field_layer(&overlay_a).unwrap())
    );

    // Switching to a different PackOverlay without manual `invalidate()` must
    // match a direct `field_layer(&overlay_b)` call rather than serving stale
    // map and sprite pixels from `overlay_a`.
    let swapped = canvas.render_observed(&observed, &overlay_b, vp).unwrap();
    assert!(swapped.redrawn, "different PackOverlay must redraw");
    assert_eq!(
        canvas.to_layer().as_ref(),
        Some(&observed.field_layer(&overlay_b).unwrap())
    );

    // Even across a map change (which reloads CachedMap), StripCache must not
    // serve stale sprite strips from a previous PackOverlay.
    let world_c = wrapping_sandbox("canvas-pack-swap-world-c", 14, 10, json!([]));
    let mut world_hero_palette = vec![[0u8, 0, 0]; 16];
    world_hero_palette[1] = [200, 40, 220];
    std::fs::write(
        world_c.join("sprites/hero.png"),
        png::encode_indexed(128, 24, &[1u8; 128 * 24], &world_hero_palette, &[0]).unwrap(),
    )
    .unwrap();
    let overlay_c = PackOverlay::base(world_c.path());
    let world_sess = world_session(world_c.path(), 2, 2);
    let mut world_anim = FieldAnimation::default();
    let world_obs = world_anim.enter_field(&world_sess);
    let world_vp = FieldViewport::for_session(&world_sess);
    canvas
        .render_observed(&world_obs, &overlay_c, world_vp)
        .unwrap();
    assert_eq!(
        canvas.to_layer().as_ref(),
        Some(&world_obs.field_layer(&overlay_c).unwrap())
    );
}

#[test]
fn pack_overlay_order_and_temporary_sheets_invalidate_caches_while_same_files_need_invalidate() {
    let write_mod_manifest = |dir: &std::path::Path, id: &str, load_after: Option<&str>| {
        let mut manifest = json!({
            "schema_version": 1,
            "id": id,
            "name": id,
            "version": "1.0.0",
            "kind": "overlay"
        });
        if let Some(after) = load_after {
            manifest["load_after"] = json!([after]);
        }
        std::fs::write(
            dir.join("mod.json"),
            serde_json::to_vec_pretty(&manifest).unwrap(),
        )
        .unwrap();
    };
    let write_overlay_mod = |mods_dir: &std::path::Path,
                             id: &str,
                             load_after: Option<&str>,
                             map_rgb: [u8; 3],
                             hero_rgb: [u8; 3],
                             temp_rgb: [u8; 3]| {
        let dir = mods_dir.join(id);
        std::fs::create_dir_all(dir.join("assets/maps")).unwrap();
        std::fs::create_dir_all(dir.join("assets/sprites")).unwrap();
        std::fs::create_dir_all(dir.join("assets/presentation")).unwrap();
        write_mod_manifest(&dir, id, load_after);
        let solid_map: Vec<u8> = vec![[map_rgb[0], map_rgb[1], map_rgb[2], 255]; WIDTH * HEIGHT]
            .into_iter()
            .flatten()
            .collect();
        std::fs::write(
            dir.join("assets").join(TOWN_PNG),
            encode_rgba_png(WIDTH as u32, HEIGHT as u32, &solid_map),
        )
        .unwrap();
        let mut hero_pal = vec![[0u8, 0, 0]; 16];
        hero_pal[1] = hero_rgb;
        std::fs::write(
            dir.join("assets/sprites/hero.png"),
            png::encode_indexed(128, 24, &[1u8; 128 * 24], &hero_pal, &[0]).unwrap(),
        )
        .unwrap();
        let mut temp_pal = vec![[0u8, 0, 0]; 16];
        temp_pal[1] = temp_rgb;
        std::fs::write(
            dir.join("assets/presentation/rewritten_34c.png"),
            png::encode_indexed(16, 24, &[1u8; 16 * 24], &temp_pal, &[0]).unwrap(),
        )
        .unwrap();
        dir
    };

    // Root pack with a rewritten NPC using a packed temporary sheet in presentation/panels.json.
    let root = psiv_testkit::scratch_dir("canvas-overlay-order-root");
    psiv_testkit::editable_copy(&psiv_testkit::sandbox_pack(), root.path());
    let map_path = root.join(TOWN_JSON);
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

    let mut base_temp_pal = vec![[0u8, 0, 0]; 16];
    base_temp_pal[1] = [40, 40, 40];
    std::fs::write(
        root.join("presentation/rewritten_34c.png"),
        png::encode_indexed(16, 24, &[1u8; 16 * 24], &base_temp_pal, &[0]).unwrap(),
    )
    .unwrap();
    let panels_path = root.join(psiv_data::PRESENTATION_FILE);
    let mut panels: Value = serde_json::from_slice(&std::fs::read(&panels_path).unwrap()).unwrap();
    panels["temporary_objects"] = json!([{
        "object_id": 0x34Cu16,
        "art_tile": 0x372u16,
        "png": "presentation/rewritten_34c.png",
        "frame_width": 16,
        "frame_height": 24,
        "origin_x": 8,
        "origin_y": 24,
        "sequences": {
            "idle_down": {"frames": [{"index": 0, "duration_ticks": 8}]}
        },
        "load_art": {"source_rom_addr": "0x14A1CC", "destination_tile": "0x372"}
    }]);
    std::fs::write(&panels_path, serde_json::to_vec_pretty(&panels).unwrap()).unwrap();

    let mods_dir = psiv_testkit::scratch_dir("canvas-overlay-order-mods");
    let mod_a_map = [220, 30, 40];
    let mod_a_hero = [240, 120, 10];
    let mod_a_temp = [250, 220, 20];
    let mod_b_map = [30, 80, 220];
    let mod_b_hero = [20, 210, 240];
    let mod_b_temp = [180, 40, 230];
    let mod_a = write_overlay_mod(
        mods_dir.path(),
        "mod-a",
        None,
        mod_a_map,
        mod_a_hero,
        mod_a_temp,
    );
    let mod_b = write_overlay_mod(
        mods_dir.path(),
        "mod-b",
        Some("mod-a"),
        mod_b_map,
        mod_b_hero,
        mod_b_temp,
    );

    let (overlay_ab, validated_ab) =
        psiv_data::mods::load_paths(root.path(), &[mod_a.clone(), mod_b.clone()]).unwrap();
    write_mod_manifest(&mod_a, "mod-a", Some("mod-b"));
    write_mod_manifest(&mod_b, "mod-b", None);
    let (overlay_ba, _) = psiv_data::mods::load_paths(root.path(), &[mod_b, mod_a]).unwrap();

    let session = Session::start(validated_ab.game_data).field().unwrap();
    let mut animation = FieldAnimation::default();
    let observed = animation.enter_field(&session);
    let mut scene = SceneVisuals::default();
    scene.load_art(0x14A1CC, 0x372);
    let vp = FieldViewport::for_session(&session);
    let mut canvas = FieldCanvas::new();

    // 1. [mod-a, mod-b]: mod-b is last and wins for map, hero strip and temporary sheet strip.
    let first = canvas
        .render_observed_with_scene(&observed, &scene, &overlay_ab, vp)
        .unwrap();
    assert!(first.redrawn);
    assert_eq!(
        canvas.to_layer().as_ref(),
        Some(
            &observed
                .field_layer_with_scene(&scene, &overlay_ab)
                .unwrap()
        )
    );
    let hero_rect = canvas
        .sprites()
        .iter()
        .find(|s| s.object == FieldObject::Leader)
        .unwrap()
        .rect;
    let temp_rect = canvas
        .sprites()
        .iter()
        .find(|s| s.object == FieldObject::RewrittenObject(0))
        .unwrap()
        .rect;
    assert_eq!(canvas.pixel(0, 0), Some(mod_b_map));
    assert_eq!(
        canvas.pixel(hero_rect.x as usize + 4, hero_rect.y as usize + 4),
        Some(mod_b_hero)
    );
    assert_eq!(
        canvas.pixel(temp_rect.x as usize + 4, temp_rect.y as usize + 4),
        Some(mod_b_temp)
    );

    // Stationary hit under the same PackOverlay stays cached.
    let reuse = canvas
        .render_observed_with_scene(&observed, &scene, &overlay_ab, vp)
        .unwrap();
    assert!(!reuse.redrawn);

    // 2. Reordering to [mod-b, mod-a] (same root, same two mods, swapped order)
    // invalidates map, strip and temporary-sheet caches without manual `invalidate()`.
    let swapped = canvas
        .render_observed_with_scene(&observed, &scene, &overlay_ba, vp)
        .unwrap();
    assert!(swapped.redrawn, "reordered PackOverlay must redraw");
    assert_eq!(
        canvas.to_layer().as_ref(),
        Some(
            &observed
                .field_layer_with_scene(&scene, &overlay_ba)
                .unwrap()
        )
    );
    assert_eq!(canvas.pixel(0, 0), Some(mod_a_map));
    assert_eq!(
        canvas.pixel(hero_rect.x as usize + 4, hero_rect.y as usize + 4),
        Some(mod_a_hero)
    );
    assert_eq!(
        canvas.pixel(temp_rect.x as usize + 4, temp_rect.y as usize + 4),
        Some(mod_a_temp)
    );

    // 3. Swapping to another root pack whose presentation/panels.json changes
    // temporary-sheet placement (`origin_x`) must reload `TemporarySheets`.
    let root_b = psiv_testkit::scratch_dir("canvas-overlay-temp-manifest-b");
    psiv_testkit::editable_copy(root.path(), root_b.path());
    let panels_b_path = root_b.join(psiv_data::PRESENTATION_FILE);
    let mut panels_b: Value =
        serde_json::from_slice(&std::fs::read(&panels_b_path).unwrap()).unwrap();
    panels_b["temporary_objects"][0]["origin_x"] = json!(0);
    std::fs::write(
        &panels_b_path,
        serde_json::to_vec_pretty(&panels_b).unwrap(),
    )
    .unwrap();
    let overlay_root_b = PackOverlay::base(root_b.path());
    let root_b_out = canvas
        .render_observed_with_scene(&observed, &scene, &overlay_root_b, vp)
        .unwrap();
    assert!(root_b_out.redrawn);
    assert_eq!(
        canvas.to_layer().as_ref(),
        Some(
            &observed
                .field_layer_with_scene(&scene, &overlay_root_b)
                .unwrap()
        )
    );
    let shifted_temp = canvas
        .sprites()
        .iter()
        .find(|s| s.object == FieldObject::RewrittenObject(0))
        .unwrap()
        .rect;
    assert_eq!(shifted_temp.x, temp_rect.x + 8);

    // 4. Negative control: editing a file in-place under the SAME `PackOverlay`
    // still hits cache until explicit `invalidate()` is called.
    let mut edited_temp_pal = vec![[0u8, 0, 0]; 16];
    edited_temp_pal[1] = [5, 250, 150];
    std::fs::write(
        root_b.join("presentation/rewritten_34c.png"),
        png::encode_indexed(16, 24, &[1u8; 16 * 24], &edited_temp_pal, &[0]).unwrap(),
    )
    .unwrap();
    let still_cached = canvas
        .render_observed_with_scene(&observed, &scene, &overlay_root_b, vp)
        .unwrap();
    assert!(!still_cached.redrawn);
    assert_eq!(
        canvas.pixel(shifted_temp.x as usize + 4, shifted_temp.y as usize + 4),
        Some([40, 40, 40])
    );

    canvas.invalidate();
    let reloaded = canvas
        .render_observed_with_scene(&observed, &scene, &overlay_root_b, vp)
        .unwrap();
    assert!(reloaded.redrawn);
    assert_eq!(
        canvas.pixel(shifted_temp.x as usize + 4, shifted_temp.y as usize + 4),
        Some([5, 250, 150])
    );
}
