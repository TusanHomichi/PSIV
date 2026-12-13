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
        ("walk_down".into(), vec![(3, 4), (4, 4)]),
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
        moved_to: None,
        tick: 6,
    };
    assert_eq!(npc.frame(&sequences, None), 2);
    npc.pose = Pose::Motion("walk_down");
    assert_eq!(npc.frame(&sequences, None), 4);
    assert_eq!(npc.frame(&sequences, Some(1)), 1);
    npc.pose = Pose::Cast(Some((11, 1)));
    assert_eq!(npc.frame(&sequences, Some(1)), 9);
    npc.pose = Pose::Beam {
        visible: false,
        mapping: 0,
    };
    assert_eq!(npc.frame(&sequences, Some(1)), 3);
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
