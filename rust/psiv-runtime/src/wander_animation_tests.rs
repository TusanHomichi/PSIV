//! Focused runtime tests for `WanderAnimation` lifecycle: mid-step talk
//! (`Interaction_UpdateObj` and `$F3` suppression), shop counter turns,
//! pixel/scene/restore invalidation, and inactive vehicle-mode wanderers.

use psiv_core::{
    ActorRef, Cell, Direction, Input, Leash, MapError, PresentationOp, SceneEffect, SceneOp,
    StepFrames, WanderAnimation, WanderKind, WanderState,
};
use psiv_data::GameData;
use serde_json::{Value, json};

use crate::{Button, NpcDialogueOpen, Pad, Runtime};

fn sandbox_with_wanderers(label: &str) -> psiv_testkit::TempDir {
    let dir = psiv_testkit::scratch_dir(label);
    psiv_testkit::editable_copy(&psiv_testkit::sandbox_pack(), dir.path());

    let town_path = dir.join("maps/010_SandboxTown.json");
    let mut town: Value = serde_json::from_slice(&std::fs::read(&town_path).unwrap()).unwrap();
    // Slot 0: Type2 wanderer (normal dialogue entry 0).
    town["npcs"][0]["symbol"] = json!("NPCType2");
    town["npcs"][0]["object_id"] = json!(0x3C);
    town["npcs"][0]["dialogue_id"] = json!(0);
    // Slot 1: Type2 wanderer ($F3 keep_npc_facing dialogue entry 1).
    town["npcs"][1]["symbol"] = json!("NPCType2");
    town["npcs"][1]["object_id"] = json!(0x3C);
    town["npcs"][1]["dialogue_id"] = json!(1);
    std::fs::write(&town_path, serde_json::to_vec_pretty(&town).unwrap()).unwrap();

    let trees_path = dir.join("dialogue/trees.json");
    let mut trees: Value = serde_json::from_slice(&std::fs::read(&trees_path).unwrap()).unwrap();
    let segs = trees["trees"][0]["entries"][1]["segments"]
        .as_array_mut()
        .unwrap();
    segs.insert(
        0,
        json!({
            "code": "0xF3",
            "ctrl": "keep_npc_facing",
            "operands": []
        }),
    );
    std::fs::write(&trees_path, serde_json::to_vec_pretty(&trees).unwrap()).unwrap();

    dir
}

#[test]
fn mid_step_talk_runs_interaction_update_obj_and_f3_skips_it() {
    let dir = sandbox_with_wanderers("wander-talk-f3");
    let data = GameData::load(dir.path()).unwrap();
    let mut rt = Runtime::new(
        data,
        0x10,
        Cell::new(8, 6),
        Direction::Up,
        StepFrames::DEFAULT,
    )
    .unwrap();

    // Put slot 0 mid-step (progress 10, Down, mapping 2, duration 3) at (8, 5).
    rt.restore_object(
        0,
        Cell::new(8, 5),
        Direction::Right,
        WanderState {
            timer: 20,
            leash: Leash::default(),
            step: Some((Direction::Right, 10, Cell::new(7, 5))),
            animation: Some(WanderAnimation {
                index: 2,
                duration: 3,
            }),
        },
    )
    .unwrap();

    // Talk without $F3: Interaction_UpdateObj turns slot 0 toward player (Down)
    // and writes (duration=0, index=-1) -> FieldObj_Animate2 -> (index=0, duration=7).
    assert_eq!(rt.open_npc_dialogue(0), NpcDialogueOpen::Opened);
    assert_eq!(rt.map().npcs()[0].facing, Direction::Down);
    assert_eq!(rt.talk_facing(0), Some(Direction::Down));
    assert_eq!(
        rt.wander.get(0).unwrap().animation(),
        Some(WanderAnimation {
            index: 0,
            duration: 7,
        })
    );
    // Close dialogue, then step 8 field ticks while slot 0 finishes its step:
    // frames 1..=7 stay on mapping 0 (duration 6..=0), frame 8 advances to mapping 1.
    rt.close_dialogue();
    rt.set_field_suspended(false);
    for step in 1..=7 {
        rt.tick(Input::Neutral);
        assert_eq!(
            rt.wander.get(0).unwrap().mapping(),
            Some(0),
            "post-talk stepping frame {step} stays on mapping 0"
        );
    }
    rt.tick(Input::Neutral);
    assert_eq!(
        rt.wander.get(0).unwrap().animation(),
        Some(WanderAnimation {
            index: 1,
            duration: 7,
        }),
        "8th post-talk stepping frame advances to mapping 1"
    );

    // Put slot 1 mid-step (Right, mapping 3, duration 5) and talk with $F3 entry 1:
    // retail skips Interaction_UpdateObj, preserving both facing and animation.
    let before_anim = WanderAnimation {
        index: 3,
        duration: 5,
    };
    rt.restore_object(
        1,
        Cell::new(12, 6),
        Direction::Right,
        WanderState {
            timer: 20,
            leash: Leash::default(),
            step: Some((Direction::Right, 10, Cell::new(11, 6))),
            animation: Some(before_anim),
        },
    )
    .unwrap();
    assert_eq!(rt.open_npc_dialogue(1), NpcDialogueOpen::Opened);
    assert_eq!(
        rt.map().npcs()[1].facing,
        Direction::Right,
        "$F3 keeps original NPC facing"
    );
    assert_eq!(rt.talk_facing(1), None, "$F3 records no talk turn");
    assert_eq!(
        rt.wander.get(1).unwrap().animation(),
        Some(before_anim),
        "$F3 preserves mid-step FieldObj_Animate2 phase"
    );
}

#[test]
fn restore_object_rejects_out_of_range_animation_and_invalidates_moves() {
    let dir = sandbox_with_wanderers("wander-invalidation");
    let data = GameData::load(dir.path()).unwrap();
    let mut rt = Runtime::new(
        data,
        0x10,
        Cell::new(4, 4),
        Direction::Down,
        StepFrames::DEFAULT,
    )
    .unwrap();

    // Put slot 0 mid-step with a valid animation.
    let orig_cell = Cell::new(8, 5);
    let orig_anim = WanderAnimation {
        index: 2,
        duration: 5,
    };
    rt.restore_object(
        0,
        orig_cell,
        Direction::Left,
        WanderState {
            timer: 12,
            leash: Leash::default(),
            step: Some((Direction::Left, 6, Cell::new(9, 5))),
            animation: Some(orig_anim),
        },
    )
    .unwrap();

    // Out-of-range animation rejects atomically without mutating map or wanderer.
    assert!(matches!(
        rt.restore_object(
            0,
            Cell::new(5, 5),
            Direction::Up,
            WanderState {
                timer: 0,
                leash: Leash::ZERO,
                step: None,
                animation: Some(WanderAnimation {
                    index: 4,
                    duration: 0,
                }),
            },
        ),
        Err(MapError::WanderAnimationOutOfRange { npc_index: 0, .. })
    ));
    assert_eq!(rt.map().npcs()[0].cell, orig_cell);
    assert_eq!(rt.map().npcs()[0].facing, Direction::Left);
    assert_eq!(rt.wander.get(0).unwrap().animation(), Some(orig_anim));

    // `set_npc_pixel_position` clears BOTH active step and tracked animation.
    rt.set_npc_pixel_position(0, 128, 64).unwrap();
    let motion = rt
        .object_motions()
        .into_iter()
        .find(|m| m.npc_index == 0)
        .unwrap();
    assert!(!motion.stepping);
    assert_eq!(motion.offset_16ths, (0, 0));
    assert_eq!(motion.mapping, None);

    // `face_npc` (e.g. shop counter turn) clears tracked animation without
    // leaving a stale mid-walk mapping on the new facing.
    rt.restore_object(
        0,
        orig_cell,
        Direction::Left,
        WanderState {
            timer: 12,
            leash: Leash::default(),
            step: None,
            animation: Some(orig_anim),
        },
    )
    .unwrap();
    rt.face_npc(0, Direction::Down);
    assert_eq!(rt.map().npcs()[0].facing, Direction::Down);
    assert_eq!(rt.wander.get(0).unwrap().mapping(), None);

    // Scene mutations clear stale wanderer step and animation.
    let reset_mid_step = |rt: &mut Runtime| {
        rt.restore_object(
            0,
            orig_cell,
            Direction::Left,
            WanderState {
                timer: 12,
                leash: Leash::default(),
                step: Some((Direction::Left, 6, Cell::new(9, 5))),
                animation: Some(orig_anim),
            },
        )
        .unwrap();
    };
    let mut events = Vec::new();
    reset_mid_step(&mut rt);
    rt.translate_scene_effect(
        SceneEffect::Presentation {
            op: SceneOp::Presentation(PresentationOp::NpcPixelPosition {
                npc: 0,
                x: 128,
                y: 64,
            }),
        },
        &mut events,
    );
    assert!(!rt.wander.get(0).unwrap().is_stepping());
    assert_eq!(rt.wander.get(0).unwrap().mapping(), None);

    reset_mid_step(&mut rt);
    rt.translate_scene_effect(
        SceneEffect::ActorFaced {
            actor: ActorRef::Npc(0),
            facing: Direction::Up,
        },
        &mut events,
    );
    assert_eq!(rt.wander.get(0).unwrap().mapping(), None);

    reset_mid_step(&mut rt);
    rt.translate_scene_effect(
        SceneEffect::ActorPlaced {
            actor: ActorRef::Npc(0),
            at: Cell::new(6, 5),
        },
        &mut events,
    );
    assert!(!rt.wander.get(0).unwrap().is_stepping());
    assert_eq!(rt.wander.get(0).unwrap().mapping(), None);

    reset_mid_step(&mut rt);
    rt.translate_scene_effect(
        SceneEffect::NpcDespawned {
            npc_index: 0,
            count: 1,
        },
        &mut events,
    );
    rt.translate_scene_effect(
        SceneEffect::NpcRestored {
            npc_index: 0,
            facing: Direction::Down,
        },
        &mut events,
    );
    assert!(!rt.wander.get(0).unwrap().is_stepping());
    assert_eq!(rt.wander.get(0).unwrap().mapping(), None);

    // `ObjectSpawned` replaces the slot and removes the stale wanderer.
    rt.translate_scene_effect(
        SceneEffect::ObjectSpawned {
            slot: 0,
            routine: 0x38,
            cell: Cell::new(6, 6),
            solid: true,
        },
        &mut events,
    );
    assert!(rt.wander.get(0).is_none());
}

#[test]
fn inactive_offscreen_animators_do_not_tick_in_vehicle_mode() {
    let dir = sandbox_with_wanderers("wander-vehicle-inactive");
    let data = GameData::load(dir.path()).unwrap();
    let mut rt = Runtime::new(
        data,
        0x10,
        Cell::new(4, 4),
        Direction::Down,
        StepFrames::DEFAULT,
    )
    .unwrap();
    rt.wander.install(0, WanderKind::Butterfly);
    rt.wander.install(1, WanderKind::MuskCat);
    rt.map.set_npc_active(0, false).unwrap();
    rt.map.set_npc_active(1, true).unwrap();
    let inactive_before = rt.wander.get(0).unwrap().animation();
    let active_before = rt.wander.get(1).unwrap().animation();

    rt.vehicle = Some(
        psiv_core::VehicleState::new(&rt.map, 1, Cell::new(4, 4), Direction::Down)
            .expect("land rover state"),
    );
    rt.tick_vehicle(Input::Neutral);

    assert_eq!(
        rt.wander.get(0).unwrap().animation(),
        inactive_before,
        "inactive Butterfly must stay frozen in vehicle mode"
    );
    assert_ne!(
        rt.wander.get(1).unwrap().animation(),
        active_before,
        "active MuskCat still animates in vehicle mode"
    );
}

#[test]
fn camp_fixture_leaves_no_field_suspended_leak_across_title_or_neutral_ticks() {
    let Some(pack) = psiv_testkit::runtime_pack("manifest.json") else {
        return;
    };
    let data = GameData::load(&pack).unwrap();
    let mut fixture = crate::camp_fixture(data, StepFrames::DEFAULT).unwrap();
    // Neutral tick on the field clears any initial suspension without needing
    // to open and close camp.
    fixture.frame(Pad::NEUTRAL);
    assert!(!fixture.runtime().field_suspended());
    // Opening and closing camp leaves field unsuspended; entering title does too.
    assert!(fixture.open_camp_menu());
    fixture.frame(Pad::NEUTRAL);
    assert!(fixture.runtime().field_suspended());
    fixture.frame(Pad::new(Button::Cancel));
    fixture.frame(Pad::NEUTRAL);
    assert!(fixture.camp_view().is_none());
    assert!(!fixture.runtime().field_suspended());
    let _ = fixture.start_title();
    assert!(!fixture.runtime().field_suspended());
}

#[test]
fn mouse_motion_belongs_to_the_placed_object_and_not_its_slot() {
    let dir = psiv_testkit::scratch_dir("mouse-replacement");
    psiv_testkit::editable_copy(&psiv_testkit::sandbox_pack(), dir.path());
    let path = dir.join("maps/010_SandboxTown.json");
    let mut town: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    town["npcs"][0]["symbol"] = json!("Mouse");
    town["npcs"][0]["object_id"] = json!(0x16c);
    town["npcs"][0]["interactable"] = json!(false);
    town["npcs"].as_array_mut().unwrap().truncate(1);
    std::fs::write(&path, serde_json::to_vec(&town).unwrap()).unwrap();
    let data = GameData::load(dir.path()).unwrap();
    let runtime = || {
        Runtime::new(
            data.clone(),
            0x10,
            Cell::new(8, 6),
            Direction::Up,
            StepFrames::DEFAULT,
        )
        .unwrap()
    };
    let moving = || {
        let mut rt = runtime();
        rt.update_visibility();
        assert!(!rt.object_offscreen(0));
        rt.frames = 1;
        rt.tick_field_objects();
        let m = rt.object_motions()[0];
        assert!(m.stepping && m.mapping.is_some());
        rt
    };
    let mut rt = moving();
    let before = rt.object_motions()[0];
    rt.face_npc(0, Direction::Up);
    let turned = rt.object_motions()[0];
    assert!(turned.stepping && turned.mapping.is_none());
    assert_eq!(before.offset_16ths, turned.offset_16ths);
    rt.restore_object(
        0,
        Cell::new(6, 6),
        Direction::Left,
        WanderState {
            timer: 0,
            leash: Leash::default(),
            step: None,
            animation: None,
        },
    )
    .unwrap();
    let after = rt.object_motions()[0];
    assert!(!after.stepping && after.mapping.is_none());
    assert_eq!(after.offset_16ths, (0, 0));
    assert_eq!(after.cell, Cell::new(6, 6));

    let mut rt = moving();
    let mut events = Vec::new();
    rt.translate_scene_effect(
        SceneEffect::NpcDespawned {
            npc_index: 0,
            count: 1,
        },
        &mut events,
    );
    assert!(rt.object_motions().is_empty());
    rt.translate_scene_effect(
        SceneEffect::NpcRestored {
            npc_index: 0,
            facing: Direction::Down,
        },
        &mut events,
    );
    let after = rt.object_motions()[0];
    assert!(!after.stepping && after.mapping.is_none());

    let mut rt = moving();
    let spawn = |cell| SceneEffect::ObjectSpawned {
        slot: 0,
        routine: 0x38,
        cell,
        solid: true,
    };
    events.clear();
    let previous = rt.object_motions();
    rt.translate_scene_effect(spawn(Cell::new(u16::MAX, u16::MAX)), &mut events);
    assert!(matches!(
        events.as_slice(),
        [crate::RuntimeEvent::MapRefreshFailed { .. }]
    ));
    assert_eq!(rt.object_motions(), previous);
    rt.translate_scene_effect(spawn(Cell::new(6, 6)), &mut events);
    assert!(rt.object_motions().is_empty());
    assert!(rt.bespoke.get(0).is_none());
}

/// Regression for `FieldRoutine_Controls` (`ps4.asm:116768-116773`): when a
/// landing trigger starts a scene on an ordinary step, the frame ends before
/// `Field_UpdateObjects` so an expiring idle wander countdown neither advances
/// nor draws an extra RNG roll, while the camera still reflects the landed step.
#[test]
fn landing_scene_start_skips_wander_tick_and_extra_rng_draw() {
    let dir = sandbox_with_wanderers("wander-landing-scene-skip");
    let town_path = dir.join("maps/010_SandboxTown.json");
    let mut town: Value = serde_json::from_slice(&std::fs::read(&town_path).unwrap()).unwrap();
    town["custom_triggers"] = json!([{
        "id": 10,
        "rect": {"x": 8, "y": 7, "width": 1, "height": 1},
        "event_index": 900,
        "once": true
    }]);
    std::fs::write(&town_path, serde_json::to_vec_pretty(&town).unwrap()).unwrap();

    let prog = psiv_data::parse_scene_script("scene 900\ntarget_map 16\nend\n").unwrap();

    let run_landing = |with_trigger_scene: bool| -> (Runtime, psiv_core::battle::Lcg41) {
        let data = GameData::load(dir.path()).unwrap();
        let mut rt = Runtime::new(
            data,
            0x10,
            Cell::new(8, 6),
            Direction::Down,
            StepFrames::DEFAULT,
        )
        .unwrap();
        if with_trigger_scene {
            rt.register_data_scene(&prog).unwrap();
        }
        // Walk the first 7 of 8 frames toward (8, 7).
        for _ in 0..7 {
            rt.tick(Input::Direction(Direction::Down));
        }
        assert_eq!(rt.state().cell(), Cell::new(8, 6));
        assert!(!rt.scene_active());
        // Arm wanderer 0 with timer == 0 (`subq.w #1` -> -1) so any
        // `Field_UpdateObjects` call on the landing frame expires the countdown
        // and draws an RNG roll.
        rt.restore_object(
            0,
            Cell::new(6, 6),
            Direction::Down,
            WanderState {
                timer: 0,
                leash: Leash::default(),
                step: None,
                animation: None,
            },
        )
        .unwrap();
        let mut expected_rng = rt.rng.clone();
        expected_rng.step(); // VInt
        expected_rng.step(); // GameMode_Field
        rt.tick(Input::Direction(Direction::Down));
        (rt, expected_rng)
    };

    // With the scene registered, landing on (8, 7) starts the scene and skips
    // `Field_UpdateObjects`: timer stays 0 and RNG takes no wander draw.
    let (rt_scene, expected_rng) = run_landing(true);
    assert!(rt_scene.scene_active());
    assert_eq!(rt_scene.state().cell(), Cell::new(8, 7));
    assert_eq!(
        rt_scene.wander.get(0).unwrap().timer(),
        0,
        "landing scene start must skip wander timer tick"
    );
    assert_eq!(
        rt_scene.rng, expected_rng,
        "landing scene start must not consume an expiring wanderer's RNG draw"
    );
    let landed_driver = crate::geometry::driver_of(rt_scene.party.leader());
    assert_eq!(
        rt_scene.camera().driver_position(),
        (landed_driver.x, landed_driver.y),
        "camera driver must still match the landed step before scene entry"
    );

    // Control: without the scene starting, the exact same expiring countdown
    // runs `Field_UpdateObjects`, resets the timer, and consumes the RNG draw.
    let (rt_plain, expected_plain_rng) = run_landing(false);
    assert!(!rt_plain.scene_active());
    assert_ne!(
        rt_plain.rng, expected_plain_rng,
        "control landing without a scene must consume the expiring wander draw"
    );
}
