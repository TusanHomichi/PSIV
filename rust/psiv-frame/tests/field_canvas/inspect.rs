//! Contract tests for [`FieldCanvas::inspect_sprite`] (live full-sheet palette
//! resolution, placement geometry, occlusion mask and ambiguity controls)
//! against the committed MIT sandbox pack.

use psiv_core::SceneOp;
use psiv_data::color::cram_rgb;
use psiv_data::{PRESENTATION_FILE, PackOverlay};
use psiv_frame::animation::FieldAnimation;
use psiv_frame::field::actors::TemporarySheets;
use psiv_frame::field::{
    FieldCanvas, FieldObject, FieldSpriteLookup, FieldSpriteSelector, FieldViewport,
};
use psiv_frame::scene::SceneVisuals;
use psiv_frame::sprites::field_vehicle;
use psiv_frame::{HEIGHT, Rect, WIDTH};
use psiv_pack::png;
use psiv_runtime::RuntimeEvent;
use serde_json::{Value, json};

use crate::fixture::{lit_session_with_palette, set_sprite_cram_lines};
use crate::sandbox::{TOWN_JSON, lit_sandbox, words};

fn vehicle_sheet_entry(id: &str, png_path: &str, line: u8) -> Value {
    let frames = json!([{ "duration_ticks": 5, "index": 0 }]);
    let walk = json!([
        { "duration_ticks": 5, "index": 0 },
        { "duration_ticks": 5, "index": 1 }
    ]);
    json!({
        "id": id,
        "png": png_path,
        "frame_width": 8,
        "frame_height": 8,
        "frame_count": 2,
        "origin_x": 4,
        "origin_y": 8,
        "palette": { "cram_line": line },
        "sequences": {
            "idle_down": { "frames": frames, "loop": true },
            "idle_up": { "frames": frames, "loop": true },
            "idle_left": { "frames": frames, "loop": true },
            "idle_right": { "frames": frames, "loop": true },
            "walk_down": { "frames": walk, "loop": true },
            "walk_up": { "frames": walk, "loop": true },
            "walk_left": { "frames": walk, "loop": true },
            "walk_right": { "frames": walk, "loop": true }
        }
    })
}

#[test]
fn inspect_sprite_resolves_full_live_vehicle_sheet_occlusion_and_cram_isolation() {
    let scratch = lit_sandbox("canvas-inspect-vehicle", false);
    set_sprite_cram_lines(scratch.path());

    // Two-frame 16x8 vehicle strip: frame 0 has index 3 on x in 0..4 and
    // transparent 0 on x in 4..8; frame 1 has index 7 across all 8 columns.
    let mut strip_pixels = Vec::with_capacity(16 * 8);
    for _y in 0..8 {
        for x in 0..16 {
            strip_pixels.push(match x {
                0..4 => 3,
                8..16 => 7,
                _ => 0,
            });
        }
    }
    let baked: Vec<[u8; 3]> = (0..16u8).map(|i| [i * 12, 10, 20]).collect();
    std::fs::write(
        scratch.join("sprites/vehicle_probe.png"),
        png::encode_indexed(16, 8, &strip_pixels, &baked, &[0]).unwrap(),
    )
    .unwrap();
    let vehicles = json!({
        "format_version": 5,
        "kind": "field_vehicles",
        "sheet_count": 3,
        "sheets": [
            vehicle_sheet_entry("LandRover", "sprites/vehicle_probe.png", 3),
            vehicle_sheet_entry("IceDigger", "sprites/vehicle_probe.png", 3),
            vehicle_sheet_entry("Hydrofoil", "sprites/vehicle_probe.png", 3)
        ]
    });
    std::fs::write(
        scratch.join("sprites/vehicles.json"),
        serde_json::to_vec_pretty(&vehicles).unwrap(),
    )
    .unwrap();

    let over_rel = "maps/010_SandboxTown_over.png";
    let town_path = scratch.join(TOWN_JSON);
    let mut town: Value = serde_json::from_slice(&std::fs::read(&town_path).unwrap()).unwrap();
    town["png_over"] = json!(over_rel);
    std::fs::write(&town_path, serde_json::to_vec_pretty(&town).unwrap()).unwrap();

    let mut base_words = words();
    base_words[48 + 3] = 0x0246;
    base_words[48 + 7] = 0x0C84;
    let mut session = lit_session_with_palette(scratch.path(), &base_words);
    session.debug_mount_vehicle(1).expect("mount Land Rover");

    // Priority overlay covers rows above the vehicle's vertical midpoint so it
    // clips the top 4 rows of the 8px-tall vehicle while leaving the bottom 4
    // rows unoccluded.
    let vehicle_anchor = field_vehicle(session.runtime())
        .expect("mounted vehicle draw state")
        .anchor;
    let overlay_cutoff = vehicle_anchor.1 - 4;
    let mut over_pixels = vec![0u8; WIDTH * HEIGHT];
    for y in 0..overlay_cutoff as usize {
        for x in 0..WIDTH {
            over_pixels[y * WIDTH + x] = 10;
        }
    }
    let map_pal: Vec<[u8; 3]> = (0..32u8).map(|i| [i, 0, 0]).collect();
    std::fs::write(
        scratch.join(over_rel),
        png::encode_indexed(WIDTH as u32, HEIGHT as u32, &over_pixels, &map_pal, &[0]).unwrap(),
    )
    .unwrap();

    let overlay = PackOverlay::base(scratch.path());
    let sheets = TemporarySheets::load(&overlay).unwrap();
    let mut animation = FieldAnimation::default();
    let mut scene = SceneVisuals::default();
    let mut canvas = FieldCanvas::new();

    assert_eq!(
        canvas
            .inspect_sprite(FieldSpriteSelector::Vehicle)
            .expect("before first render"),
        FieldSpriteLookup::Absent
    );

    let entered = animation.enter_field_with_scene(&session, &mut scene, &sheets);
    let vp = FieldViewport::for_session(&session);
    canvas
        .render_presentation(&entered, &scene, &overlay, vp)
        .expect("vehicle field renders");
    let decodes_after_first = canvas.stats().strip_decodes;

    let FieldSpriteLookup::Found(first) = canvas
        .inspect_sprite(FieldSpriteSelector::Vehicle)
        .expect("vehicle lookup")
    else {
        panic!("expected mounted vehicle placement");
    };
    assert_eq!(first.object, FieldObject::Vehicle);
    assert_eq!(first.sheet, "LandRover");
    assert_eq!(first.cram_line, Some(3));
    assert!(first.live_palette);
    assert_eq!(first.frame, 0);
    assert_eq!(first.region_rect, Rect::new(0, 0, 8, 8));
    assert_eq!(first.sheet_size, (16, 8));
    assert_eq!(
        first.map_rect,
        Rect::new(
            vp.origin().0 + first.viewport_rect.x,
            vp.origin().1 + first.viewport_rect.y,
            first.viewport_rect.width,
            first.viewport_rect.height,
        )
    );
    // Both active frame 0 (index 3) and non-active frame 1 (index 7) resolve
    // through live CRAM line 3, with index 0 transparent.
    let expected_f0 = cram_rgb(base_words[48 + 3]);
    let expected_f1 = cram_rgb(base_words[48 + 7]);
    assert_eq!(
        &first.sheet_rgba[0..4],
        &[expected_f0[0], expected_f0[1], expected_f0[2], 255]
    );
    assert_eq!(&first.sheet_rgba[4 * 4..4 * 4 + 4], &[0, 0, 0, 0]);
    assert_eq!(
        &first.sheet_rgba[8 * 4..8 * 4 + 4],
        &[expected_f1[0], expected_f1[1], expected_f1[2], 255]
    );
    // Active frame pixels covered by the priority overlay (map y < overlay_cutoff)
    // are masked out while unoccluded opaque pixels below it stay marked 1.
    assert_eq!(first.unoccluded_mask.len(), 64);
    let mut unoccluded_count = 0usize;
    for dy in 0..8usize {
        let map_y = first.map_rect.y + dy as i32;
        for dx in 0..8usize {
            let expected_unoccluded = u8::from(dx < 4 && map_y >= overlay_cutoff);
            assert_eq!(
                first.unoccluded_mask[dy * 8 + dx],
                expected_unoccluded,
                "mask at ({dx}, {dy}), map_y={map_y}"
            );
            unoccluded_count += usize::from(expected_unoccluded);
        }
    }
    assert_eq!(unoccluded_count, 16);

    // Changing unrelated line 1 and line 2 keeps the full vehicle sheet
    // byte-for-byte identical without re-decoding strips.
    let mut unrelated = base_words.clone();
    unrelated[16 + 2] ^= 0x0EEE;
    unrelated[32 + 2] ^= 0x0EEE;
    let mut session_unrelated = lit_session_with_palette(scratch.path(), &unrelated);
    session_unrelated
        .debug_mount_vehicle(1)
        .expect("mount Land Rover");
    let mut anim_unrelated = FieldAnimation::default();
    let obs_unrelated =
        anim_unrelated.enter_field_with_scene(&session_unrelated, &mut scene, &sheets);
    canvas
        .render_presentation(&obs_unrelated, &scene, &overlay, vp)
        .expect("render with unrelated line change");
    let FieldSpriteLookup::Found(after_unrelated) = canvas
        .inspect_sprite(FieldSpriteSelector::Vehicle)
        .expect("vehicle lookup after unrelated change")
    else {
        panic!("expected vehicle placement");
    };
    assert_eq!(after_unrelated.sheet_rgba, first.sheet_rgba);
    assert_eq!(canvas.stats().strip_decodes, decodes_after_first);

    // Changing CRAM line 3 updates both frames in the full sheet while keeping
    // the alpha channel unchanged and doing zero strip re-decodes.
    let mut toned = base_words.clone();
    toned[48 + 3] = 0x0EEE;
    toned[48 + 7] = 0x0ACA;
    let mut session_toned = lit_session_with_palette(scratch.path(), &toned);
    session_toned
        .debug_mount_vehicle(1)
        .expect("mount Land Rover");
    let mut anim_toned = FieldAnimation::default();
    let obs_toned = anim_toned.enter_field_with_scene(&session_toned, &mut scene, &sheets);
    canvas
        .render_presentation(&obs_toned, &scene, &overlay, vp)
        .expect("render with toned line 3");
    let FieldSpriteLookup::Found(after_tone) = canvas
        .inspect_sprite(FieldSpriteSelector::Vehicle)
        .expect("vehicle lookup after tone")
    else {
        panic!("expected vehicle placement");
    };
    assert_eq!(canvas.stats().strip_decodes, decodes_after_first);
    assert_ne!(after_tone.sheet_rgba, first.sheet_rgba);
    let toned_f0 = cram_rgb(toned[48 + 3]);
    let toned_f1 = cram_rgb(toned[48 + 7]);
    assert_eq!(
        &after_tone.sheet_rgba[0..4],
        &[toned_f0[0], toned_f0[1], toned_f0[2], 255]
    );
    assert_eq!(
        &after_tone.sheet_rgba[8 * 4..8 * 4 + 4],
        &[toned_f1[0], toned_f1[1], toned_f1[2], 255]
    );
    for (before_px, after_px) in first
        .sheet_rgba
        .as_chunks::<4>()
        .0
        .iter()
        .zip(after_tone.sheet_rgba.as_chunks::<4>().0)
    {
        assert_eq!(before_px[3], after_px[3], "alpha must stay fixed");
    }

    canvas.invalidate();
    assert_eq!(
        canvas
            .inspect_sprite(FieldSpriteSelector::Vehicle)
            .expect("after invalidate"),
        FieldSpriteLookup::Absent
    );
}

#[test]
fn inspect_sprite_handles_temporary_object_line_stability_and_ambiguity() {
    let scratch = lit_sandbox("canvas-inspect-temporary", false);
    set_sprite_cram_lines(scratch.path());

    // 64x32 two-frame temporary sheet (object 0x188 / art tile 0x3A5) on line 3.
    let mut strip = vec![0u8; 64 * 32];
    for y in 0..32 {
        for x in 0..64 {
            let idx = ((x + y) % 14) as u8;
            strip[y * 64 + x] = idx;
        }
    }
    let baked: Vec<[u8; 3]> = (0..16u8).map(|i| [i * 10, i * 8, 40]).collect();
    std::fs::write(
        scratch.join("presentation/igglanova.png"),
        png::encode_indexed(64, 32, &strip, &baked, &[0]).unwrap(),
    )
    .unwrap();
    let panels_path = scratch.join(PRESENTATION_FILE);
    let mut panels: Value = serde_json::from_slice(&std::fs::read(&panels_path).unwrap()).unwrap();
    panels["temporary_objects"] = json!([{
        "object_id": 0x0188u16,
        "art_tile": 0x03A5u16,
        "png": "presentation/igglanova.png",
        "frame_width": 32,
        "frame_height": 32,
        "origin_x": 16,
        "origin_y": 32,
        "palette": { "cram_line": 3 },
        "sequences": {
            "idle_down": {
                "frames": [
                    { "index": 0, "duration_ticks": 8 },
                    { "index": 1, "duration_ticks": 8 }
                ]
            }
        }
    }]);
    std::fs::write(&panels_path, serde_json::to_vec_pretty(&panels).unwrap()).unwrap();

    let mut pal = words();
    for i in 1..14u16 {
        pal[48 + usize::from(i)] = ((i & 7) << 1) | (((i >> 3) & 1) << 9) | 0x0E0;
    }
    let session = lit_session_with_palette(scratch.path(), &pal);
    let overlay = PackOverlay::base(scratch.path());
    let sheets = TemporarySheets::load(&overlay).unwrap();
    let mut animation = FieldAnimation::default();
    let mut scene = SceneVisuals::default();
    let mut canvas = FieldCanvas::new();

    let _ = animation.enter_field_with_scene(&session, &mut scene, &sheets);
    let spawn_one = RuntimeEvent::ScenePresentation {
        op: SceneOp::CreateFieldObject {
            slot: 7,
            object_id: 0x0188,
            art_tile: 0x03A5,
            x: 48,
            y: 64,
        },
        panel_dialogue_mode: false,
    };
    let rebuild = animation.event(session.runtime(), &spawn_one);
    scene.observe_event(&spawn_one, rebuild);
    let observed = animation.sample(&session, None);
    let vp = FieldViewport::for_session(&session);
    canvas
        .render_presentation(&observed, &scene, &overlay, vp)
        .expect("temporary object renders");

    assert_eq!(
        canvas
            .inspect_sprite(FieldSpriteSelector::TemporaryObject(0x0189))
            .expect("other id absent"),
        FieldSpriteLookup::Absent
    );
    let FieldSpriteLookup::Found(found) = canvas
        .inspect_sprite(FieldSpriteSelector::TemporaryObject(0x0188))
        .expect("0x188 lookup")
    else {
        panic!("expected temporary object 0x188");
    };
    assert_eq!(found.object, FieldObject::Temporary(7));
    assert_eq!(found.cram_line, Some(3));
    assert!(found.live_palette);
    assert_eq!(found.sheet_size, (64, 32));
    assert_eq!(found.region_rect, Rect::new(0, 0, 32, 32));
    assert_eq!(found.map_rect, Rect::new(32, 32, 32, 32));
    assert!(found.unoccluded_mask.contains(&1));
    for (idx, px) in strip.iter().zip(found.sheet_rgba.as_chunks::<4>().0) {
        if *idx == 0 {
            assert_eq!(*px, [0, 0, 0, 0]);
        } else {
            let [r, g, b] = cram_rgb(pal[48 + usize::from(*idx)]);
            assert_eq!(*px, [r, g, b, 255]);
        }
    }

    // Spawning a second placement with the same object_id is reported as
    // ambiguous rather than silently picking one.
    let spawn_two = RuntimeEvent::ScenePresentation {
        op: SceneOp::CreateFieldObject {
            slot: 8,
            object_id: 0x0188,
            art_tile: 0x03A5,
            x: 160,
            y: 96,
        },
        panel_dialogue_mode: false,
    };
    let rebuild_two = animation.event(session.runtime(), &spawn_two);
    scene.observe_event(&spawn_two, rebuild_two);
    let observed_two = animation.sample(&session, None);
    canvas
        .render_presentation(&observed_two, &scene, &overlay, vp)
        .expect("duplicate temporary objects render");
    assert_eq!(
        canvas
            .inspect_sprite(FieldSpriteSelector::TemporaryObject(0x0188))
            .expect("duplicate lookup"),
        FieldSpriteLookup::Ambiguous { count: 2 }
    );
}
