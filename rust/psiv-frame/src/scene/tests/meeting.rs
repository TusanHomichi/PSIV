use psiv_core::{Direction, EventIndex, SceneOp, StepFrames, scene_for};
use psiv_data::PackOverlay;
use psiv_runtime::Activity;

use crate::animation::FieldAnimation;
use crate::field::actors::TemporarySheets;
use crate::field::temporary::{
    TemporaryAbsence, TemporaryContext, TemporaryDecision, TemporaryDraw, TemporaryLayer,
    decide_temporary_object,
};
use crate::scene::SceneVisuals;
use crate::sprites::sprite_sequences;

const SLOT: usize = 7;
const SHEET_ID: &str = "temporary:0x0194:0x04a5";
const LOAD: (u32, u16) = (0x1289FA, 0x4A5);
const ART_NOT_LOADED: TemporaryAbsence = TemporaryAbsence::ArtNotLoaded {
    rom_addr: 0x1289FA,
    tile: 0x4A5,
};

fn is_holt_load(op: &SceneOp) -> bool {
    matches!(op, SceneOp::LoadArt { rom_addr, tile } if (*rom_addr, *tile) == LOAD)
}

fn decide(
    visuals: &SceneVisuals,
    animation: &FieldAnimation,
    sheets: &TemporarySheets,
) -> TemporaryDecision {
    let object = &visuals.temporary_draws()[&SLOT];
    decide_temporary_object(
        &TemporaryContext {
            visuals,
            animation,
            step_frames: StepFrames::default(),
            sprites_visible: visuals.sprites_visible(Some(EventIndex(0x8007)), false),
        },
        SLOT,
        object,
        None,
        sheets.get(object.object_id, object.art_tile),
    )
}

fn draw(frame: i32, y: i32) -> TemporaryDecision {
    TemporaryDecision::Draw(TemporaryDraw {
        slot: SLOT,
        object_id: 0x194,
        art_tile: 0x4A5,
        frame,
        missing_playback_sequence: None,
        anchor: (0x1F0, y),
        layer: TemporaryLayer::Actors,
        visible: true,
    })
}

fn absent(art_tile: u16, reason: TemporaryAbsence) -> TemporaryDecision {
    TemporaryDecision::Absent {
        slot: SLOT,
        object_id: 0x194,
        art_tile,
        reason,
    }
}

// FieldObj_Move leaves an idle object on index 0 with duration 1 before
// FieldObj_Animate2 decrements it. The next movement advances immediately.
// Distinct synthetic strip frames make every mapping index observable.
#[test]
fn script_move_animation_counts_its_own_movement_updates() {
    let sequences = sprite_sequences([
        ("walk_down".into(), vec![(3, 8), (4, 8), (5, 8), (6, 8)]),
        ("walk_right".into(), vec![(7, 8), (8, 8), (9, 8), (10, 8)]),
        ("idle_down".into(), vec![(3, 8)]),
    ]);
    for offset in [0, 6, 21] {
        let mut visuals = SceneVisuals::default();
        let mut clock = FieldAnimation::default();
        visuals.create_field_object(SLOT, 0x194, 0x4A5, 0, 0);
        let frame = |v: &SceneVisuals, c: &FieldAnimation| {
            crate::field::temporary::temporary_frame(
                &v.temporary_draws()[&SLOT],
                None,
                &sequences,
                None,
                false,
                c.tick(),
            )
        };
        for _ in 0..offset {
            clock.begin_tick(&mut visuals, Some(Activity::Scene));
        }
        assert_eq!(frame(&visuals, &clock), 3);
        visuals.walk_object(SLOT, 0, 80, false);
        for expected in [4, 5, 6, 3, 4] {
            for _ in 0..8 {
                clock.begin_tick(&mut visuals, Some(Activity::Scene));
                assert_eq!(frame(&visuals, &clock), expected, "initial offset {offset}");
            }
            clock.begin_tick(&mut visuals, Some(Activity::Camp));
            assert_eq!(frame(&visuals, &clock), expected);
        }
        for _ in 0..16 {
            clock.begin_tick(&mut visuals, Some(Activity::Scene));
            assert_eq!(frame(&visuals, &clock), 4, "arrival pose");
        }

        // FieldObj_Move resets only on a zero step. With a nonzero step
        // its branch at ps4.asm:93402 skips the mapping reset, including
        // when the second axis changes which facing table is consulted.
        visuals.walk_object(SLOT, 16, 96, false);
        for _ in 0..8 {
            clock.begin_tick(&mut visuals, Some(Activity::Scene));
            assert_eq!(frame(&visuals, &clock), 8, "right after idle");
        }
        clock.begin_tick(&mut visuals, Some(Activity::Scene));
        assert_eq!(frame(&visuals, &clock), 5, "continuous turn down");
    }
}

#[test]
fn production_holt_walk_resolves_packed_walk_down_draws_with_negative_controls() {
    let Some(pack) = psiv_testkit::runtime_pack("manifest.json") else {
        return;
    };
    let sheets = TemporarySheets::load(&PackOverlay::base(&pack))
        .expect("runtime pack presentation/panels.json loads");
    let ops = scene_for(EventIndex(0x8007)).unwrap().ops;
    let start = ops.iter().position(is_holt_load).expect("Holt LoadArt");
    let [load, create, SceneOp::FadeIn, walk, ..] = &ops[start..] else {
        panic!("Holt LoadArt, CreateFieldObject, FadeIn and WalkObject order");
    };
    let spec = sheets.get(0x194, 0x4A5).expect("packed Holt sheet");
    assert_eq!(spec.sheet_id(), SHEET_ID);
    assert_eq!(spec.load_art, Some(LOAD));
    assert!(spec.sequences.contains_key("walk_down"));

    let mut visuals = SceneVisuals::default();
    let mut animation = FieldAnimation::default();
    visuals.observe_scene_op(load);
    visuals.observe_scene_op(create);
    let initial = decide(&visuals, &animation, &sheets);
    assert_eq!(initial, draw(0, 0xA0));

    let mut unloaded = SceneVisuals::default();
    unloaded.observe_scene_op(create);
    let refused = decide(&unloaded, &animation, &sheets);
    assert_eq!(refused, absent(0x4A5, ART_NOT_LOADED));
    unloaded.load_art(0x1289FA, 0x4A4);
    let refused = decide(&unloaded, &animation, &sheets);
    assert_eq!(refused, absent(0x4A5, ART_NOT_LOADED));
    let mut wrong = SceneVisuals::default();
    wrong.load_art(LOAD.0, LOAD.1);
    wrong.create_field_object(SLOT, 0x194, 0x4A4, 0x1F0, 0xA0);
    let refused = decide(&wrong, &animation, &sheets);
    assert_eq!(refused, absent(0x4A4, TemporaryAbsence::MissingSheet));

    visuals.observe_scene_op(walk);
    // Tape 28 extended through the exit, slot 7's $C4D0 and $C4F4.
    // The mapping indices run 1, 2, 3, 0, 1, each for eight updates.
    for update in 1..=60 {
        animation.begin_tick(&mut visuals, Some(Activity::Scene));
        let object = &visuals.temporary_draws()[&SLOT];
        assert_eq!(object.is_walking(), update < 40);
        assert_eq!(object.walk_dir, Some(Direction::Down));
        let frame = match update {
            1..=8 | 33.. => 1,
            17..=24 => 2,
            _ => 0,
        };
        assert_eq!(
            decide(&visuals, &animation, &sheets),
            draw(frame, 0xA0 + 2 * update.min(40)),
            "update {update}"
        );
    }

    visuals.reload_field_objects();
    assert!(!visuals.temporary_draws().contains_key(&SLOT));
    assert!(!visuals.art_loaded(LOAD.0, LOAD.1));
    visuals.observe_scene_op(create);
    let told = decide(&visuals, &animation, &sheets);
    assert_eq!(told, absent(0x4A5, ART_NOT_LOADED));
}
