//! Mount, move, freeze and dismount with synthetic vehicle sheets.

use super::*;

fn vehicle_sheet_json(id: &str, png: &str, two_frame_walk: bool, cram_line: Option<u8>) -> Value {
    let walk = if two_frame_walk {
        json!([
            { "duration_ticks": 5, "index": 0 },
            { "duration_ticks": 5, "index": 1 }
        ])
    } else {
        json!([{ "duration_ticks": 5, "index": 0 }])
    };
    let idle = json!([{ "duration_ticks": 5, "index": 0 }]);
    let mut sheet = json!({
        "id": id,
        "png": png,
        "frame_width": 8,
        "frame_height": 8,
        "frame_count": if two_frame_walk { 2 } else { 1 },
        "origin_x": 4,
        "origin_y": 8,
        "sequences": {
            "idle_down": { "frames": idle, "loop": true },
            "idle_up": { "frames": idle, "loop": true },
            "idle_left": { "frames": idle, "loop": true },
            "idle_right": { "frames": idle, "loop": true },
            "walk_down": { "frames": walk, "loop": true },
            "walk_up": { "frames": walk, "loop": true },
            "walk_left": { "frames": walk, "loop": true },
            "walk_right": { "frames": walk, "loop": true }
        }
    });
    if let Some(line) = cram_line {
        sheet["palette"] = json!({ "cram_line": line });
    }
    sheet
}

fn sandbox_with_vehicles(
    label: &str,
    lit: bool,
    vehicle_line: Option<u8>,
    rows: Option<(i32, i32)>,
) -> psiv_testkit::TempDir {
    let scratch = if lit {
        lit_sandbox(label, false)
    } else {
        let dir = psiv_testkit::scratch_dir(label);
        psiv_testkit::editable_copy(&psiv_testkit::sandbox_pack(), dir.path());
        dir
    };

    // Seat a second party sheet so two-member occupant tests resolve both slots.
    let party_path = scratch.join("sprites/party.json");
    let mut party: Value = serde_json::from_slice(&std::fs::read(&party_path).unwrap()).unwrap();
    let mut follower = party["sheets"][0].clone();
    follower["id"] = json!("Scout");
    party["sheets"].as_array_mut().unwrap().push(follower);
    party["sheet_count"] = json!(2);
    if lit {
        for sheet in party["sheets"].as_array_mut().unwrap() {
            sheet["palette"] = json!({ "cram_line": 2 });
        }
        let npc_path = scratch.join("sprites/npcs.json");
        let mut npcs: Value = serde_json::from_slice(&std::fs::read(&npc_path).unwrap()).unwrap();
        for sheet in npcs["sheets"].as_array_mut().unwrap() {
            sheet["palette"] = json!({ "cram_line": 3 });
        }
        std::fs::write(&npc_path, serde_json::to_vec_pretty(&npcs).unwrap()).unwrap();
    }
    std::fs::write(&party_path, serde_json::to_vec_pretty(&party).unwrap()).unwrap();

    // Two-frame 8x8 strip: frame 0 has index 5 on x in 0..4 and transparent 0 on 4..8;
    // frame 1 has index 6 across all 8 columns.
    let mut pixels_2f = Vec::with_capacity(16 * 8);
    for _y in 0..8 {
        for x in 0..16 {
            pixels_2f.push(match x {
                0..4 => 5,
                8..16 => 6,
                _ => 0,
            });
        }
    }
    let pal_base: Vec<[u8; 3]> = (0..16u8).map(|i| [i * 10, 10, 20]).collect();
    let pal_town: Vec<[u8; 3]> = (0..16u8).map(|i| [20, i * 10, 200]).collect();
    let pal_hydro: Vec<[u8; 3]> = (0..16u8).map(|i| [10, 200, i * 10]).collect();
    std::fs::write(
        scratch.join("sprites/vehicle_2f.png"),
        png::encode_indexed(16, 8, &pixels_2f, &pal_base, &[0]).unwrap(),
    )
    .unwrap();
    std::fs::write(
        scratch.join("sprites/vehicle_2f_town.png"),
        png::encode_indexed(16, 8, &pixels_2f, &pal_town, &[0]).unwrap(),
    )
    .unwrap();
    std::fs::write(
        scratch.join("sprites/vehicle_1f.png"),
        png::encode_indexed(8, 8, &[7u8; 8 * 8], &pal_hydro, &[0]).unwrap(),
    )
    .unwrap();

    let vehicles = json!({
        "format_version": 5,
        "kind": "field_vehicles",
        "sheet_count": 3,
        "sheets": [
            vehicle_sheet_json("LandRover", "sprites/vehicle_2f.png", true, vehicle_line),
            vehicle_sheet_json("IceDigger", "sprites/vehicle_2f.png", true, vehicle_line),
            vehicle_sheet_json("Hydrofoil", "sprites/vehicle_1f.png", false, vehicle_line)
        ],
        "palette_variants": [
            {
                "map_ids": [16],
                "sheet_ids": ["LandRover_town", "IceDigger", "Hydrofoil"],
                "sheets": [
                    vehicle_sheet_json(
                        "LandRover_town",
                        "sprites/vehicle_2f_town.png",
                        true,
                        vehicle_line
                    )
                ]
            }
        ]
    });
    std::fs::write(
        scratch.join("sprites/vehicles.json"),
        serde_json::to_vec_pretty(&vehicles).unwrap(),
    )
    .unwrap();

    if let Some((r0, r1)) = rows {
        let over = "maps/010_SandboxTown_over.png";
        let pixels: Vec<u8> = (0..WIDTH * HEIGHT)
            .map(|at| {
                let y = (at / WIDTH) as i32;
                if (r0..r1).contains(&y) { 20 } else { 0 }
            })
            .collect();
        let palette: Vec<[u8; 3]> = (0..32u8).map(|index| [index, 0, 0]).collect();
        std::fs::write(
            scratch.join(over),
            png::encode_indexed(WIDTH as u32, HEIGHT as u32, &pixels, &palette, &[0]).unwrap(),
        )
        .unwrap();
        let path = scratch.join(TOWN_JSON);
        let mut record: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        record["png_over"] = json!(over);
        std::fs::write(&path, serde_json::to_vec_pretty(&record).unwrap()).unwrap();
    }
    scratch
}

fn two_member_field(pack: &Path, lit: bool, paralyze_follower: bool) -> Session {
    use psiv_core::{CharId, GameState, RetailLocation, RetailSave, VehicleRecord};

    let data = GameData::load(pack).expect("the pack loads");
    let mut game = GameState::new();
    game.set_party([Some(CharId(0)), Some(CharId(1)), None, None, None]);
    if paralyze_follower {
        let mut stats = psiv_core::battle_member(1, VehicleRecord::default())
            .expect("vehicle template")
            .stats;
        stats.status = psiv_core::battle::status::PARALYZED;
        game.roster_mut()
            .seat(CharId(1), stats)
            .expect("seat follower");
    }
    let mut session = Session::start(data)
        .from_save(RetailSave {
            snapshot: game.snapshot(),
            location: RetailLocation {
                world_index: 0,
                map_index_2: 0x010,
                map_index: 0x010,
                char_x: 10 * 16,
                char_y: 7 * 16,
            },
        })
        .expect("two-member field boots");
    if lit {
        let shadow = words();
        for _ in 0..120 {
            if session.runtime().cram().words[..] == shadow[..] {
                return session;
            }
            session.frame(Pad::NEUTRAL);
        }
        panic!("the lit two-member field never showed its shadow");
    }
    session
}

#[test]
fn a_mounted_vehicle_replaces_party_occupants_keeps_npcs_and_renders_live_line_3() {
    use psiv_frame::field::{SpriteStrips, compose};
    use psiv_frame::map::MapPictures;

    // Negative control: a pack with no vehicle sheets refuses a mounted vehicle
    // rather than silently drawing the party on foot.
    let base_pack = psiv_testkit::sandbox_pack();
    let mut missing = field(&base_pack);
    missing.debug_mount_vehicle(1).unwrap();
    assert!(matches!(
        field_sprites(&missing),
        Err(Unsupported::Art(reason)) if reason.contains("vehicle 1")
    ));
    assert!(matches!(
        field_layer(&missing, &PackOverlay::base(&base_pack)),
        Err(Unsupported::Art(_))
    ));

    let scratch = sandbox_with_vehicles("frame-vehicle-lit", true, Some(3), Some((90, 94)));
    let pack = scratch.path();
    let overlay = PackOverlay::base(pack);
    let mut session = two_member_field(pack, true, false);
    session.debug_mount_vehicle(1).unwrap();

    let sprites = field_sprites(&session).expect("mounted vehicle places");
    let vehicle = sprite(&sprites, FieldObject::Vehicle);
    assert_eq!(
        vehicle.sheet, "LandRover_town",
        "map 16 selects its palette variant"
    );
    assert_eq!(vehicle.frame, Some(0), "idle_down is clock-free");
    assert_eq!(vehicle.rect, Rect::new(156, 88, 8, 8));
    assert!(
        sprites
            .iter()
            .all(|s| !matches!(s.object, FieldObject::Leader | FieldObject::Follower(_))),
        "party occupants are hidden while mounted"
    );
    assert_eq!(sprite(&sprites, FieldObject::Object(0)).frame, Some(0));
    assert_eq!(sprite(&sprites, FieldObject::Object(1)).frame, Some(0));

    let map = map_layer(&session, &overlay).expect("map draws");
    let layer = field_layer(&session, &overlay).expect("mounted field draws");
    layer.covered(vehicle.rect).expect("vehicle rect covered");
    let shadow = words();
    for (x, y) in pixels(vehicle.rect) {
        let expected = if (90..94).contains(&y) {
            cram_rgb(shadow[20])
        } else if x < 160 {
            cram_rgb(shadow[48 + 5])
        } else {
            map.pixel(x as usize, y as usize).expect("base pixel")
        };
        assert_eq!(
            layer.pixel(x as usize, y as usize),
            Some(expected),
            "({x}, {y})"
        );
    }

    // Negative controls on live palette lines: changing line 3 recolours the
    // vehicle, while changing line 2 leaves every vehicle pixel untouched.
    let runtime = session.runtime();
    let pictures = MapPictures::load(runtime, &overlay).unwrap();
    let strips = SpriteStrips::load(runtime, &overlay, &sprites).unwrap();
    let mut line3_changed = runtime.cram().words;
    line3_changed[48 + 5] ^= 0x0002;
    let recoloured = compose(
        &pictures,
        runtime.camera().position(),
        &line3_changed,
        true,
        &sprites,
        &strips,
    )
    .unwrap();
    assert_ne!(recoloured.pixel(156, 88), layer.pixel(156, 88));
    let mut line2_changed = runtime.cram().words;
    for word in &mut line2_changed[32..48] {
        *word ^= 0x0002;
    }
    let held = compose(
        &pictures,
        runtime.camera().position(),
        &line2_changed,
        true,
        &sprites,
        &strips,
    )
    .unwrap();
    for (x, y) in pixels(vehicle.rect) {
        assert_eq!(
            held.pixel(x as usize, y as usize),
            layer.pixel(x as usize, y as usize),
            "line 2 change must not alter vehicle pixel ({x}, {y})"
        );
    }

    // Negative control: without a CRAM line, a lit vehicle sheet is refused.
    let unlined = sandbox_with_vehicles("frame-vehicle-unlined", true, None, Some((90, 94)));
    let mut unlined_session = two_member_field(unlined.path(), true, false);
    unlined_session.debug_mount_vehicle(1).unwrap();
    assert!(matches!(
        field_layer(&unlined_session, &PackOverlay::base(unlined.path())),
        Err(Unsupported::Art(_))
    ));
}

#[test]
fn vehicle_driving_landing_freeze_and_dismount_match_shared_playback() {
    let scratch = sandbox_with_vehicles("frame-vehicle-drive", false, None, None);
    let pack = scratch.path();
    let overlay = PackOverlay::base(pack);
    let mut session = two_member_field(pack, false, true);
    assert!(
        session.runtime().member_walk_frozen(1),
        "follower starts paralyzed"
    );
    session.debug_mount_vehicle(1).unwrap();

    let mut animation = FieldAnimation::default();
    let mut scene = SceneVisuals::default();
    animation.enter_field(&session);

    // Two 8-tick steps. Release during the second one. The strip changes
    // every five moving ticks even though the follower cannot animate.
    for tick in 1..=16 {
        animation.begin_tick(&mut scene, Some(session.activity()));
        let pad = if tick <= 9 {
            Pad::new(Button::Right)
        } else {
            Pad::NEUTRAL
        };
        let frame = session.frame(pad);
        let draw = animation.observe(&session, &frame).unwrap();
        let observed = draw.field_sprites().unwrap();
        let snapshot = field_sprites(&session).unwrap();
        let veh = sprite(&observed, FieldObject::Vehicle);
        assert_eq!(veh, sprite(&snapshot, FieldObject::Vehicle), "tick {tick}");
        assert_eq!(veh.rect.x, 156 + tick * 4, "tick {tick}");
        assert_eq!(veh.rect.y, 88, "tick {tick}");
        assert!(
            observed
                .iter()
                .all(|s| !matches!(s.object, FieldObject::Leader | FieldObject::Follower(_))),
            "occupants hidden on tick {tick}"
        );
        assert!(observed.iter().any(|s| s.object == FieldObject::Object(0)));
        assert!(observed.iter().any(|s| s.object == FieldObject::Object(1)));
        let index = i32::from(matches!(tick,1..=5|11..=15));
        assert_eq!(veh.frame, Some(index), "motion tick {tick}");
        if matches!(tick, 1 | 6 | 8 | 9 | 11 | 16) {
            let map = map_layer(&session, &overlay).unwrap();
            let layer = draw.field_layer(&overlay).unwrap();
            let snapshot_layer = field_layer(&session, &overlay).unwrap();
            assert_drawn_unlit(&layer, &map, pack, veh);
            // The moving frame fills a column the idle entry leaves transparent.
            let (x, y) = ((veh.rect.x + 5) as usize, veh.rect.y as usize);
            let expected = if index == 1 {
                Some([20, 60, 200])
            } else {
                map.pixel(x, y)
            };
            assert_eq!(layer.pixel(x, y), expected, "motion tick {tick}");
            assert_eq!(snapshot_layer.pixel(x, y), expected);
        }
    }
    assert_eq!(
        session.runtime().vehicle_cell(),
        Some(psiv_core::Cell::new(14, 7))
    );

    // Press Speak to start Event_GettingOffVehicle ($10); scene frames are refused.
    animation.begin_tick(&mut scene, Some(session.activity()));
    let frame = session.frame(Pad::new(Button::Speak));
    let during = animation.observe(&session, &frame).unwrap();
    assert!(session.runtime().scene_active());
    assert!(matches!(
        during.field_sprites(),
        Err(Unsupported::Overlay(_))
    ));
    assert!(matches!(
        field_sprites(&session),
        Err(Unsupported::Overlay(_))
    ));

    // Finish dismount scene; party occupants return at (14, 7) facing Right.
    for _ in 0..20 {
        animation.begin_tick(&mut scene, Some(session.activity()));
        let frame = session.frame(Pad::NEUTRAL);
        animation.observe(&session, &frame).unwrap();
        if !session.runtime().scene_active() {
            break;
        }
    }
    assert!(!session.runtime().scene_active());
    assert!(session.runtime().vehicle_draw_state().is_none());
    let dismounted = animation.sample(&session, None).field_sprites().unwrap();
    assert!(
        dismounted.iter().all(|s| s.object != FieldObject::Vehicle),
        "vehicle hidden after dismount"
    );
    assert!(dismounted.iter().any(|s| s.object == FieldObject::Leader));
    assert!(
        dismounted
            .iter()
            .any(|s| s.object == FieldObject::Follower(1))
    );

    // Walk on foot for 9 ticks: leader animates across the held landing while
    // the paralyzed follower stays frozen on its sequence's first frame.
    let mut last_sprites = Vec::new();
    for _ in 1..=9 {
        animation.begin_tick(&mut scene, Some(session.activity()));
        let frame = session.frame(Pad::new(Button::Right));
        let draw = animation.observe(&session, &frame).unwrap();
        last_sprites = draw.field_sprites().unwrap();
    }
    assert_eq!(
        sprite(&last_sprites, FieldObject::Leader).frame,
        Some(7),
        "leader advances across held landing"
    );
    assert_eq!(
        sprite(&last_sprites, FieldObject::Follower(1)).frame,
        Some(6),
        "paralyzed follower stays frozen on frame 6"
    );
}

#[test]
fn a_single_frame_moving_vehicle_is_clock_free_even_without_history() {
    let scratch = sandbox_with_vehicles("frame-vehicle-hydrofoil", false, None, None);
    let pack = scratch.path();
    let overlay = PackOverlay::base(pack);

    let mut hydro = field(pack);
    hydro.debug_mount_vehicle(3).unwrap();
    hydro.frame(Pad::new(Button::Down));
    assert!(hydro.runtime().vehicle_draw_state().unwrap().is_moving());
    let sprites = field_sprites(&hydro).expect("moving hydrofoil places");
    let vehicle = sprite(&sprites, FieldObject::Vehicle);
    assert_eq!(vehicle.sheet, "Hydrofoil");
    assert_eq!(vehicle.frame, Some(0), "1-frame walk_down is clock-free");
    assert_eq!(vehicle.rect, Rect::new(156, 96, 8, 8));
    let map = map_layer(&hydro, &overlay).unwrap();
    let layer = field_layer(&hydro, &overlay).unwrap();
    layer
        .covered(vehicle.rect)
        .expect("hydrofoil is drawn and covered");
    assert_drawn_unlit(&layer, &map, pack, vehicle);

    // The rover has multiple mappings. Its first moving tick selects
    // mapping 1, even if the caller did not draw the starting pose.
    let mut rover = field(pack);
    rover.debug_mount_vehicle(1).unwrap();
    rover.frame(Pad::new(Button::Down));
    let sprites = field_sprites(&rover).unwrap();
    let body = sprite(&sprites, FieldObject::Vehicle);
    assert_eq!(body.frame, Some(1));
    let layer = field_layer(&rover, &overlay).unwrap();
    assert_drawn_unlit(&layer, &map, pack, body);
}

#[test]
fn the_vehicle_turns_without_restarting_and_stops_after_the_landing() {
    // The Land Rover's $047EF4 table has a two-entry, five-tick cycle.
    // Tape 29, frames 7201..7232, crosses four landings without a reset.
    // Reverse twice on clear sandbox ground to exercise changes in facing.
    let scratch = sandbox_with_vehicles("frame-vehicle-turns", false, None, None);
    let mut session = field(scratch.path());
    session.debug_mount_vehicle(1).unwrap();
    let body = |s: &Session| {
        let sprites = field_sprites(s).unwrap();
        sprite(&sprites, FieldObject::Vehicle).frame.unwrap()
    };
    assert_eq!(body(&session), 0);
    for tick in 1..=32 {
        let pad = match tick {
            1..=8 | 17..=24 => Pad::new(Button::Right),
            9..=16 | 25 => Pad::new(Button::Left),
            _ => Pad::NEUTRAL,
        };
        session.frame(pad);
        let expected = i32::from(matches!(tick,1..=5 | 11..=15 | 21..=25 | 31..=32));
        assert_eq!(body(&session), expected, "tick {tick}");
        assert_eq!(body(&session), expected, "redraw at tick {tick}");
    }
    assert_eq!(body(&session), 1, "arrival still animates after release");
    session.frame(Pad::NEUTRAL);
    assert_eq!(body(&session), 0);
    session.frame(Pad::new(Button::Right));
    assert_eq!(body(&session), 1);
}
