use std::collections::BTreeSet;
use std::rc::Rc;

use psiv_core::{
    ActorRef, Camera, CameraBounds, CameraEdges, Cell, Direction, ObjectOp, PresentationOp,
    SceneOp, ScriptedActor, StepFrames,
};
use psiv_runtime::{Activity, RuntimeEvent};

use super::{
    ACTOR_Z_INDEX, MOVING_PLATFORM_OBJECT_ID, MOVING_PLATFORM_Z_INDEX, TemporaryAbsence,
    TemporaryContext, TemporaryDecision, TemporaryDraw, TemporaryLayer, TemporaryPlayback,
    decide_temporary_object, place_temporary_objects, plan_temporary_objects,
    resolve_temporary_frame, temporary_anchor, temporary_frame, temporary_history_refusal,
    temporary_node_visible,
};
use crate::animation::FieldAnimation;
use crate::field::FieldObject;
use crate::field::actors::{TemporarySheetSpec, TemporarySheets};
use crate::frame::Rect;
use crate::scene::SceneVisuals;
use crate::software::Unsupported;
use crate::sprites::sprite_sequences;

fn sheet(
    object_id: u16,
    art_tile: u16,
    playback_sequence: Option<&str>,
    playback_once: bool,
    load_art: Option<(u32, u16)>,
) -> TemporarySheetSpec {
    TemporarySheetSpec {
        object_id,
        art_tile,
        png: "temporary.png".to_owned(),
        frame_width: 16,
        frame_height: 24,
        origin_x: 8,
        origin_y: 24,
        sequences: sprite_sequences([
            ("idle_down".to_owned(), vec![(0, 2), (1, 2)]),
            ("idle_left".to_owned(), vec![(2, 2), (3, 2)]),
            ("walk_left".to_owned(), vec![(4, 2), (5, 2)]),
            ("idle_up".to_owned(), vec![(6, 2), (7, 2)]),
            ("walk_up".to_owned(), vec![(8, 2), (9, 2)]),
            ("walk_facing_0x10".to_owned(), vec![(10, 2), (11, 2)]),
            ("play".to_owned(), vec![(12, 2), (13, 2), (14, 2)]),
        ]),
        playback_sequence: playback_sequence.map(str::to_owned),
        playback_once,
        load_art,
        cram_line: Some(3),
    }
}

#[test]
fn temporary_anchor_prefers_destination_then_cast_actor_then_map_base() {
    let mut visuals = SceneVisuals::default();
    visuals.spawn_cast_object(2, 0x368, 0x342);
    let spawned = &visuals.temporary_draws()[&2];
    let actor = ScriptedActor::new(ActorRef::Npc(2), Cell::new(5, 7), Direction::Up);
    let step_frames = StepFrames::default();

    // No destination, no actor, no map base -> absent.
    assert_eq!(temporary_anchor(spawned, None, step_frames, None), None);
    // Map base used when destination and cast actor are absent.
    assert_eq!(
        temporary_anchor(spawned, None, step_frames, Some((96, 112))),
        Some((96, 112))
    );
    // Cast actor overrides map base (cell (5, 7) -> (80, 96) with standing-cell shift).
    assert_eq!(
        temporary_anchor(spawned, Some(&actor), step_frames, Some((96, 112))),
        Some((80, 96))
    );
    // Explicit destination overrides both cast actor and map base.
    visuals.object_destination(2, 120, 144);
    assert_eq!(
        temporary_anchor(
            &visuals.temporary_draws()[&2],
            Some(&actor),
            step_frames,
            Some((96, 112)),
        ),
        Some((120, 144))
    );
}

#[test]
fn temporary_layer_places_moving_platforms_below_actors_and_resets_otherwise() {
    assert_eq!(
        TemporaryLayer::for_object(MOVING_PLATFORM_OBJECT_ID),
        TemporaryLayer::BelowActors
    );
    assert_eq!(
        TemporaryLayer::BelowActors.z_index(),
        MOVING_PLATFORM_Z_INDEX
    );
    assert_eq!(MOVING_PLATFORM_Z_INDEX, 4);
    assert_eq!(TemporaryLayer::for_object(0x35C), TemporaryLayer::Actors);
    assert_eq!(TemporaryLayer::Actors.z_index(), ACTOR_Z_INDEX);
    assert_eq!(ACTOR_Z_INDEX, 5);
}

#[test]
fn temporary_playback_precedence_play_once_and_missing_playback_detection() {
    let mut visuals = SceneVisuals::default();
    let mut animation = FieldAnimation::default();
    visuals.spawn_cast_object(1, 0x35C, 0x3BA);
    // Two field ticks -> tick = 2, elapsed = 2; two camp ticks -> tick = 4, elapsed = 2.
    animation.begin_tick(&mut visuals, Some(Activity::Field));
    animation.begin_tick(&mut visuals, Some(Activity::Field));
    animation.begin_tick(&mut visuals, Some(Activity::Camp));
    animation.begin_tick(&mut visuals, Some(Activity::Camp));
    assert_eq!(animation.tick(), 4);
    assert_eq!(visuals.temporary_draws()[&1].elapsed, 2);

    let spec = sheet(0x35C, 0x3BA, Some("play"), true, None);
    let mut actor = ScriptedActor::new(ActorRef::Npc(1), Cell::new(3, 3), Direction::Up);

    // 1. Authored playback uses activity-gated elapsed (2 -> frame 13), not tick (4).
    assert_eq!(
        resolve_temporary_frame(
            &visuals.temporary_draws()[&1],
            None,
            &spec.sequences,
            spec.playback_sequence.as_deref(),
            spec.playback_once,
            animation.tick(),
        ),
        TemporaryPlayback {
            frame: 13,
            missing_playback_sequence: None,
        }
    );

    // 2. Play-once holds the final frame past total duration.
    for _ in 0..8 {
        animation.begin_tick(&mut visuals, Some(Activity::Field));
    }
    assert_eq!(
        temporary_frame(
            &visuals.temporary_draws()[&1],
            None,
            &spec.sequences,
            Some("play"),
            true,
            animation.tick(),
        ),
        14
    );

    // 3. Cast actor overrides authored playback only while destination is None.
    actor.target = Some(Cell::new(3, 2));
    assert_eq!(
        temporary_frame(
            &visuals.temporary_draws()[&1],
            Some(&actor),
            &spec.sequences,
            Some("play"),
            false,
            animation.tick(),
        ),
        8
    );

    // 4. Setting destination disables cast-actor sequence; walk_dir takes over.
    visuals.object_destination(1, 32, 32);
    visuals.walk_object(1, 20, 32, false);
    animation.begin_tick(&mut visuals, Some(Activity::Field));
    assert_eq!(
        temporary_frame(
            &visuals.temporary_draws()[&1],
            Some(&actor),
            &spec.sequences,
            Some("play"),
            false,
            animation.tick(),
        ),
        4
    );

    // 5. Explicit facing_word overrides walk_dir when present in sequences.
    visuals.set_object_facing_word(1, 0x10);
    assert_eq!(
        temporary_frame(
            &visuals.temporary_draws()[&1],
            Some(&actor),
            &spec.sequences,
            Some("play"),
            false,
            animation.tick(),
        ),
        10
    );
    // Unrecognized facing_word falls through to walk_dir.
    visuals.set_object_facing_word(1, 0x14);
    assert_eq!(
        temporary_frame(
            &visuals.temporary_draws()[&1],
            Some(&actor),
            &spec.sequences,
            Some("play"),
            false,
            animation.tick(),
        ),
        4
    );

    // 6. Missing authored playback sequence reports frame 0 (Godot) AND flags missing sequence (software).
    let mut clean = SceneVisuals::default();
    clean.create_field_object(4, 0x35C, 0x3BA, 16, 16);
    assert_eq!(
        resolve_temporary_frame(
            &clean.temporary_draws()[&4],
            None,
            &spec.sequences,
            Some("missing_seq"),
            true,
            0,
        ),
        TemporaryPlayback {
            frame: 0,
            missing_playback_sequence: Some("missing_seq".to_owned()),
        }
    );

    // 7. No playback sequence falls back to idle_down at presentation tick.
    assert_eq!(
        resolve_temporary_frame(
            &clean.temporary_draws()[&4],
            None,
            &spec.sequences,
            None,
            false,
            2,
        ),
        TemporaryPlayback {
            frame: 1,
            missing_playback_sequence: None,
        }
    );
}

#[test]
fn decide_temporary_object_covers_draw_fallback_and_every_absence_reason() {
    let mut visuals = SceneVisuals::default();
    let mut animation = FieldAnimation::default();
    animation.begin_tick(&mut visuals, Some(Activity::Field));
    fn ctx<'a>(
        visuals: &'a SceneVisuals,
        animation: &'a FieldAnimation,
        sprites_visible: bool,
    ) -> TemporaryContext<'a> {
        TemporaryContext {
            visuals,
            animation,
            step_frames: StepFrames::default(),
            sprites_visible,
        }
    }

    // Active platform with LoadArt prerequisite: refused as ArtNotLoaded until loaded, then draws on BelowActors.
    let platform = sheet(
        MOVING_PLATFORM_OBJECT_ID,
        0,
        None,
        false,
        Some((0x150000, 0x300)),
    );
    visuals.create_field_object(3, MOVING_PLATFORM_OBJECT_ID, 0, 80, 96);
    assert_eq!(
        decide_temporary_object(
            &ctx(&visuals, &animation, true),
            3,
            &visuals.temporary_draws()[&3],
            None,
            Some(&platform),
        ),
        TemporaryDecision::Absent {
            slot: 3,
            object_id: MOVING_PLATFORM_OBJECT_ID,
            art_tile: 0,
            reason: TemporaryAbsence::ArtNotLoaded {
                rom_addr: 0x150000,
                tile: 0x300,
            },
        }
    );

    visuals.load_art(0x150000, 0x300);
    assert_eq!(
        decide_temporary_object(
            &ctx(&visuals, &animation, true),
            3,
            &visuals.temporary_draws()[&3],
            None,
            Some(&platform),
        ),
        TemporaryDecision::Draw(TemporaryDraw {
            slot: 3,
            object_id: MOVING_PLATFORM_OBJECT_ID,
            art_tile: 0,
            frame: 0,
            missing_playback_sequence: None,
            anchor: (80, 96),
            layer: TemporaryLayer::BelowActors,
            visible: true,
        })
    );
    // Visibility flag propagates to Draw.
    assert_eq!(
        decide_temporary_object(
            &ctx(&visuals, &animation, false),
            3,
            &visuals.temporary_draws()[&3],
            None,
            Some(&platform),
        ),
        TemporaryDecision::Draw(TemporaryDraw {
            slot: 3,
            object_id: MOVING_PLATFORM_OBJECT_ID,
            art_tile: 0,
            frame: 0,
            missing_playback_sequence: None,
            anchor: (80, 96),
            layer: TemporaryLayer::BelowActors,
            visible: false,
        })
    );

    // Expired non-persistent ObjectAnimation is Absent(Expired) even if LoadArt is unloaded.
    let anim_sheet = sheet(0x214, 0x179, None, false, Some((0x1D628C, 0x179)));
    visuals.object_animation(4, 0x214, 0x179, 0);
    assert_eq!(
        decide_temporary_object(
            &ctx(&visuals, &animation, true),
            4,
            &visuals.temporary_draws()[&4],
            Some((16, 16)),
            Some(&anim_sheet),
        ),
        TemporaryDecision::Absent {
            slot: 4,
            object_id: 0x214,
            art_tile: 0x179,
            reason: TemporaryAbsence::Expired,
        }
    );

    // Spawned object with no destination, no cast actor, and no map base is Absent(NoPosition).
    let spawned_sheet = sheet(0x368, 0x342, None, false, None);
    visuals.spawn_cast_object(5, 0x368, 0x342);
    assert_eq!(
        decide_temporary_object(
            &ctx(&visuals, &animation, true),
            5,
            &visuals.temporary_draws()[&5],
            None,
            Some(&spawned_sheet),
        ),
        TemporaryDecision::Absent {
            slot: 5,
            object_id: 0x368,
            art_tile: 0x342,
            reason: TemporaryAbsence::NoPosition,
        }
    );

    // Missing sheet with map NPC base falls back to map NPC; without map base is MissingSheet (active) or Expired (0 frames).
    visuals.create_field_object(6, 0x999, 0x111, 40, 48);
    assert_eq!(
        decide_temporary_object(
            &ctx(&visuals, &animation, true),
            6,
            &visuals.temporary_draws()[&6],
            Some((16, 16)),
            None::<&TemporarySheetSpec>,
        ),
        TemporaryDecision::FallbackMapNpc {
            slot: 6,
            object_id: 0x999,
            art_tile: 0x111,
            sequence: "idle_down",
            tick: 1,
            destination: Some((40, 48)),
        }
    );
    assert_eq!(
        decide_temporary_object(
            &ctx(&visuals, &animation, true),
            6,
            &visuals.temporary_draws()[&6],
            None,
            None::<&TemporarySheetSpec>,
        ),
        TemporaryDecision::Absent {
            slot: 6,
            object_id: 0x999,
            art_tile: 0x111,
            reason: TemporaryAbsence::MissingSheet,
        }
    );
    visuals.object_animation(7, 0, 0, 0);
    assert_eq!(
        decide_temporary_object(
            &ctx(&visuals, &animation, true),
            7,
            &visuals.temporary_draws()[&7],
            None,
            None::<&TemporarySheetSpec>,
        ),
        TemporaryDecision::Absent {
            slot: 7,
            object_id: 0,
            art_tile: 0,
            reason: TemporaryAbsence::Expired,
        }
    );

    // Pooled node visibility requires both field visibility and a claimed slot.
    assert!(temporary_node_visible(true, true));
    assert!(!temporary_node_visible(true, false));
    assert!(!temporary_node_visible(false, true));
    assert!(!temporary_node_visible(false, false));
}

#[test]
fn plan_temporary_objects_works_with_borrowed_specs_and_rc_handles_in_slot_order() {
    let mut visuals = SceneVisuals::default();
    let animation = FieldAnimation::default();
    visuals.create_field_object(5, 0x35C, 0x3BA, 64, 80);
    visuals.create_field_object(1, MOVING_PLATFORM_OBJECT_ID, 0, 32, 48);

    let dancer = sheet(0x35C, 0x3BA, Some("play"), false, None);
    let platform = sheet(MOVING_PLATFORM_OBJECT_ID, 0, None, false, None);
    let sheets = TemporarySheets::from_specs([dancer.clone(), platform.clone()]).unwrap();

    let ctx = TemporaryContext {
        visuals: &visuals,
        animation: &animation,
        step_frames: StepFrames::default(),
        sprites_visible: true,
    };
    let borrowed = plan_temporary_objects(&ctx, |_| None, |id, tile| sheets.get(id, tile));
    let rc_dancer = Rc::new(dancer);
    let rc_platform = Rc::new(platform);
    let owned_rc = plan_temporary_objects(
        &ctx,
        |_| None,
        |id, tile| match (id, tile) {
            (0x35C, 0x3BA) => Some(Rc::clone(&rc_dancer)),
            (MOVING_PLATFORM_OBJECT_ID, 0) => Some(Rc::clone(&rc_platform)),
            _ => None,
        },
    );
    fn slots_and_layers<T>(
        plan: &[(TemporaryDecision, T)],
    ) -> Vec<(usize, TemporaryLayer, i32, (i32, i32))> {
        plan.iter()
            .map(|(decision, _)| match decision {
                TemporaryDecision::Draw(draw) => (draw.slot, draw.layer, draw.frame, draw.anchor),
                other => panic!("expected draw, got {other:?}"),
            })
            .collect()
    }
    assert_eq!(
        slots_and_layers(&borrowed),
        vec![
            (1, TemporaryLayer::BelowActors, 0, (32, 48)),
            (5, TemporaryLayer::Actors, 12, (64, 80)),
        ]
    );
    assert_eq!(slots_and_layers(&borrowed), slots_and_layers(&owned_rc));
}

#[test]
fn place_temporary_objects_emits_plank_tier_wraps_camera_and_guards_seam_aliases() {
    let data = psiv_data::GameData::load(&psiv_testkit::sandbox_pack()).unwrap();
    let session = psiv_runtime::Session::start(data).field().unwrap();
    let runtime = session.runtime();
    let mut animation = FieldAnimation::default();
    animation.enter_field(&session);

    let dancer = sheet(0x35C, 0x3BA, None, false, None);
    let platform = sheet(MOVING_PLATFORM_OBJECT_ID, 0, None, false, None);
    let sheets = TemporarySheets::from_specs([dancer, platform]).unwrap();

    let mut visuals = SceneVisuals::default();
    visuals.create_field_object(1, MOVING_PLATFORM_OBJECT_ID, 0, 20, 80);
    visuals.create_field_object(2, 0x35C, 0x3BA, 40, 80);

    let mut camera = Camera::new(CameraBounds {
        width: 512,
        height: 512,
        edges: CameraEdges::Wrapping,
    });
    camera.set_position(480, 32);

    let mut custom_slots = BTreeSet::new();
    let placed = place_temporary_objects(
        runtime,
        &animation,
        &visuals,
        &sheets,
        &camera,
        crate::field::SpriteViewport::native(camera.position()),
        &mut custom_slots,
    )
    .expect("wrapping temporary objects place cleanly");
    assert_eq!(placed.len(), 2);
    assert_eq!(placed[0].object, FieldObject::TemporaryPlatform(1));
    assert_eq!(placed[0].rect, Rect::new(44, 24, 16, 24));
    assert_eq!(placed[1].object, FieldObject::Temporary(2));
    assert_eq!(placed[1].rect, Rect::new(64, 24, 16, 24));
    assert!(custom_slots.contains(&1) && custom_slots.contains(&2));

    // Seam alias just behind camera = 0 on a wrapping map is refused.
    let mut seam_visuals = SceneVisuals::default();
    seam_visuals.create_field_object(3, 0x35C, 0x3BA, 508, 80);
    camera.set_position(0, 32);
    assert!(matches!(
        place_temporary_objects(
            runtime,
            &animation,
            &seam_visuals,
            &sheets,
            &camera,
            crate::field::SpriteViewport::native(camera.position()),
            &mut BTreeSet::new(),
        ),
        Err(Unsupported::Sprite(_))
    ));
}

#[test]
fn temporary_history_refusal_guards_unobserved_stale_and_out_of_sync_states() {
    let data = psiv_data::GameData::load(&psiv_testkit::sandbox_pack()).unwrap();
    let session = psiv_runtime::Session::start(data).field().unwrap();
    let runtime = session.runtime();

    let present = |op| RuntimeEvent::ScenePresentation {
        op,
        panel_dialogue_mode: false,
    };

    // 1. Unobserved paths (`visuals = None`) always refuse scene-created objects.
    assert!(temporary_history_refusal(true, None, None).is_some());
    assert!(temporary_history_refusal(false, None, None).is_none());

    // 2. Observed visuals without FieldAnimation refuses active/created objects.
    let mut visuals = SceneVisuals::default();
    assert!(temporary_history_refusal(true, None, Some(&visuals)).is_some());
    visuals.create_field_object(1, 0x35C, 0x3BA, 16, 16);
    assert!(temporary_history_refusal(false, None, Some(&visuals)).is_some());

    // 3. Runtime flagged scene_created without animation seeing any creation/reload -> refused.
    let mut animation = FieldAnimation::default();
    animation.enter_field(&session);
    assert!(
        temporary_history_refusal(true, Some(&animation), Some(&SceneVisuals::default())).is_some()
    );

    // 4. Animation joined after creation (`scene_objects_unobserved = true`) -> refused.
    let mut late = FieldAnimation::default();
    late.scene_objects_unobserved = true;
    assert!(temporary_history_refusal(true, Some(&late), Some(&visuals)).is_some());

    // 5. Observed CreateFieldObject + WalkObject + SceneEnded matches and allows draw;
    //    missing any op or reset in visuals is refused.
    let mut synced = SceneVisuals::default();
    let create = present(SceneOp::CreateFieldObject {
        slot: 1,
        object_id: 0x35C,
        art_tile: 0x3BA,
        x: 32,
        y: 32,
    });
    let walk = present(SceneOp::Presentation(PresentationOp::WalkObject {
        slot: 1,
        x: 48,
        y: 32,
        y_first: false,
    }));
    let r = animation.event(runtime, &create);
    synced.observe_event(&create, r);
    // Fresh unobserved visuals must still be refused.
    assert!(
        temporary_history_refusal(true, Some(&animation), Some(&SceneVisuals::default())).is_some()
    );
    assert_eq!(
        temporary_history_refusal(true, Some(&animation), Some(&synced)),
        None
    );

    // Missed WalkObject in visuals -> refused; once observed -> allowed.
    let r = animation.event(runtime, &walk);
    assert!(temporary_history_refusal(true, Some(&animation), Some(&synced)).is_some());
    synced.observe_event(&walk, r);
    assert_eq!(
        temporary_history_refusal(true, Some(&animation), Some(&synced)),
        None
    );

    // Missed SceneEnded reset -> refused; once observed -> allowed.
    let r = animation.event(runtime, &RuntimeEvent::SceneEnded);
    assert!(temporary_history_refusal(true, Some(&animation), Some(&synced)).is_some());
    assert!(temporary_history_refusal(false, Some(&animation), Some(&synced)).is_some());
    synced.observe_event(&RuntimeEvent::SceneEnded, r);
    assert_eq!(
        temporary_history_refusal(true, Some(&animation), Some(&synced)),
        None
    );

    // 6. Invisible ObjectOp::Spawn(0, 0) observed in both animation and visuals -> allowed.
    let invisible_spawn = present(SceneOp::Object(ObjectOp::Spawn {
        slot: 10,
        routine: 0,
        art_tile: 0,
        x: 64,
        y: 64,
        solid: true,
    }));
    let r = animation.event(runtime, &invisible_spawn);
    assert!(temporary_history_refusal(true, Some(&animation), Some(&synced)).is_some());
    synced.observe_event(&invisible_spawn, r);
    assert_eq!(
        temporary_history_refusal(true, Some(&animation), Some(&synced)),
        None
    );

    // 7. FieldReload clears objects on the same map; visuals missing reload is refused, synced is allowed.
    let reload = present(SceneOp::Presentation(PresentationOp::FieldReload {
        setup: 1,
        fade: 0,
    }));
    let r = animation.event(runtime, &reload);
    assert!(temporary_history_refusal(true, Some(&animation), Some(&synced)).is_some());
    synced.observe_event(&reload, r);
    assert_eq!(
        temporary_history_refusal(true, Some(&animation), Some(&synced)),
        None
    );
    // Zero-return SceneEnded after FieldReload leaves both in sync.
    let r = animation.event(runtime, &RuntimeEvent::SceneEnded);
    assert!(!r);
    synced.observe_event(&RuntimeEvent::SceneEnded, r);
    assert_eq!(
        temporary_history_refusal(true, Some(&animation), Some(&synced)),
        None
    );

    // 8. Retained persistent temporary actor on Map A cannot leak onto Map B after
    //    MapChanged (`scene_created_field_objects == false`) when visuals missed the reload.
    let mut walking = psiv_runtime::Session::start(
        psiv_data::GameData::load(&psiv_testkit::sandbox_pack()).unwrap(),
    )
    .field()
    .unwrap();
    let r = animation.event(walking.runtime(), &create);
    synced.observe_event(&create, r);
    let r = animation.event(walking.runtime(), &RuntimeEvent::SceneEnded);
    synced.observe_event(&RuntimeEvent::SceneEnded, r);
    assert!(synced.has_active_temporary(1));
    let map_change = (0..80)
        .find_map(|_| {
            let frame = walking.frame(psiv_runtime::Pad::new(psiv_runtime::Button::Up));
            frame
                .events
                .into_iter()
                .find(|event| matches!(event, RuntimeEvent::MapChanged { .. }))
        })
        .expect("sandbox party reaches the doorway and emits MapChanged");
    let r = animation.event(walking.runtime(), &map_change);
    assert!(r);
    assert!(
        temporary_history_refusal(false, Some(&animation), Some(&synced)).is_some(),
        "stale visuals retaining Map A's temporary actor must be refused after MapChanged"
    );
    synced.observe_event(&map_change, r);
    assert!(synced.temporary_draws().is_empty());
    assert_eq!(
        temporary_history_refusal(false, Some(&animation), Some(&synced)),
        None
    );

    // 9. Missed temporary op (e.g. NpcsDespawned) is refused even when
    //    `scene_created_field_objects` is false, until visuals observe it.
    let despawn = RuntimeEvent::NpcsDespawned { first: 1, count: 1 };
    let r = animation.event(runtime, &despawn);
    assert!(temporary_history_refusal(false, Some(&animation), Some(&synced)).is_some());
    synced.observe_event(&despawn, r);
    assert_eq!(
        temporary_history_refusal(false, Some(&animation), Some(&synced)),
        None
    );
}
