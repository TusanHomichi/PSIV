use std::collections::BTreeMap;

use psiv_core::{Cell, Direction};

use super::{
    clock_free_frame, mapping_frame, motion_pixel_position, npc_pixel_position, sequence_frame,
    sequence_name, sprite_sequences,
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
