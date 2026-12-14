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
