use std::collections::{BTreeMap, BTreeSet};

use psiv_core::{Direction, EclipseTorchObject, EclipseTorchSequence, EclipseTorchSpawn};
use psiv_data::panel_manifest::TemporaryObjectRecord;

use super::{
    BEAM_SEQUENCE, ECLIPSE_TORCH_ART_TILE, ECLIPSE_TORCH_OBJECT_ID, EclipseTorchDraw, RewrittenNpc,
    TemporarySheetSpec, TemporarySheets, beam_frame, eclipse_torch_draw, eclipse_torch_frame,
    eclipse_torch_sequence_name, place_eclipse_torch, rewritten_npc_art_tile, rewritten_npc_frame,
    temporary_sheet_id,
};
use crate::field::FieldObject;
use crate::frame::Rect;
use crate::scene::SceneVisuals;
use crate::software::Unsupported;
use crate::sprites::sprite_sequences;

#[test]
fn eclipse_torch_draws_only_the_runtime_mapping_at_literal_pixels() {
    for (sequence, period, lifetime, expected_seq) in [
        (EclipseTorchSequence::Fast, 8u8, 32u8, "walk_down"),
        (EclipseTorchSequence::Medium, 12u8, 48u8, "walk_up"),
        (EclipseTorchSequence::Slow, 16u8, 64u8, "walk_right"),
    ] {
        let mut object = EclipseTorchObject::new(EclipseTorchSpawn {
            slot: 3,
            x: 0xBC0,
            y: 0xA0,
            sequence,
        });
        assert_eq!(eclipse_torch_draw(&object), None);
        for pass in 1..=lifetime {
            object.object_pass();
            let expected = if pass < lifetime {
                Some(EclipseTorchDraw {
                    slot: 3,
                    object_id: ECLIPSE_TORCH_OBJECT_ID,
                    art_tile: ECLIPSE_TORCH_ART_TILE,
                    sequence: expected_seq,
                    mapping: pass / period,
                    anchor: (0xBC0, 0xA0),
                })
            } else {
                None
            };
            // Negative control: repeated reads never advance the runtime pose.
            for _ in 0..5 {
                assert_eq!(eclipse_torch_draw(&object), expected);
            }
        }
    }
}

#[test]
fn eclipse_torch_selects_the_packed_retail_sequences() {
    assert_eq!(
        eclipse_torch_sequence_name(EclipseTorchSequence::Fast),
        "walk_down"
    );
    assert_eq!(
        eclipse_torch_sequence_name(EclipseTorchSequence::Medium),
        "walk_up"
    );
    assert_eq!(
        eclipse_torch_sequence_name(EclipseTorchSequence::Slow),
        "walk_right"
    );
}

#[test]
fn eclipse_torch_and_beam_frames_follow_direct_mapping_and_refuse_missing_entries() {
    let sequences = sprite_sequences([
        (
            "walk_up".to_owned(),
            vec![(3, 12), (1, 12), (0, 12), (2, 12)],
        ),
        (
            BEAM_SEQUENCE.to_owned(),
            vec![(4, 99), (5, 1), (6, 7), (7, 3)],
        ),
    ]);
    let mut object = EclipseTorchObject::new(EclipseTorchSpawn {
        slot: 1,
        x: 0xBA0,
        y: 0xA0,
        sequence: EclipseTorchSequence::Medium,
    });
    object.object_pass();
    let draw = eclipse_torch_draw(&object).expect("mapping 0 built");
    assert_eq!(eclipse_torch_frame(&sequences, &draw), Some(3));
    let out_of_range = EclipseTorchDraw { mapping: 4, ..draw };
    assert_eq!(eclipse_torch_frame(&sequences, &out_of_range), None);
    let missing_seq = EclipseTorchDraw {
        sequence: "walk_right",
        ..draw
    };
    assert_eq!(eclipse_torch_frame(&sequences, &missing_seq), None);

    for (mapping, expected) in [4, 5, 6, 7].into_iter().enumerate() {
        assert_eq!(beam_frame(&sequences, mapping as u8), Some(expected));
    }
    assert_eq!(beam_frame(&sequences, 4), None);
    assert_eq!(beam_frame(&BTreeMap::new(), 0), None);
}

#[test]
fn rewritten_npc_lookup_requires_matching_art_tile_as_well_as_routine() {
    let mut assets = BTreeMap::new();
    assets.insert((0x194u16, 0x202u16), "sekreas");
    assets.insert((0x34Cu16, 0x372u16), "strip_club_customer");

    // Event_RanchOwner rewrites object 0 to routine $194 while retaining
    // its original art tile $24D: must NOT match Sekreas ($194, $202).
    let ranch_tile = rewritten_npc_art_tile(None, 0x24D);
    assert_eq!(assets.get(&(0x194, ranch_tile)), None);

    // Event_StrippersAppearing rewrites object 0 to routine $34C on its
    // record tile $372: matches StripClubCustomer ($34C, $372).
    let customer_tile = rewritten_npc_art_tile(None, 0x372);
    assert_eq!(
        assets.get(&(0x34C, customer_tile)),
        Some(&"strip_club_customer")
    );

    // An explicit SetArtTile override wins over the map record's tile.
    let overridden = rewritten_npc_art_tile(Some(0x202), 0x24D);
    assert_eq!(assets.get(&(0x194, overridden)), Some(&"sekreas"));
}

#[test]
fn rewritten_npc_frames_are_read_only_and_refuse_unknown_or_stale_history() {
    let sequences = sprite_sequences([
        ("idle_down".to_owned(), vec![(1, 2), (2, 2)]),
        ("idle_up".to_owned(), vec![(3, 4)]),
        ("collapse".to_owned(), vec![(4, 2), (5, 2), (6, 2)]),
    ]);
    let npc = RewrittenNpc {
        slot: 2,
        object_id: 0x34C,
        art_tile: 0x372,
        facing: Direction::Down,
        anchor: (128, 64),
    };
    let mut visuals = SceneVisuals::default();

    // Facing-driven animated sequence needs a presentation tick.
    assert_eq!(
        rewritten_npc_frame(&npc, &sequences, None, false, None, &visuals),
        None
    );
    assert_eq!(
        rewritten_npc_frame(&npc, &sequences, None, false, Some(2), &visuals),
        Some(2)
    );
    // Clock-free facing sequence resolves even without a tick.
    let up = RewrittenNpc {
        facing: Direction::Up,
        ..npc
    };
    assert_eq!(
        rewritten_npc_frame(&up, &sequences, None, false, None, &visuals),
        Some(3)
    );

    // Authored play-once sequence refuses unobserved start tick without mutating visuals.
    assert_eq!(
        rewritten_npc_frame(
            &npc,
            &sequences,
            Some("collapse"),
            true,
            Some(100),
            &visuals
        ),
        None
    );
    assert_eq!(visuals.rewritten_start(npc.slot), None);

    // After observation latches (slot, object_id, art_tile) at tick 100, reads are exact.
    visuals.sync_rewritten_starts(
        &[(npc.slot, npc.object_id, npc.art_tile)],
        &BTreeSet::new(),
        100,
    );
    assert_eq!(visuals.rewritten_start(npc.slot), Some(100));
    // Missing playback sequence is refused even after latching.
    assert_eq!(
        rewritten_npc_frame(&npc, &sequences, Some("missing"), true, Some(100), &visuals),
        None
    );
    // Inconsistent tick before start is refused rather than clamped to 0.
    assert_eq!(
        rewritten_npc_frame(&npc, &sequences, Some("collapse"), true, Some(99), &visuals),
        None
    );
    // Stale routine or art_tile identity on the same slot is refused.
    let other_routine = RewrittenNpc {
        object_id: 0x180,
        ..npc
    };
    let other_tile = RewrittenNpc {
        art_tile: 0x24D,
        ..npc
    };
    assert_eq!(
        rewritten_npc_frame(
            &other_routine,
            &sequences,
            Some("collapse"),
            true,
            Some(100),
            &visuals
        ),
        None
    );
    assert_eq!(
        rewritten_npc_frame(
            &other_tile,
            &sequences,
            Some("collapse"),
            true,
            Some(100),
            &visuals
        ),
        None
    );
    for (tick, expected) in [(100, 4), (102, 5), (104, 6), (120, 6)] {
        assert_eq!(
            rewritten_npc_frame(
                &npc,
                &sequences,
                Some("collapse"),
                true,
                Some(tick),
                &visuals
            ),
            Some(expected),
            "tick {tick}"
        );
    }
}

#[test]
fn temporary_sheet_spec_parses_records_and_refuses_malformed_metadata() {
    let record: TemporaryObjectRecord = serde_json::from_str(
        r#"{
            "object_id": 824,
            "art_tile": 943,
            "png": "presentation/torch.png",
            "frame_width": 16,
            "frame_height": 24,
            "origin_x": 8,
            "origin_y": 24,
            "sequences": {"walk_up": {"frames": [{"index": 0, "duration_ticks": 12}]}},
            "load_art": {"source_rom_addr": "0x150000", "destination_tile": "0x3AF"},
            "palette": {"cram_line": 3}
        }"#,
    )
    .expect("record parses");
    let spec = TemporarySheetSpec::from_record(&record).expect("spec builds");
    assert_eq!(spec.object_id, ECLIPSE_TORCH_OBJECT_ID);
    assert_eq!(spec.art_tile, ECLIPSE_TORCH_ART_TILE);
    assert_eq!(spec.load_art, Some((0x150000, 0x3AF)));
    assert_eq!(spec.cram_line, Some(3));
    assert_eq!(
        spec.sheet_id(),
        temporary_sheet_id(ECLIPSE_TORCH_OBJECT_ID, ECLIPSE_TORCH_ART_TILE)
    );
    // Geometry uses shared frame_top_left minus camera.
    assert_eq!(
        spec.frame_rect((0xBC0, 0xA0), (0xB80, 0x60)),
        Rect::new(0xBC0 - 8 - 0xB80, 0xA0 - 24 - 0x60, 16, 24)
    );

    // Negative controls: bad dimensions, bad load_art hex, duplicate key.
    let bad_dim: TemporaryObjectRecord = serde_json::from_str(
        r#"{"object_id": 824, "art_tile": 943, "png": "t.png",
            "frame_width": 0, "frame_height": 16, "origin_x": 0, "origin_y": 0,
            "sequences": {}}"#,
    )
    .unwrap();
    assert!(matches!(
        TemporarySheetSpec::from_record(&bad_dim),
        Err(Unsupported::Art(_))
    ));
    let bad_hex: TemporaryObjectRecord = serde_json::from_str(
        r#"{"object_id": 824, "art_tile": 943, "png": "t.png",
            "frame_width": 16, "frame_height": 16, "origin_x": 0, "origin_y": 0,
            "sequences": {},
            "load_art": {"source_rom_addr": "0xZZZZ", "destination_tile": "0x3AF"}}"#,
    )
    .unwrap();
    assert!(matches!(
        TemporarySheetSpec::from_record(&bad_hex),
        Err(Unsupported::Art(_))
    ));
    let bad_tile: TemporaryObjectRecord = serde_json::from_str(
        r#"{"object_id": 824, "art_tile": 943, "png": "t.png",
            "frame_width": 16, "frame_height": 16, "origin_x": 0, "origin_y": 0,
            "sequences": {},
            "load_art": {"source_rom_addr": "0x150000", "destination_tile": "0x10000"}}"#,
    )
    .unwrap();
    assert!(matches!(
        TemporarySheetSpec::from_record(&bad_tile),
        Err(Unsupported::Art(_))
    ));
    assert!(matches!(
        TemporarySheets::from_specs([spec.clone(), spec]),
        Err(Unsupported::Art(_))
    ));
}

#[test]
fn place_eclipse_torch_places_active_flames_and_refuses_missing_art_or_collision() {
    let spec = TemporarySheetSpec {
        object_id: ECLIPSE_TORCH_OBJECT_ID,
        art_tile: ECLIPSE_TORCH_ART_TILE,
        png: "torch.png".to_owned(),
        frame_width: 16,
        frame_height: 24,
        origin_x: 8,
        origin_y: 24,
        sequences: sprite_sequences([("walk_up".to_owned(), vec![(2, 12), (3, 12)])]),
        playback_sequence: None,
        playback_once: false,
        load_art: Some((0x150000, ECLIPSE_TORCH_ART_TILE)),
        cram_line: Some(3),
    };
    let sheets = TemporarySheets::from_specs([spec.clone()]).unwrap();
    let mut visuals = SceneVisuals::default();
    let mut object = EclipseTorchObject::new(EclipseTorchSpawn {
        slot: 3,
        x: 0xBC0,
        y: 0xA0,
        sequence: EclipseTorchSequence::Medium,
    });
    let mut slots = BTreeSet::new();

    let mut camera = psiv_core::Camera::new(psiv_core::CameraBounds {
        width: 4096,
        height: 4096,
        edges: psiv_core::CameraEdges::Clamped,
    });
    camera.set_position(0xB80, 0x60);

    let vp = crate::field::SpriteViewport::native(camera.position());

    // Before first owning pass, no sprite is built and slot stays free.
    let pre = place_eclipse_torch([&object], &visuals, &sheets, &camera, vp, &mut slots).unwrap();
    assert!(pre.is_empty());
    assert!(slots.is_empty());

    // After first pass: missing sheet or unloaded LoadArt is refused.
    object.object_pass();
    assert!(matches!(
        place_eclipse_torch(
            [&object],
            &visuals,
            &TemporarySheets::default(),
            &camera,
            vp,
            &mut BTreeSet::new()
        ),
        Err(Unsupported::Art(_))
    ));
    assert!(matches!(
        place_eclipse_torch(
            [&object],
            &visuals,
            &sheets,
            &camera,
            vp,
            &mut BTreeSet::new()
        ),
        Err(Unsupported::Art(_))
    ));

    // With LoadArt recorded, the flame draws at literal world pixels minus origin and camera.
    visuals.load_art(0x150000, ECLIPSE_TORCH_ART_TILE);
    let drawn = place_eclipse_torch([&object], &visuals, &sheets, &camera, vp, &mut slots).unwrap();
    assert_eq!(drawn.len(), 1);
    assert_eq!(drawn[0].object, FieldObject::EclipseTorch(3));
    assert_eq!(drawn[0].sheet, spec.sheet_id());
    assert_eq!(drawn[0].frame, Some(2));
    assert_eq!(
        drawn[0].rect,
        Rect::new(0xBC0 - 8 - 0xB80, 0xA0 - 24 - 0x60, 16, 24)
    );
    assert!(slots.contains(&3));

    // Negative control: colliding slot is refused.
    let mut taken = BTreeSet::from([3]);
    assert!(matches!(
        place_eclipse_torch([&object], &visuals, &sheets, &camera, vp, &mut taken),
        Err(Unsupported::Sprite(_))
    ));

    // Negative control: out-of-range mapping (2 > len 2) after 24 passes is refused.
    for _ in 0..23 {
        object.object_pass();
    }
    assert_eq!(object.mapping(), Some(2));
    assert!(matches!(
        place_eclipse_torch(
            [&object],
            &visuals,
            &sheets,
            &camera,
            vp,
            &mut BTreeSet::new()
        ),
        Err(Unsupported::Art(_))
    ));
}
