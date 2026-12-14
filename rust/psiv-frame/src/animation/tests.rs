use super::*;
use crate::sprites::sprite_sequences;
use psiv_core::{Cell, Direction, StepFrames};

#[test]
fn presentation_ticks_and_field_routines_have_distinct_gates() {
    let mut scene = SceneVisuals::default();
    let mut animation = FieldAnimation::default();
    scene.object_animation(0, 0, 0, 20);
    for mode in [
        Activity::Title,
        Activity::Battle,
        Activity::Camp,
        Activity::Destination,
        Activity::GameOver,
        Activity::WorldMap,
        Activity::Shop,
    ] {
        animation.begin_tick(&mut scene, Some(mode));
        assert_eq!(scene.temporary_draws()[&0].elapsed, 0);
    }
    assert_eq!(animation.tick(), 7);
    for mode in [
        Some(Activity::Field),
        Some(Activity::Dialogue),
        Some(Activity::Scene),
        None,
    ] {
        animation.begin_tick(&mut scene, mode);
    }
    assert_eq!(animation.tick(), 11);
    assert_eq!(scene.temporary_draws()[&0].elapsed, 4);
}

#[test]
fn followers_share_the_walk_flag_but_keep_their_own_facing_phase_and_freeze() {
    let mut leader = Playback::default();
    let mut follower = Playback::default();
    let frames = StepFrames::default();
    let member = MemberView {
        cell: Cell::new(4, 6),
        facing: Direction::Left,
        render_offset_16ths: (-2, 0),
        is_stepping: false,
    };
    let sequences = sprite_sequences([
        ("walk_left".into(), vec![(3, 2), (4, 2)]),
        ("walk_up".into(), vec![(5, 2), (6, 2)]),
        ("idle_right".into(), vec![(7, 2)]),
    ]);
    for tick in 9..=12 {
        leader.member(
            tick,
            true,
            MemberView {
                facing: Direction::Up,
                ..member
            },
            None,
            frames,
            false,
        );
        follower.member(tick, true, member, None, frames, tick <= 11);
    }
    assert_eq!(leader.frame(&sequences), 6);
    assert_eq!(follower.frame(&sequences), 3);
    assert_eq!(follower.age, 1, "the last frozen tick was age zero");
    assert_eq!(follower.anchor, (62, 80));
    follower.member(13, true, member, None, frames, false);
    assert_eq!(follower.frame(&sequences), 4);
    let mut actor = ScriptedActor::new(ActorRef::PartyMember(1), Cell::new(3, 4), Direction::Right);
    follower.member(14, true, member, Some(&actor), frames, false);
    assert_eq!(follower.frame(&sequences), 7);
    assert_eq!(follower.anchor, (48, 48));
    actor.target = Some(Cell::new(3, 3));
    actor.facing = Direction::Up;
    follower.member(15, false, member, Some(&actor), frames, false);
    assert_eq!(follower.frame(&sequences), 5);
    assert_eq!(follower.age, 0);
}

#[test]
fn ordinary_npcs_use_absolute_ticks_but_direct_mappings_and_receipts_override_them() {
    let sequences = sprite_sequences([
        ("idle_down".into(), vec![(1, 2), (2, 2)]),
        ("walk_down".into(), vec![(3, 4), (4, 4), (3, 4), (5, 4)]),
        ("walk_facing_0x0B".into(), vec![(8, 3), (9, 3)]),
    ]);
    let mut npc = NpcPlayback {
        object: MapObject {
            index: 0,
            sheet: "test".into(),
            idle: "idle_down".into(),
            anchor: (0, 0),
        },
        turned: None,
        pose: Pose::Idle,
        anchor: (0, 0),
        tick: 6,
    };
    assert_eq!(npc.try_frame(&sequences, None), Some(2));
    npc.pose = Pose::Motion {
        sequence: "walk_down",
        mapping_sequence: "walk_down",
        mapping: None,
    };
    assert_eq!(npc.try_frame(&sequences, None), Some(4));
    assert_eq!(npc.try_frame(&sequences, Some(1)), Some(1));
    npc.pose = Pose::Motion {
        sequence: "walk_down",
        mapping_sequence: "walk_down",
        mapping: Some(3),
    };
    assert_eq!(npc.try_frame(&sequences, None), Some(5));
    npc.tick = 100;
    assert_eq!(
        npc.try_frame(&sequences, None),
        Some(5),
        "tracked FieldObj_Animate2 mapping does not drift with presentation ticks"
    );
    assert_eq!(
        npc.try_frame(&sequences, Some(1)),
        Some(1),
        "explicit debug receipt overrides motion mapping when opted in"
    );
    // Out-of-range tracked mapping fails closed in `try_frame` (matching `psiv-frame::field`).
    npc.pose = Pose::Motion {
        sequence: "walk_down",
        mapping_sequence: "walk_down",
        mapping: Some(9),
    };
    assert_eq!(npc.try_frame(&sequences, None), None);
    npc.pose = Pose::Cast(Some((11, 1)));
    assert_eq!(npc.try_frame(&sequences, Some(1)), Some(9));
    npc.pose = Pose::Beam(BeamPose {
        visible: false,
        mapping: 0,
    });
    assert_eq!(npc.try_frame(&sequences, Some(1)), Some(3));
    assert!(!npc.visible());
}

#[test]
fn temporary_sequences_use_owned_age_only_for_authored_playback() {
    let mut scene = SceneVisuals::default();
    let mut animation = FieldAnimation::default();
    scene.spawn_cast_object(0, 0, 0);
    animation.begin_tick(&mut scene, Some(Activity::Camp));
    let sequences = sprite_sequences([
        ("play".into(), vec![(1, 1), (2, 1)]),
        ("idle_up".into(), vec![(3, 1), (4, 1)]),
        ("walk_left".into(), vec![(5, 1), (6, 1)]),
        ("walk_facing_0x0B".into(), vec![(7, 1), (8, 1)]),
    ]);
    let actor = ScriptedActor::new(ActorRef::Npc(0), Cell::new(2, 2), Direction::Up);
    let frame = |object: &TemporaryObject, actor: Option<&ScriptedActor>| {
        animation.temporary_frame(object, actor, &sequences, Some("play"), false)
    };
    assert_eq!(frame(&scene.temporary_draws()[&0], None), 1);
    assert_eq!(frame(&scene.temporary_draws()[&0], Some(&actor)), 4);
    scene.object_destination(0, 4, 4);
    scene.walk_object(0, 0, 4, false);
    let mut object = scene.temporary_draws()[&0];
    object.walk_dir = Some(Direction::Left);
    assert_eq!(frame(&object, Some(&actor)), 6);
    object.facing_word = Some(11);
    assert_eq!(frame(&object, Some(&actor)), 8);
    object.facing_word = Some(12);
    assert_eq!(frame(&object, Some(&actor)), 6);
}

#[test]
fn a_zero_return_keeps_the_last_cast_position_until_the_next_rebuild() {
    use crate::field::FieldObject;
    let data = psiv_data::GameData::load(&psiv_testkit::sandbox_pack()).unwrap();
    let session = Session::start(data).field().unwrap();
    let runtime = session.runtime();
    let mut animation = FieldAnimation::default();
    animation.enter_field(&session);
    let reload = RuntimeEvent::ScenePresentation {
        op: SceneOp::Presentation(PresentationOp::FieldReload { setup: 1, fade: 0 }),
        panel_dialogue_mode: false,
    };
    assert!(animation.event(runtime, &reload));
    let slot = 1;
    let npc = animation.npcs.get_mut(&slot).unwrap();
    let original = npc.object.anchor;
    let target = Cell::new(4, 6);
    let actor = ScriptedActor::new(ActorRef::Npc(slot), target, Direction::Left);
    npc.cast(&actor, runtime.step_frames());
    let anchor = npc.moved_to().unwrap();
    assert_eq!(anchor, (64, 80));
    assert_ne!(original, anchor);
    assert!(!animation.event(runtime, &RuntimeEvent::SceneEnded));
    let position = |animation: &mut FieldAnimation| {
        let sprites = animation.sample(&session, None).field_sprites().unwrap();
        let sprite = sprites
            .iter()
            .find(|sprite| sprite.object == FieldObject::Object(slot))
            .unwrap();
        let sheet = runtime.data().sheet(&sprite.sheet).unwrap();
        let camera = runtime.camera().position();
        (
            sprite.rect.x + sheet.origin_x + camera.0,
            sprite.rect.y + sheet.origin_y + camera.1,
        )
    };
    assert_eq!(position(&mut animation), anchor);
    assert_eq!(
        animation.npc(slot).unwrap().moved_to(),
        None,
        "no new node move"
    );
    assert_eq!(position(&mut animation), anchor);
    assert!(animation.event(runtime, &RuntimeEvent::MapRefreshed));
    assert_eq!(position(&mut animation), original);
}

#[test]
fn battle_defeat_frame_starts_the_game_over_fade_without_yielding_a_field() {
    let data = psiv_data::GameData::load(&psiv_testkit::sandbox_pack()).unwrap();
    let session = Session::start(data).field().unwrap();
    let mut animation = FieldAnimation::default();
    animation.enter_field(&session);
    animation.display.clear();
    let defeat = psiv_runtime::Frame {
        mode: FrameMode::Battle,
        game_over: Some(psiv_runtime::GameOverFrame {
            frames: 0,
            title_restored: false,
        }),
        ..psiv_runtime::Frame::default()
    };
    assert!(animation.observe(&session, &defeat).is_none());
    assert_eq!(
        animation.display.transition().map(|cover| cover.kind()),
        Some(crate::transitions::TransitionKind::SceneFadeOut)
    );
}

#[test]
fn debug_camp_receipt_pin_matches_only_the_suspended_tape_22_wanderer() {
    let pin = DebugCampReceiptPin::tape_22();
    assert_eq!(
        pin.frame(0x13, true, true, 0, DebugCampReceiptPin::SHEET),
        Some(1)
    );
    assert_eq!(
        pin.frame(0x13, false, true, 0, DebugCampReceiptPin::SHEET),
        None
    );
    assert_eq!(
        pin.frame(0x13, true, false, 0, DebugCampReceiptPin::SHEET),
        None
    );
    assert_eq!(
        pin.frame(0x14, true, true, 0, DebugCampReceiptPin::SHEET),
        None
    );
    assert_eq!(
        pin.frame(0x13, true, true, 1, DebugCampReceiptPin::SHEET),
        None
    );
    assert_eq!(pin.frame(0x13, true, true, 0, "OtherSheet"), None);
}

#[test]
fn animation_tracks_temporary_object_ops_reloads_and_resets_with_scene_visuals() {
    let data = psiv_data::GameData::load(&psiv_testkit::sandbox_pack()).unwrap();
    let session = Session::start(data).field().unwrap();
    let runtime = session.runtime();
    let mut animation = FieldAnimation::default();
    let mut scene = SceneVisuals::default();
    animation.enter_field(&session);
    assert!(!animation.scene_objects_unobserved);
    assert_eq!(animation.scene_creations_seen, 0);
    assert_eq!(animation.temporary_ops_seen, 0);
    assert_eq!(animation.scene_resets_seen, 0);

    let present = |op| RuntimeEvent::ScenePresentation {
        op,
        panel_dialogue_mode: false,
    };
    for event in [
        present(SceneOp::CreateFieldObject {
            slot: 2,
            object_id: 0x35C,
            art_tile: 0x3BA,
            x: 48,
            y: 64,
        }),
        present(SceneOp::Presentation(PresentationOp::WalkObject {
            slot: 2,
            x: 64,
            y: 64,
            y_first: false,
        })),
        present(SceneOp::Object(ObjectOp::Spawn {
            slot: 10,
            routine: 0,
            art_tile: 0,
            x: 32,
            y: 32,
            solid: true,
        })),
        RuntimeEvent::NpcsDespawned { first: 2, count: 1 },
        RuntimeEvent::SceneEnded,
    ] {
        let rebuild = animation.event(runtime, &event);
        scene.observe_event(&event, rebuild);
    }
    assert_eq!(animation.scene_creations_seen, 2);
    assert_eq!(animation.scene_creations_seen, scene.scene_creations_seen());
    assert_eq!(animation.temporary_ops_seen, 4);
    assert_eq!(animation.temporary_ops_seen, scene.temporary_ops_seen());
    assert_eq!(animation.scene_resets_seen, 1);
    assert_eq!(animation.scene_resets_seen, scene.resets_seen());
    assert!(scene.temporary_draws().is_empty());

    // FieldReload clears prior creation/op counts and counts one reset; following SceneEnded is a no-op.
    let reload = present(SceneOp::Presentation(PresentationOp::FieldReload {
        setup: 1,
        fade: 0,
    }));
    let rebuild = animation.event(runtime, &reload);
    assert!(rebuild);
    scene.observe_event(&reload, rebuild);
    assert!(animation.field_reloaded_since_creation);
    assert_eq!(animation.scene_creations_seen, 0);
    assert_eq!(animation.temporary_ops_seen, 0);
    assert_eq!(animation.scene_resets_seen, 1);
    assert_eq!(scene.scene_creations_seen(), 0);
    assert_eq!(scene.temporary_ops_seen(), 0);
    assert_eq!(scene.resets_seen(), 1);

    let rebuild = animation.event(runtime, &RuntimeEvent::SceneEnded);
    assert!(!rebuild);
    scene.observe_event(&RuntimeEvent::SceneEnded, rebuild);
    assert_eq!(animation.scene_resets_seen, 1);
    assert_eq!(scene.resets_seen(), 1);
}
