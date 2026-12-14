//! Worst-case memory ceiling, 4096x4096 overworld tiling, incompressible
//! windowed nearby reuse, art-cycle eviction and bounded LRU strip-cache tests
//! for [`FieldCanvas`] (#886 / #92).

use psiv_core::{CharId, Flag, GameState, RetailLocation, RetailSave};
use psiv_data::color::cram_rgb;
use psiv_data::{GameData, PackOverlay};
use psiv_frame::animation::FieldAnimation;
use psiv_frame::field::{FieldCanvas, FieldCanvasBudget, FieldObject, FieldViewport};
use psiv_frame::scene::SceneVisuals;
use psiv_frame::{Coverage, Rect};
use psiv_pack::png;
use psiv_runtime::{Button, Pad, Session};
use serde_json::{Value, json};

use crate::fixture::{encode_rgba_png, set_sprite_cram_lines};
use crate::sandbox::{field, words, world_session, wrapping_sandbox};

pub(crate) fn incompressible_rgba_board(
    width: usize,
    height: usize,
    salt: usize,
    partial_alpha: bool,
) -> Vec<u8> {
    let mut rgba = vec![0u8; width * height * 4];
    for y in 0..height {
        for x in 0..width {
            let at = (y * width + x) * 4;
            let mix = x
                .wrapping_mul(131)
                .wrapping_add(y.wrapping_mul(257))
                .wrapping_add((x / 16).wrapping_mul(41))
                .wrapping_add((y / 16).wrapping_mul(83))
                .wrapping_add(salt.wrapping_mul(97));
            let r = (mix & 0xFF) as u8;
            let g = ((mix >> 4) ^ (x.wrapping_mul(7))) as u8;
            let b = ((mix >> 8) ^ (y.wrapping_mul(11))) as u8;
            let a = if partial_alpha {
                match (x + y + salt) % 7 {
                    0 => 0,
                    1 => 128,
                    _ => 255,
                }
            } else {
                255
            };
            rgba[at..at + 4].copy_from_slice(&[r, g, b, a]);
        }
    }
    rgba
}

#[test]
fn wrapping_4096x4096_overworld_stays_bounded_with_zero_redecodes_and_exact_seam_parity() {
    // 128x128 chunks = 4096x4096 toroidal overworld (same dimensions as Motavia/Dezolis).
    // Previously held 32 MiB/plane (64 MiB base + overlay) on the Rust heap.
    let scratch = wrapping_sandbox("canvas-4096-overworld", 128, 128, json!([]));
    set_sprite_cram_lines(scratch.path());
    let world_json = scratch.join("maps/000_SandboxWorld.json");
    let mut rec: Value = serde_json::from_slice(&std::fs::read(&world_json).unwrap()).unwrap();
    let shadow = words();
    rec["map_update_palette"] = json!(shadow);
    std::fs::write(&world_json, serde_json::to_vec_pretty(&rec).unwrap()).unwrap();

    let overlay = PackOverlay::base(scratch.path());
    let mut session = world_session(scratch.path(), 4, 4);
    for _ in 0..120 {
        if session.runtime().cram().live && session.runtime().cram().words[..] == shadow[..] {
            break;
        }
        session.frame(Pad::NEUTRAL);
    }
    assert!(session.runtime().cram().live);

    let mut animation = FieldAnimation::default();
    let mut scene = SceneVisuals::default();
    let entered = animation.enter_field(&session);
    let mut canvas = FieldCanvas::new();

    // 1. Initial native 320x224 render.
    let cam = session.runtime().camera().position();
    canvas
        .render_observed(&entered, &overlay, FieldViewport::native(cam))
        .expect("4096x4096 overworld renders");
    assert_eq!(canvas.map_size(), Some((4096, 4096)));

    let acct = canvas.accounting();
    assert!(
        acct.map_bytes <= acct.map_ceiling_bytes,
        "map_bytes {} exceeded ceiling {}",
        acct.map_bytes,
        acct.map_ceiling_bytes
    );
    assert!(
        acct.map_bytes < 512 * 1024,
        "4096x4096 tiled overworld base+over must stay under 512 KiB, got {} bytes",
        acct.map_bytes
    );
    assert!(
        acct.total_resident_bytes < 2 * 1024 * 1024,
        "total FieldCanvas resident heap must stay far below 8 MiB bound, got {} bytes",
        acct.total_resident_bytes
    );
    assert_eq!(acct.window_reloads, 0);
    assert_eq!(canvas.stats().map_decodes, 2, "base + overlay decoded once");

    // 2. Widescreen 400x226 viewports across interior and all four wrapping seams:
    //    ZERO re-decodes and exact live-CRAM pixels + overlay coverage.
    let live_palette: Vec<[u8; 3]> = shadow[..32].iter().copied().map(cram_rgb).collect();
    for origin in [
        (cam.0 - 40, cam.1 - 1),
        (3900, 3980),
        (4050, 2000),
        (2000, 4050),
        (0, 0),
    ] {
        let vp = FieldViewport::new(origin, 400, 226).unwrap();
        canvas
            .render_observed(&entered, &overlay, vp)
            .expect("4096x4096 seam render succeeds");
        canvas.covered(vp.bounds()).expect("full 400x226 coverage");
        let leader = canvas
            .sprites()
            .iter()
            .find(|s| s.object == FieldObject::Leader)
            .map(|s| s.rect);
        for sy in [0usize, 5, 72, 225] {
            for sx in [0usize, 45, 200, 399] {
                if let Some(rect) = leader
                    && (rect.x..rect.x + rect.width).contains(&(sx as i32))
                    && (rect.y..rect.y + rect.height).contains(&(sy as i32))
                {
                    continue;
                }
                let mx = (i64::from(origin.0) + sx as i64).rem_euclid(4096) as usize;
                let my = (i64::from(origin.1) + sy as i64).rem_euclid(4096) as usize;
                let expected_slot = if my < 8 {
                    29
                } else {
                    (mx / 16 + 5 * (my / 16)) % 28 + 1
                };
                assert_eq!(
                    canvas.pixel(sx, sy),
                    Some(live_palette[expected_slot]),
                    "4096x4096 pixel mismatch at origin={origin:?} screen=({sx},{sy}) map=({mx},{my})"
                );
            }
        }
    }

    // 3. Walking steps across the overworld never re-decode the 4096x4096 PNGs.
    for _ in 0..8 {
        animation.begin_tick(&mut scene, Some(session.activity()));
        let frame = session.frame(Pad::new(Button::Left));
        let observed = animation.observe(&session, &frame).unwrap();
        let vp = FieldViewport::new(
            (
                session.runtime().camera().position().0 - 40,
                session.runtime().camera().position().1 - 1,
            ),
            400,
            226,
        )
        .unwrap();
        canvas.render_observed(&observed, &overlay, vp).unwrap();
    }
    assert_eq!(
        canvas.stats().map_decodes,
        2,
        "walking and seam panning across 4096x4096 tiled overworld must never re-decode"
    );
    assert_eq!(canvas.accounting().window_reloads, 0);
}

#[test]
fn incompressible_baked_rgba_map_bounds_heap_reuses_nearby_window_and_reloads_on_far_pan() {
    // 32x32 chunks = 1024x1024 wrapping map.
    // Raw baked RGBA is 4 MiB per plane (8 MiB base + overlay), with every 16x16
    // tile unique so tiling aborts mid-stream and falls back to bounded nearby windows!
    let scratch = wrapping_sandbox("canvas-incompressible-rgba", 32, 32, json!([]));
    let base_rgba = incompressible_rgba_board(1024, 1024, 1, false);
    let over_rgba = incompressible_rgba_board(1024, 1024, 2, true);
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
    // Baked RGBA patch atlases: base patch paints solid [240, 10, 200, 255] at chunk (0, 0),
    // overlay patch erases priority overlay at chunk (0, 0) with transparent [0, 0, 0, 0].
    let patch_base: Vec<u8> = [240u8, 10, 200, 255].repeat(32 * 32);
    let patch_over = vec![0u8; 32 * 32 * 4];
    std::fs::write(
        scratch.join("maps/000_SandboxWorld_patch.png"),
        encode_rgba_png(32, 32, &patch_base),
    )
    .unwrap();
    std::fs::write(
        scratch.join("maps/000_SandboxWorld_patch_over.png"),
        encode_rgba_png(32, 32, &patch_over),
    )
    .unwrap();

    // Activate event flag 53 so layout patch at chunk (0, 0) ([0..32, 0..32)) applies!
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
                char_x: 32 * 16,
                char_y: 32 * 16,
            },
        })
        .unwrap();
    let overlay = PackOverlay::base(scratch.path());
    let mut animation = FieldAnimation::default();
    let entered = animation.enter_field(&session);
    let mut canvas = FieldCanvas::new();

    // 1. Initial render around (400, 400).
    let start_vp = FieldViewport::new((400, 400), 400, 226).unwrap();
    canvas
        .render_observed(&entered, &overlay, start_vp)
        .unwrap();
    assert_eq!(canvas.map_size(), Some((1024, 1024)));
    let a1 = canvas.accounting();
    assert!(
        a1.map_bytes <= a1.map_ceiling_bytes,
        "incompressible 8 MiB raw map must stay <= {} ceiling, got {}",
        a1.map_ceiling_bytes,
        a1.map_bytes
    );
    assert_eq!(a1.window_reloads, 0);
    let decodes_after_load = canvas.stats().map_decodes;

    // 2. Nearby pans (+2px, +16px, +48px, -40px): MUST reuse retained nearby window
    //    with ZERO PNG re-decodes!
    for (dx, dy) in [(2, 0), (16, 8), (48, 40), (-40, -32)] {
        let near_vp = FieldViewport::new((400 + dx, 400 + dy), 400, 226).unwrap();
        canvas.render_observed(&entered, &overlay, near_vp).unwrap();
        assert_eq!(
            canvas.stats().map_decodes,
            decodes_after_load,
            "nearby pan ({dx},{dy}) must not re-decode PNGs"
        );
        assert_eq!(canvas.accounting().window_reloads, 0);
    }

    // 3. Far pan across the wrapping seam covering patched chunk (0, 0) at origin (-16, -16):
    //    reloads bounded windows, stays within ceiling, and preserves patch erasure + partial alpha!
    let seam_vp = FieldViewport::new((-16, -16), 400, 226).unwrap();
    canvas.render_observed(&entered, &overlay, seam_vp).unwrap();
    let a2 = canvas.accounting();
    assert!(
        a2.window_reloads >= 2,
        "far pan must reload both base and overlay windows, got {}",
        a2.window_reloads
    );
    assert!(
        a2.map_bytes <= a2.map_ceiling_bytes,
        "after window reload, map_bytes {} must stay <= {}",
        a2.map_bytes,
        a2.map_ceiling_bytes
    );
    // Patched chunk (0, 0) sits at viewport (16..48, 16..48): base replaced with [240, 10, 200]
    // and priority overlay erased to transparent, so conservative coverage is FULL opaque!
    canvas
        .covered(Rect::new(16, 16, 32, 32))
        .expect("erased overlay over opaque patched base is fully covered");
    assert_eq!(canvas.pixel(20, 20), Some([240, 10, 200]));
    assert_eq!(canvas.pixel_rgba(20, 20), Some([240, 10, 200, 255]));

    // Outside the patched chunk, compare a native 320x224 seam view against direct `field_layer`
    // (verifying exact pixel + partial-alpha coverage parity across the wrapping seam!).
    let native_vp = FieldViewport::for_session(&session);
    canvas
        .render_observed(&entered, &overlay, native_vp)
        .unwrap();
    let expected = entered.field_layer(&overlay).unwrap();
    assert_eq!(canvas.to_layer().as_ref(), Some(&expected));
    // Verify a partial-alpha overlay pixel (where (x + y + 2) % 7 == 1) is uncovered in canvas.
    let cam = native_vp.origin();
    let mut saw_partial = false;
    for sy in 0..32usize {
        for sx in 0..32usize {
            let mx = (i64::from(cam.0) + sx as i64).rem_euclid(1024) as usize;
            let my = (i64::from(cam.1) + sy as i64).rem_euclid(1024) as usize;
            if (mx >= 32 || my >= 32) && (mx + my + 2) % 7 == 1 {
                assert_eq!(
                    canvas.covered(Rect::new(sx as i32, sy as i32, 1, 1)),
                    Err(Coverage::Uncovered { x: sx, y: sy })
                );
                assert_eq!(canvas.pixel_rgba(sx, sy).unwrap()[3], 255);
                saw_partial = true;
                break;
            }
        }
        if saw_partial {
            break;
        }
    }
    assert!(saw_partial, "test must exercise partial-alpha baked pixels");
}

#[test]
fn art_cycle_eviction_keeps_multi_frame_incompressible_maps_within_map_ceiling() {
    // 1024x1024 incompressible baked RGBA map with 4 distinct art-cycle frames
    // (4 * 1 MiB > 2.5 MiB default map ceiling -> inactive frames must evict!).
    let scratch = wrapping_sandbox("canvas-cycle-eviction", 32, 32, json!([]));
    set_sprite_cram_lines(scratch.path());
    for frame in 0..4usize {
        let mut rgba = incompressible_rgba_board(1024, 1024, 10 + frame, false);
        // Tag pixel (0, 16) (below the 8px priority overlay strip) with a unique opaque colour per frame.
        let at = (16 * 1024) * 4;
        rgba[at..at + 4].copy_from_slice(&[20 + frame as u8 * 50, 200, 100, 255]);
        let name = if frame == 0 {
            "maps/000_SandboxWorld.png".to_owned()
        } else {
            format!("maps/000_SandboxWorld_f{frame}.png")
        };
        std::fs::write(scratch.join(name), encode_rgba_png(1024, 1024, &rgba)).unwrap();
    }
    let world_json = scratch.join("maps/000_SandboxWorld.json");
    let mut rec: Value = serde_json::from_slice(&std::fs::read(&world_json).unwrap()).unwrap();
    rec["map_update_palette"] = json!(words());
    rec["art_cycle_images"] = json!({
        "maps/000_SandboxWorld.png": [
            "maps/000_SandboxWorld.png",
            "maps/000_SandboxWorld_f1.png",
            "maps/000_SandboxWorld_f2.png",
            "maps/000_SandboxWorld_f3.png"
        ]
    });
    rec["map_updates"] = json!([{
        "index": 1,
        "routine": "cycle",
        "address": "0x100",
        "program": {
            "kind": "tile_dma_cycle",
            "frame_count": 4,
            "frame_mask": 1,
            "gates": []
        }
    }]);
    std::fs::write(&world_json, serde_json::to_vec_pretty(&rec).unwrap()).unwrap();

    let overlay = PackOverlay::base(scratch.path());
    let mut session = world_session(scratch.path(), 8, 8);
    let mut animation = FieldAnimation::default();
    let mut scene = SceneVisuals::default();
    animation.enter_field(&session);
    let mut canvas = FieldCanvas::new();
    let vp = FieldViewport::new((0, 0), 400, 226).unwrap();

    let mut seen_frames = std::collections::BTreeSet::new();
    for _ in 0..16 {
        animation.begin_tick(&mut scene, Some(session.activity()));
        let frame = session.frame(Pad::NEUTRAL);
        let observed = animation.observe(&session, &frame).unwrap();
        canvas.render_observed(&observed, &overlay, vp).unwrap();
        let art_frame = session.runtime().tile_art_frame();
        seen_frames.insert(art_frame);
        let acct = canvas.accounting();
        assert!(
            acct.map_bytes <= acct.map_ceiling_bytes,
            "art frame {art_frame}: map_bytes {} exceeded ceiling {}",
            acct.map_bytes,
            acct.map_ceiling_bytes
        );
        assert_eq!(
            canvas.pixel(0, 16),
            Some([20 + art_frame * 50, 200, 100]),
            "art frame {art_frame} must render its own pixels"
        );
    }
    assert_eq!(seen_frames, [0, 1, 2, 3].into());
    assert!(
        canvas.accounting().map_frame_evictions >= 1,
        "4 incompressible 1 MiB frames must evict inactive frames under 2.5 MiB cap"
    );
}

#[test]
fn strip_cache_lru_bounds_entries_and_bytes_protects_active_and_releases_on_invalidate() {
    // Build one PackOverlay containing 8 distinct maps (each with its own NPC sheet)
    // plus a 9th map carrying an oversized baked RGBA NPC strip (49 KiB > 24 KiB cap),
    // simulating a multi-map route under a single PackOverlay.
    let scratch = psiv_testkit::scratch_dir("canvas-strip-lru-bounds");
    psiv_testkit::editable_copy(&psiv_testkit::sandbox_pack(), scratch.path());
    let npcs_path = scratch.join("sprites/npcs.json");
    let mut npcs_doc: Value = serde_json::from_slice(&std::fs::read(&npcs_path).unwrap()).unwrap();
    let template_sheet = npcs_doc["sheets"][0].clone();
    let sheets_arr = npcs_doc["sheets"].as_array_mut().unwrap();
    for i in 0..8usize {
        let mut entry = template_sheet.clone();
        let id = format!("Npc{i}");
        let png_rel = format!("sprites/npc_{i}.png");
        entry["id"] = json!(id);
        entry["png"] = json!(png_rel);
        let mut pal = vec![[0u8, 0, 0]; 16];
        pal[1] = [30 + i as u8 * 25, 180, 220 - i as u8 * 20];
        std::fs::write(
            scratch.join(&png_rel),
            png::encode_indexed(128, 24, &[1u8; 128 * 24], &pal, &[0]).unwrap(),
        )
        .unwrap();
        sheets_arr.push(entry);
    }
    let mut giant_entry = template_sheet;
    giant_entry["id"] = json!("GiantNpc");
    giant_entry["png"] = json!("sprites/giant_npc.png");
    giant_entry["frame_height"] = json!(96);
    std::fs::write(
        scratch.join("sprites/giant_npc.png"),
        encode_rgba_png(128, 96, &[200u8, 50, 90, 255].repeat(128 * 96)),
    )
    .unwrap();
    sheets_arr.push(giant_entry);
    npcs_doc["sheet_count"] = json!(sheets_arr.len());
    std::fs::write(&npcs_path, serde_json::to_vec_pretty(&npcs_doc).unwrap()).unwrap();

    let base_town: Value =
        serde_json::from_slice(&std::fs::read(scratch.join("maps/010_SandboxTown.json")).unwrap())
            .unwrap();
    let manifest_path = scratch.join("manifest.json");
    let mut manifest: Value =
        serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
    let maps_arr = manifest["maps"].as_array_mut().unwrap();
    let base_entry = maps_arr[0].clone();
    for idx in 0..9usize {
        let map_id = 0x20 + idx as u16;
        let sheet_name = if idx < 8 {
            format!("Npc{idx}")
        } else {
            "GiantNpc".to_owned()
        };
        let rel = format!("maps/{map_id:03x}_RouteMap.json");
        let mut rec = base_town.clone();
        rec["id"] = json!(map_id);
        rec["id_hex"] = json!(format!("{map_id:#05x}"));
        rec["symbol"] = json!(format!("RouteMap{idx}"));
        rec["npcs"] = json!([{
            "art_tile": 0,
            "dialogue_id": 0,
            "facing": { "id": 0, "name": "down" },
            "index": 0,
            "object_id": 56,
            "record_offset": "0x000000",
            "sprite": {
                "idle_sequence": "idle_down",
                "sheet": sheet_name,
                "sheets": "sprites/npcs.json",
                "walk_sequence": "walk_down"
            },
            "sprite_reason": null,
            "symbol": "NPCType1",
            "x_cell": 6,
            "x_pixels": 6 * 16,
            "y_cell": 6,
            "y_pixels": 5 * 16
        }]);
        std::fs::write(scratch.join(&rel), serde_json::to_vec_pretty(&rec).unwrap()).unwrap();
        let mut entry = base_entry.clone();
        entry["id"] = json!(map_id);
        entry["id_hex"] = json!(format!("{map_id:#05x}"));
        entry["symbol"] = json!(format!("RouteMap{idx}"));
        entry["json"] = json!(rel);
        maps_arr.push(entry);
    }
    manifest["map_count"] = json!(maps_arr.len());
    std::fs::write(
        &manifest_path,
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();

    let boot_map = |map_id: u16| {
        let mut game = GameState::new();
        game.set_party([Some(CharId(0)), None, None, None, None]);
        Session::start(GameData::load(scratch.path()).unwrap())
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

    let budget = FieldCanvasBudget {
        strip_cache_max_entries: 3,
        strip_cache_max_bytes: 24 * 1024,
        ..FieldCanvasBudget::DEFAULT
    };
    let mut canvas = FieldCanvas::with_budget(budget).expect("valid tight strip budget");
    let overlay = PackOverlay::base(scratch.path());

    // Traverse all 8 route maps under one PackOverlay: Leader stays warm while
    // older maps' NPC strips evict deterministically under the 3-entry / 24 KiB cap.
    for i in 0..8usize {
        let sess = boot_map(0x20 + i as u16);
        let mut anim = FieldAnimation::default();
        let obs = anim.enter_field(&sess);
        let vp = FieldViewport::for_session(&sess);
        canvas.render_observed(&obs, &overlay, vp).unwrap();
        let acct = canvas.accounting();
        assert!(
            acct.strip_entries <= budget.strip_cache_max_entries,
            "map {i}: strip_entries {} > {}",
            acct.strip_entries,
            budget.strip_cache_max_entries
        );
        assert!(
            acct.strip_bytes <= budget.strip_cache_max_bytes,
            "map {i}: strip_bytes {} > {}",
            acct.strip_bytes,
            budget.strip_cache_max_bytes
        );
        // Stationary hit must not re-decode or evict active strips.
        let before = canvas.stats();
        let hit = canvas.render_observed(&obs, &overlay, vp).unwrap();
        assert!(!hit.redrawn);
        assert_eq!(canvas.stats().strip_decodes, before.strip_decodes);
    }
    assert!(
        canvas.accounting().strip_evictions >= 6,
        "traversing 8 maps with distinct NPC strips under a 3-entry cap must evict inactive strips"
    );

    // Negative control: map 0x28 carries GiantNpc (49 KiB > 24 KiB cap) alongside Leader.
    // Active strips stay resident so rendering succeeds cleanly, while all inactive strips evict!
    let giant_sess = boot_map(0x28);
    let mut giant_anim = FieldAnimation::default();
    let giant_obs = giant_anim.enter_field(&giant_sess);
    canvas
        .render_observed(
            &giant_obs,
            &overlay,
            FieldViewport::for_session(&giant_sess),
        )
        .expect("active oversized strip renders cleanly");
    assert!(canvas.sprites().iter().any(|s| s.sheet == "GiantNpc"));
    assert_eq!(
        canvas.accounting().strip_entries,
        2,
        "only active Leader + GiantNpc remain resident"
    );

    // Move back to town (no GiantNpc): GiantNpc is immediately evicted and cache drops within cap!
    let town_session = field(scratch.path());
    let mut town_anim = FieldAnimation::default();
    let town_obs = town_anim.enter_field(&town_session);
    canvas
        .render_observed(
            &town_obs,
            &overlay,
            FieldViewport::for_session(&town_session),
        )
        .unwrap();
    let after_town = canvas.accounting();
    assert!(after_town.strip_bytes <= budget.strip_cache_max_bytes);
    assert!(after_town.strip_entries <= budget.strip_cache_max_entries);

    // Invalidation releases map, strip and scratch-buffer capacities to zero.
    canvas.invalidate();
    let cleared = canvas.accounting();
    assert_eq!(cleared.map_bytes, 0);
    assert_eq!(cleared.strip_bytes, 0);
    assert_eq!(cleared.strip_entries, 0);
    assert_eq!(cleared.buffer_bytes, 0);
    assert_eq!(cleared.total_resident_bytes, 0);
}
