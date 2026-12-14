use std::collections::BTreeMap;

use psiv_core::{
    Camera, CameraBounds, CameraEdges, Cell, Direction, Driver, HOME_X, HOME_Y, ONE_PIXEL,
    SPRITE_ORIGIN,
};

use super::{
    clock_free_frame, mapping_frame, motion_pixel_position, npc_pixel_position, screen_anchor,
    screen_frame_top_left, sequence_frame, sequence_name, sprite_sequences,
};

#[test]
fn sequence_names_are_the_sheet_records_idle_and_walk_names() {
    let facings = [
        (Direction::Up, "up"),
        (Direction::Down, "down"),
        (Direction::Left, "left"),
        (Direction::Right, "right"),
    ];
    for (walking, kind) in [(false, "idle"), (true, "walk")] {
        for (facing, dir) in facings {
            assert_eq!(sequence_name(walking, facing), format!("{kind}_{dir}"));
        }
    }
}

#[test]
fn a_looping_sequence_wraps_and_a_play_once_sequence_holds_its_last_frame() {
    let sequences = sprite_sequences([("swing".to_owned(), vec![(4, 2), (5, 2), (6, 2)])]);
    assert_eq!(sequences["swing"].1, 6, "total is the sum of durations");
    let looping: Vec<i32> = (0..8)
        .map(|tick| sequence_frame(&sequences, "swing", tick, false))
        .collect();
    assert_eq!(looping, [4, 4, 5, 5, 6, 6, 4, 4]);
    let once: Vec<i32> = (0..8)
        .map(|tick| sequence_frame(&sequences, "swing", tick, true))
        .collect();
    assert_eq!(once, [4, 4, 5, 5, 6, 6, 6, 6]);
    assert_eq!(sequence_frame(&sequences, "missing", 3, false), 0);
    let empty = sprite_sequences([("still".to_owned(), Vec::new())]);
    assert_eq!(empty["still"].1, 1, "an empty sequence still lasts a tick");
    assert_eq!(sequence_frame(&empty, "still", 9, true), 0);
}

#[test]
fn mapping_frame_uses_mapping_index_regardless_of_sequence_durations() {
    let mut sequences = BTreeMap::new();
    // Deliberately non-5 durations: mapping lookup must follow the
    // runtime's mapping index rather than re-interpreting age by duration.
    sequences.insert(
        "walk_down".into(),
        (vec![(0, 12), (1, 12), (2, 12), (3, 12)], 48),
    );
    for mapping in 0..4u8 {
        assert_eq!(
            mapping_frame(&sequences, "walk_down", mapping),
            Some(i32::from(mapping))
        );
    }
    assert_eq!(mapping_frame(&sequences, "walk_down", 4), None);
    assert_eq!(mapping_frame(&sequences, "missing", 0), None);
}

/// A sequence's frame is clock-free exactly when every tick shows the same
/// one: then it is what [`sequence_frame`] answers at any tick.
#[test]
fn only_a_sequence_that_never_changes_frame_is_clock_free() {
    let sequences = sprite_sequences([
        ("idle_down".to_owned(), vec![(3, 11)]),
        ("idle_up".to_owned(), vec![(2, 8), (2, 8)]),
        ("walk_down".to_owned(), vec![(0, 8), (1, 8), (0, 8), (2, 8)]),
        ("still".to_owned(), Vec::new()),
    ]);
    for (name, expected) in [
        ("idle_down", Some(3)),
        ("idle_up", Some(2)),
        ("walk_down", None),
        ("still", Some(0)),
        ("missing", Some(0)),
    ] {
        assert_eq!(clock_free_frame(&sequences, name), expected, "{name}");
        if let Some(frame) = expected {
            for tick in 0..40 {
                assert_eq!(sequence_frame(&sequences, name, tick, false), frame);
            }
        }
    }
    let ticks: Vec<i32> = (0..32)
        .step_by(8)
        .map(|tick| sequence_frame(&sequences, "walk_down", tick, false))
        .collect();
    assert_eq!(ticks, [0, 1, 0, 2], "negative control: the walk animates");
}

#[test]
fn a_moving_object_counts_its_half_cell_anchor_once() {
    let cell = Cell::new(5, 9);
    let anchor = (8, 0);
    // At rest, the motion path draws where the node was built.
    let built = npc_pixel_position(cell, anchor);
    assert_eq!(
        built,
        (5 * 16 + 8, 8 * 16),
        "one cell above the one it stands on"
    );
    assert_eq!(motion_pixel_position(cell, anchor, (0, 0)), built);
    // Negative control: the old base-plus-anchor sum is a half cell off.
    assert_ne!((built.0 + anchor.0, built.1 + anchor.1), built);
    // A step draws back from the committed cell.
    assert_eq!(
        motion_pixel_position(cell, anchor, (0, 6)),
        (built.0, built.1 + 6)
    );
    assert_eq!(
        motion_pixel_position(Cell::new(6, 9), anchor, (-16, 0)),
        built
    );
}

#[test]
fn visibility_hides_party_occupants_while_mounted_without_hiding_npcs() {
    use psiv_core::{CharId, GameState, PARTY_SLOTS, RetailLocation, RetailSave};
    use psiv_data::GameData;
    use psiv_runtime::{Button, Pad, Session};

    use super::{FieldSpriteVisibility, field_vehicle};
    use crate::scene::SceneVisuals;

    let data = GameData::load(&psiv_testkit::sandbox_pack()).unwrap();
    let mut game = GameState::new();
    game.set_party([Some(CharId(0)), Some(CharId(1)), None, None, None]);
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
        .unwrap();
    let mut scene = SceneVisuals::default();

    // On foot: party and NPCs show, vehicle stays hidden.
    assert_eq!(field_vehicle(session.runtime()), None);
    let on_foot = FieldSpriteVisibility::resolve(session.runtime(), Some(&scene));
    assert!(on_foot.field);
    assert!(!on_foot.vehicle);
    assert_eq!(on_foot.party, [true; PARTY_SLOTS]);
    assert!(on_foot.follower(0, true));
    assert!(!on_foot.follower(0, false));
    assert!(on_foot.npc(true, false, true));
    // Negative controls on NPC visibility flags.
    assert!(!on_foot.npc(false, false, true));
    assert!(!on_foot.npc(true, true, true));
    assert!(!on_foot.npc(true, false, false));

    // A scene character hide affects only that party occupant on foot.
    scene.set_character_visible(1, false);
    let hidden_follower = FieldSpriteVisibility::resolve(session.runtime(), Some(&scene));
    assert!(hidden_follower.party[0]);
    assert!(!hidden_follower.party[1]);
    assert!(!hidden_follower.follower(0, true));

    // Mounting hides leader and followers, shows vehicle, and leaves NPCs visible.
    session.debug_mount_vehicle(1).unwrap();
    let body = field_vehicle(session.runtime()).expect("vehicle active");
    assert_eq!(body.index, 1);
    assert_eq!(body.sheet, None, "unmodified sandbox has no vehicle sheets");
    assert_eq!(body.sequence, "idle_down");
    assert_eq!(body.anchor, (160, 96));
    scene.set_character_visible(0, false);
    let mounted = FieldSpriteVisibility::resolve(session.runtime(), Some(&scene));
    assert!(mounted.field);
    assert!(mounted.vehicle);
    assert_eq!(mounted.party, [false; PARTY_SLOTS]);
    assert!(!mounted.follower(0, true));
    assert!(mounted.npc(true, false, true));

    // Blanked VRAM during an active scene hides vehicle, party and NPCs together.
    session.frame(Pad::new(Button::Speak));
    assert!(
        session.runtime().scene_active(),
        "Event_GettingOffVehicle started"
    );
    scene.set_vram_blanked(true);
    let blanked = FieldSpriteVisibility::resolve(session.runtime(), Some(&scene));
    assert!(!blanked.field);
    assert!(!blanked.vehicle);
    assert_eq!(blanked.party, [false; PARTY_SLOTS]);
    assert!(!blanked.npc(true, false, true));
    scene.set_vram_blanked(false);
    let unblanked = FieldSpriteVisibility::resolve(session.runtime(), Some(&scene));
    assert!(unblanked.field);
    assert!(unblanked.vehicle);
    assert!(unblanked.npc(true, false, true));
}

#[test]
fn screen_anchor_and_frame_top_left_follow_clamped_and_wrapping_cameras() {
    let clamped_bounds = CameraBounds {
        width: 640,
        height: 320,
        edges: CameraEdges::Clamped,
    };
    let mut clamped = Camera::new(clamped_bounds);
    clamped.set_position(100, 50);
    assert_eq!(screen_anchor(&clamped, (252, 138)), (152, 88));
    assert_eq!(
        screen_frame_top_left(&clamped, (8, 24), (252, 138)),
        (144, 64)
    );

    let wrap_bounds = CameraBounds {
        width: 4096,
        height: 4096,
        edges: CameraEdges::Wrapping,
    };
    let mut wrapped = Camera::new(wrap_bounds);
    wrapped.set_position(4000, 200);
    let (sx, sy) = wrapped.sprite_pos(16 * ONE_PIXEL, 288 * ONE_PIXEL);
    assert_eq!(
        screen_anchor(&wrapped, (16, 288)),
        (sx - SPRITE_ORIGIN, sy - SPRITE_ORIGIN)
    );
    assert_eq!(screen_anchor(&wrapped, (16, 288)), (112, 88));
    assert_eq!(
        screen_frame_top_left(&wrapped, (8, 24), (16, 288)),
        (104, 64)
    );

    // Standing on cell y = 0 shifts the anchor to y = -16, wrapping across the top seam.
    let placed = Camera::placed_on(Driver::at_cell(Cell::new(10, 0)), wrap_bounds);
    assert_eq!(placed.position(), (8, 3992));
    let anchor = npc_pixel_position(Cell::new(10, 0), (0, 0));
    assert_eq!(anchor, (160, -16));
    assert_eq!(screen_anchor(&placed, anchor), (HOME_X, HOME_Y));
    assert_eq!(
        screen_frame_top_left(&placed, (8, 24), anchor),
        (HOME_X - 8, HOME_Y - 24)
    );

    // Corner seam with clipped frame origin.
    wrapped.set_position(4088, 4080);
    assert_eq!(screen_anchor(&wrapped, (0, 0)), (8, 16));
    assert_eq!(screen_frame_top_left(&wrapped, (8, 24), (0, 0)), (0, -8));

    // Empty wrapping extent falls back to plain subtraction without dividing by zero.
    let empty = Camera::new(CameraBounds {
        width: 0,
        height: 0,
        edges: CameraEdges::Wrapping,
    });
    assert_eq!(screen_anchor(&empty, (48, 32)), (48, 32));
}
