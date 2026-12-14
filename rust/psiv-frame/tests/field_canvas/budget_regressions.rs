//! Independent regression tests for `FieldCanvas` memory budget ceilings,
//! sparse belt accumulation, error-path cache eviction and window-reload
//! optimizations (#886).

use std::collections::BTreeSet;
use std::path::Path;

use psiv_core::{CharId, Flag, GameState, RetailLocation, RetailSave};
use psiv_data::{GameData, PackOverlay};
use psiv_frame::animation::FieldAnimation;
use psiv_frame::field::{FieldCanvas, FieldCanvasBudget, FieldViewport};
use psiv_frame::scene::SceneVisuals;
use psiv_pack::png;
use psiv_runtime::{Pad, Session};
use serde_json::{Value, json};

use crate::fixture::{encode_rgba_png, set_sprite_cram_lines};
use crate::memory_bounds::incompressible_rgba_board;
use crate::sandbox::{words, world_session, wrapping_sandbox};

fn install_two_phase_conveyor_world(pack_root: &Path, width: usize, colors: [[u8; 3]; 2]) {
    let mut atlas = vec![0u8; width * 32 * 4];
    for row in atlas.chunks_exact_mut(width * 4) {
        for (x, pixel) in row.as_chunks_mut::<4>().0.iter_mut().take(64).enumerate() {
            pixel[..3].copy_from_slice(&colors[x / 32]);
            pixel[3] = 255;
        }
    }
    std::fs::write(
        pack_root.join("maps/000_SandboxWorld_patch.png"),
        encode_rgba_png(u32::try_from(width).unwrap(), 32, &atlas),
    )
    .unwrap();
    atlas.fill(0);
    std::fs::write(
        pack_root.join("maps/000_SandboxWorld_patch_over.png"),
        encode_rgba_png(u32::try_from(width).unwrap(), 32, &atlas),
    )
    .unwrap();
    let world_json = pack_root.join("maps/000_SandboxWorld.json");
    let mut rec: Value = serde_json::from_slice(&std::fs::read(&world_json).unwrap()).unwrap();
    // Keep the required world page hook and its collision metadata.
    // Move its composed tile behind the two conveyor tiles.
    let mut patch = rec["patch_tiles"]["tiles"][0].take();
    patch["index"] = json!(2);
    patch["x"] = json!(64);
    rec["overworld_patches"][0]["tiles"][0]["patch_tile"] = json!(2);
    rec["map_update_palette"] = json!(words());
    set_sprite_cram_lines(pack_root);
    let cycle = [4, 4, 5, 5, 4, 4, 5, 5];
    rec["patch_tiles"] = json!({
        "png": "maps/000_SandboxWorld_patch.png",
        "png_over": "maps/000_SandboxWorld_patch_over.png",
        "tile_pixels": 32,
        "count": 3,
        "tiles": [
            { "index": 0, "x": 0, "chunk_id": 4 },
            { "index": 1, "x": 32, "chunk_id": 5 },
            patch
        ]
    });
    rec["map_updates"] = json!([{
        "index": 1,
        "routine": "belts",
        "address": "0x200",
        "program": {
            "kind": "conveyor_belts",
            "groups": [{
                "temp_flag": null,
                "frames_clear": cycle,
                "frames_set": cycle,
                "chunks": [[2, 1]]
            }]
        }
    }]);
    std::fs::write(&world_json, serde_json::to_vec_pretty(&rec).unwrap()).unwrap();
}

#[test]
fn tight_valid_budget_with_zero_atlas_spare_bounds_conveyor_belts_and_preserves_pixels() {
    let scratch = wrapping_sandbox("canvas-tight-belt-budget", 32, 32, json!([]));
    let base_rgba = incompressible_rgba_board(1024, 1024, 3, false);
    let mut over_rgba = incompressible_rgba_board(1024, 1024, 4, false);
    // Clear priority overlay over conveyor chunk (2, 1) -> pixels [64..96, 32..64).
    for y in 32..64usize {
        for x in 64..96usize {
            let at = (y * 1024 + x) * 4;
            over_rgba[at..at + 4].copy_from_slice(&[0, 0, 0, 0]);
        }
    }
    std::fs::write(
        scratch.join("maps/000_SandboxWorld.png"),
        encode_rgba_png(1024, 1024, &base_rgba),
    )
    .unwrap();
    std::fs::write(
        scratch.join("maps/000_SandboxWorld_over.png"),
        encode_rgba_png(1024, 1024, &over_rgba),
    )
    .unwrap();

    install_two_phase_conveyor_world(scratch.path(), 96, [[10, 220, 30], [220, 30, 240]]);

    // Give each RGBA plane exactly a 48-pixel margin around 320x224.
    // Rounding down to a whole window would otherwise leave enough spare
    // space for a wrongly cached belt tile to escape the ceiling check.
    let plane = (320 + 2 * 48) * (224 + 2 * 48) * 4;
    let tight = FieldCanvasBudget {
        plane_picture_max_bytes: plane,
        map_cache_max_bytes: 2 * plane,
        ..FieldCanvasBudget::DEFAULT
    };
    let mut canvas = FieldCanvas::with_budget(tight).expect("tight valid budget accepted");
    let overlay = PackOverlay::base(scratch.path());
    // Leader at (160, 96) parks camera at (8, 8) so chunk (2, 1) sits at screen (56..88, 24..56).
    let mut session = world_session(scratch.path(), 10, 6);
    let mut animation = FieldAnimation::default();
    let mut scene = SceneVisuals::default();
    animation.enter_field(&session);

    let mut seen_tiles = BTreeSet::new();
    for _ in 0..12 {
        animation.begin_tick(&mut scene, Some(session.activity()));
        let frame = session.frame(Pad::NEUTRAL);
        let observed = animation.observe(&session, &frame).unwrap();
        let vp = FieldViewport::for_session(&session);
        canvas
            .render_observed(&observed, &overlay, vp)
            .expect("tight zero-atlas-spare belt render succeeds");
        let acct = canvas.accounting();
        assert!(
            acct.map_bytes <= tight.map_cache_max_bytes,
            "tight belt render overflowed map ceiling: {} > {}",
            acct.map_bytes,
            tight.map_cache_max_bytes
        );
        if let Some(&(_, _, tile)) = session.runtime().map_updates().belt_blits.first() {
            seen_tiles.insert(tile);
            let expected_rgb = if tile == 0 {
                [10, 220, 30]
            } else {
                [220, 30, 240]
            };
            let cam = vp.origin();
            let sx = (64 - cam.0 + 4).rem_euclid(1024) as usize;
            let sy = (32 - cam.1 + 4).rem_euclid(1024) as usize;
            assert!(sx < vp.width() && sy < vp.height());
            assert_eq!(canvas.pixel(sx, sy), Some(expected_rgb));
        }
        assert_eq!(
            canvas.to_layer().as_ref(),
            Some(&observed.field_layer(&overlay).unwrap())
        );
    }
    assert_eq!(seen_tiles, [0, 1].into());
}

#[test]
fn wide_sparse_belt_atlas_accumulates_tiles_without_thrashing_png_decodes() {
    let scratch = wrapping_sandbox("canvas-sparse-belt-thrash", 16, 16, json!([]));
    // 2560x32 baked RGBA belt atlas = 327_680 B > 128 KiB DEFAULT atlas cap,
    // forcing AtlasStorage::Tiles.
    install_two_phase_conveyor_world(scratch.path(), 2560, [[40, 200, 60], [200, 60, 220]]);

    let mut canvas = FieldCanvas::new();
    let overlay = PackOverlay::base(scratch.path());
    let mut session = world_session(scratch.path(), 10, 6);
    let mut animation = FieldAnimation::default();
    let mut scene = SceneVisuals::default();
    animation.enter_field(&session);

    let mut seen_tiles = BTreeSet::new();
    let mut decodes_after_warmup = None;
    let mut post_warmup_flips = 0usize;
    let mut prev_tile = None;
    for _ in 0..20 {
        animation.begin_tick(&mut scene, Some(session.activity()));
        let frame = session.frame(Pad::NEUTRAL);
        let observed = animation.observe(&session, &frame).unwrap();
        let vp = FieldViewport::for_session(&session);
        canvas.render_observed(&observed, &overlay, vp).unwrap();
        assert!(canvas.accounting().map_bytes <= canvas.accounting().map_ceiling_bytes);
        assert_eq!(
            canvas.to_layer().as_ref(),
            Some(&observed.field_layer(&overlay).unwrap())
        );
        if let Some(&(_, _, tile)) = session.runtime().map_updates().belt_blits.first() {
            seen_tiles.insert(tile);
            if seen_tiles.len() == 2 {
                if let Some(baseline) = decodes_after_warmup {
                    if prev_tile != Some(tile) {
                        post_warmup_flips += 1;
                    }
                    assert_eq!(
                        canvas.stats().map_decodes,
                        baseline,
                        "sparse belt cycle must reuse accumulated tiles without PNG re-decode"
                    );
                } else {
                    decodes_after_warmup = Some(canvas.stats().map_decodes);
                }
            }
            prev_tile = Some(tile);
        }
    }
    assert_eq!(seen_tiles, [0, 1].into());
    assert!(
        post_warmup_flips >= 4,
        "must cover multiple belt phase flips after warmup"
    );
}

#[test]
fn error_in_overlay_cycle_or_later_sprite_never_leaves_caches_over_ceiling() {
    // (A) Map error path: base[1] succeeds (~512 KiB) before over[1] fails on corrupt PNG.
    let map_scratch = wrapping_sandbox("canvas-error-map-ceiling", 32, 32, json!([]));
    std::fs::write(
        map_scratch.join("maps/000_SandboxWorld.png"),
        encode_rgba_png(
            1024,
            1024,
            &incompressible_rgba_board(1024, 1024, 21, false),
        ),
    )
    .unwrap();
    std::fs::write(
        map_scratch.join("maps/000_SandboxWorld_over.png"),
        encode_rgba_png(1024, 1024, &incompressible_rgba_board(1024, 1024, 22, true)),
    )
    .unwrap();
    std::fs::write(
        map_scratch.join("maps/000_SandboxWorld_f1.png"),
        encode_rgba_png(
            1024,
            1024,
            &incompressible_rgba_board(1024, 1024, 23, false),
        ),
    )
    .unwrap();
    std::fs::write(
        map_scratch.join("maps/000_SandboxWorld_over_f1.png"),
        b"corrupt overlay png",
    )
    .unwrap();

    let world_json = map_scratch.join("maps/000_SandboxWorld.json");
    let mut rec: Value = serde_json::from_slice(&std::fs::read(&world_json).unwrap()).unwrap();
    rec["map_update_palette"] = json!(words());
    set_sprite_cram_lines(map_scratch.path());
    rec["art_cycle_images"] = json!({
        "maps/000_SandboxWorld.png": [
            "maps/000_SandboxWorld.png",
            "maps/000_SandboxWorld_f1.png"
        ],
        "maps/000_SandboxWorld_over.png": [
            "maps/000_SandboxWorld_over.png",
            "maps/000_SandboxWorld_over_f1.png"
        ]
    });
    rec["map_updates"] = json!([{
        "index": 1,
        "routine": "cycle",
        "address": "0x100",
        "program": {
            "kind": "tile_dma_cycle",
            "frame_count": 2,
            "frame_mask": 1,
            "gates": []
        }
    }]);
    std::fs::write(&world_json, serde_json::to_vec_pretty(&rec).unwrap()).unwrap();

    let tight_map = FieldCanvasBudget {
        plane_picture_max_bytes: 512 * 1024,
        map_cache_max_bytes: 1024 * 1024,
        ..FieldCanvasBudget::DEFAULT
    };
    let mut map_canvas = FieldCanvas::with_budget(tight_map).expect("tight map budget valid");
    let map_overlay = PackOverlay::base(map_scratch.path());
    let mut map_session = world_session(map_scratch.path(), 8, 8);
    let mut map_anim = FieldAnimation::default();
    let mut map_scene = SceneVisuals::default();
    let entered = map_anim.enter_field(&map_session);
    let vp = FieldViewport::new((0, 0), 320, 224).unwrap();
    map_canvas
        .render_observed(&entered, &map_overlay, vp)
        .expect("frame 0 renders within 1 MiB ceiling");
    assert!(map_canvas.accounting().map_bytes <= tight_map.map_cache_max_bytes);

    let mut hit_overlay_error = false;
    for _ in 0..8 {
        map_anim.begin_tick(&mut map_scene, Some(map_session.activity()));
        let frame = map_session.frame(Pad::NEUTRAL);
        let obs = map_anim.observe(&map_session, &frame).unwrap();
        if map_session.runtime().tile_art_frame() == 1 {
            let err = map_canvas.render_observed(&obs, &map_overlay, vp);
            assert!(err.is_err(), "corrupt over[1] must be refused");
            assert!(
                map_canvas.accounting().map_bytes <= tight_map.map_cache_max_bytes,
                "failed overlay cycle must still evict to map ceiling: {} > {}",
                map_canvas.accounting().map_bytes,
                tight_map.map_cache_max_bytes
            );
            hit_overlay_error = true;
            break;
        }
    }
    assert!(hit_overlay_error, "must reach art-cycle frame 1");

    // (B) Strip error path: GoodB loads (entry 3 > 2 cap) before BadPng fails on corrupt PNG.
    let strip_scratch = psiv_testkit::scratch_dir("canvas-error-strip-ceiling");
    psiv_testkit::editable_copy(&psiv_testkit::sandbox_pack(), strip_scratch.path());
    let npcs_path = strip_scratch.join("sprites/npcs.json");
    let mut npcs_doc: Value = serde_json::from_slice(&std::fs::read(&npcs_path).unwrap()).unwrap();
    let template = npcs_doc["sheets"][0].clone();
    let sheets_arr = npcs_doc["sheets"].as_array_mut().unwrap();
    let mut pal = vec![[0u8, 0, 0]; 16];
    pal[1] = [90, 180, 210];
    let valid_strip = png::encode_indexed(128, 24, &[1u8; 128 * 24], &pal, &[0]).unwrap();
    for (id, rel, bytes) in [
        ("GoodA", "sprites/good_a.png", valid_strip.as_slice()),
        ("GoodB", "sprites/good_b.png", valid_strip.as_slice()),
        (
            "BadPng",
            "sprites/bad_png.png",
            b"corrupt strip png".as_slice(),
        ),
    ] {
        let mut entry = template.clone();
        entry["id"] = json!(id);
        entry["png"] = json!(rel);
        std::fs::write(strip_scratch.join(rel), bytes).unwrap();
        sheets_arr.push(entry);
    }
    npcs_doc["sheet_count"] = json!(sheets_arr.len());
    std::fs::write(&npcs_path, serde_json::to_vec_pretty(&npcs_doc).unwrap()).unwrap();

    let base_town: Value = serde_json::from_slice(
        &std::fs::read(strip_scratch.join("maps/010_SandboxTown.json")).unwrap(),
    )
    .unwrap();
    let manifest_path = strip_scratch.join("manifest.json");
    let mut manifest: Value =
        serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
    let maps_arr = manifest["maps"].as_array_mut().unwrap();
    let base_entry = maps_arr[0].clone();
    let make_npc = |index: usize, sheet: &str, cx: u32, cy: u32| {
        json!({
            "art_tile": 0,
            "dialogue_id": 0,
            "facing": { "id": 0, "name": "down" },
            "index": index,
            "object_id": 56,
            "record_offset": "0x000000",
            "sprite": {
                "idle_sequence": "idle_down",
                "sheet": sheet,
                "sheets": "sprites/npcs.json",
                "walk_sequence": "walk_down"
            },
            "sprite_reason": null,
            "symbol": "NPCType1",
            "x_cell": cx,
            "x_pixels": cx * 16,
            "y_cell": cy,
            "y_pixels": cy.saturating_sub(1) * 16
        })
    };
    for (map_id, symbol, npcs) in [
        (0x30u16, "StripOk", json!([make_npc(0, "GoodA", 6, 6)])),
        (
            0x31u16,
            "StripFail",
            json!([make_npc(0, "GoodB", 6, 6), make_npc(1, "BadPng", 8, 8)]),
        ),
    ] {
        let rel = format!("maps/{map_id:03x}_{symbol}.json");
        let mut map_rec = base_town.clone();
        map_rec["id"] = json!(map_id);
        map_rec["id_hex"] = json!(format!("{map_id:#05x}"));
        map_rec["symbol"] = json!(symbol);
        map_rec["npcs"] = npcs;
        std::fs::write(
            strip_scratch.join(&rel),
            serde_json::to_vec_pretty(&map_rec).unwrap(),
        )
        .unwrap();
        let mut entry = base_entry.clone();
        entry["id"] = json!(map_id);
        entry["id_hex"] = json!(format!("{map_id:#05x}"));
        entry["symbol"] = json!(symbol);
        entry["json"] = json!(rel);
        maps_arr.push(entry);
    }
    manifest["map_count"] = json!(maps_arr.len());
    std::fs::write(
        &manifest_path,
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();

    let boot = |map_id: u16| {
        let mut game = GameState::new();
        game.set_party([Some(CharId(0)), None, None, None, None]);
        Session::start(GameData::load(strip_scratch.path()).unwrap())
            .from_save(RetailSave {
                snapshot: game.snapshot(),
                location: RetailLocation {
                    world_index: 0,
                    map_index_2: 0,
                    map_index: map_id,
                    char_x: 2 * 16,
                    char_y: 4 * 16,
                },
            })
            .unwrap()
    };

    let strip_budget = FieldCanvasBudget {
        strip_cache_max_entries: 2,
        strip_cache_max_bytes: 512 * 1024,
        ..FieldCanvasBudget::DEFAULT
    };
    let mut strip_canvas = FieldCanvas::with_budget(strip_budget).unwrap();
    let strip_overlay = PackOverlay::base(strip_scratch.path());

    let sess1 = boot(0x30);
    let mut anim1 = FieldAnimation::default();
    let obs1 = anim1.enter_field(&sess1);
    strip_canvas
        .render_observed(&obs1, &strip_overlay, FieldViewport::for_session(&sess1))
        .unwrap();
    assert_eq!(strip_canvas.accounting().strip_entries, 2);

    let sess2 = boot(0x31);
    let mut anim2 = FieldAnimation::default();
    let obs2 = anim2.enter_field(&sess2);
    let err =
        strip_canvas.render_observed(&obs2, &strip_overlay, FieldViewport::for_session(&sess2));
    assert!(err.is_err(), "corrupt BadPng strip must be refused");
    let acct = strip_canvas.accounting();
    assert!(
        acct.strip_entries <= strip_budget.strip_cache_max_entries,
        "failed strip load left strip_entries {} > {}",
        acct.strip_entries,
        strip_budget.strip_cache_max_entries
    );
    assert!(acct.strip_bytes <= strip_budget.strip_cache_max_bytes);
}

#[test]
fn windowed_reload_skips_offwindow_uncached_patches_and_preserves_parity() {
    let scratch = wrapping_sandbox("canvas-window-reload-patch", 32, 32, json!([]));
    let base_rgba = incompressible_rgba_board(1024, 1024, 31, false);
    let over_rgba = incompressible_rgba_board(1024, 1024, 32, true);
    std::fs::write(
        scratch.join("maps/000_SandboxWorld.png"),
        encode_rgba_png(1024, 1024, &base_rgba),
    )
    .unwrap();
    std::fs::write(
        scratch.join("maps/000_SandboxWorld_over.png"),
        encode_rgba_png(1024, 1024, &over_rgba),
    )
    .unwrap();
    std::fs::write(
        scratch.join("maps/000_SandboxWorld_patch.png"),
        encode_rgba_png(32, 32, &[240u8, 10, 200, 255].repeat(32 * 32)),
    )
    .unwrap();
    std::fs::write(
        scratch.join("maps/000_SandboxWorld_patch_over.png"),
        encode_rgba_png(32, 32, &vec![0u8; 32 * 32 * 4]),
    )
    .unwrap();

    let mut game = GameState::new();
    game.set_party([Some(CharId(0)), None, None, None, None]);
    game.set(Flag::event(53)).unwrap();
    let session = Session::start(GameData::load(scratch.path()).unwrap())
        .from_save(RetailSave {
            snapshot: game.snapshot(),
            location: RetailLocation {
                world_index: 0,
                map_index_2: 0,
                map_index: 0,
                char_x: 10 * 16,
                char_y: 6 * 16,
            },
        })
        .unwrap();
    let overlay = PackOverlay::base(scratch.path());
    let mut animation = FieldAnimation::default();
    let entered = animation.enter_field(&session);

    // Zero atlas spare forces patch atlases to stay uncached across window reloads.
    let tight = FieldCanvasBudget {
        plane_picture_max_bytes: 512 * 1024,
        map_cache_max_bytes: 1024 * 1024,
        ..FieldCanvasBudget::DEFAULT
    };
    let mut canvas = FieldCanvas::with_budget(tight).unwrap();

    // 1. Initial load covering patched chunk (0, 0).
    let vp_origin = FieldViewport::for_session(&session);
    canvas
        .render_observed(&entered, &overlay, vp_origin)
        .unwrap();
    assert!(canvas.accounting().map_bytes <= tight.map_cache_max_bytes);
    assert_eq!(
        canvas.to_layer().as_ref(),
        Some(&entered.field_layer(&overlay).unwrap())
    );
    let decodes_after_init = canvas.stats().map_decodes;

    // 2. Far pan to (600, 600) where chunk (0, 0) is outside the reloaded window:
    //    only base + overlay re-decode (2 decodes, NOT 4 with off-window patch atlases).
    let vp_far = FieldViewport::new((600, 600), 320, 224).unwrap();
    canvas.render_observed(&entered, &overlay, vp_far).unwrap();
    assert_eq!(canvas.accounting().window_reloads, 2);
    assert_eq!(
        canvas.stats().map_decodes,
        decodes_after_init + 2,
        "off-window patch atlases must be skipped on window-only reload"
    );
    assert!(canvas.accounting().map_bytes <= tight.map_cache_max_bytes);

    // 3. Pan back to origin: patch at chunk (0, 0) is re-applied accurately.
    canvas
        .render_observed(&entered, &overlay, vp_origin)
        .unwrap();
    assert_eq!(canvas.accounting().window_reloads, 4);
    assert!(canvas.accounting().map_bytes <= tight.map_cache_max_bytes);
    assert_eq!(
        canvas.to_layer().as_ref(),
        Some(&entered.field_layer(&overlay).unwrap())
    );
}
