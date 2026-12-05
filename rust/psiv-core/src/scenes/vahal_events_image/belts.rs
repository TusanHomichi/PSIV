//! The four conveyor belts against their retail routines: the axis and sign
//! of the leader's destination write, and the chunk range the start and loop
//! tests both read.

use super::{
    Extents, OVERLAP_CHARACTERS, contains, event_extents, find_all, jsr, play_sound, routine,
    signed,
};
use crate::geom::Direction;
use crate::scene::{RideOp, SceneOp};
use crate::scene_runner::Scene;
use crate::scenes::conveyors::{self, HORIZONTAL, VERTICAL, belt};
use crate::scenes::dialogue_callers_image::rom;

/// Event, scene, its direction, and its chunk range by name and value.
type Belt = (usize, &'static Scene, Direction, &'static str, (u8, u8));

fn belts() -> [Belt; 4] {
    [
        (
            0x1D,
            &conveyors::CONVEYOR_BELT_DOWN,
            Direction::Down,
            "VERTICAL",
            VERTICAL,
        ),
        (
            0x1E,
            &conveyors::CONVEYOR_BELT_UP,
            Direction::Up,
            "VERTICAL",
            VERTICAL,
        ),
        (
            0x1F,
            &conveyors::CONVEYOR_BELT_RIGHT,
            Direction::Right,
            "HORIZONTAL",
            HORIZONTAL,
        ),
        (
            0x20,
            &conveyors::CONVEYOR_BELT_LEFT,
            Direction::Left,
            "HORIZONTAL",
            HORIZONTAL,
        ),
    ]
}

struct Retail {
    direction: Option<Direction>,
    chunks: (u8, u8),
}

fn decode(code: &[u8]) -> Result<Retail, Vec<String>> {
    let mut problems = Vec::new();
    if !code.starts_with(&[0x42, 0x38, 0xEC, 0xE0]) {
        problems.push("does not clear FieldObj_Step_Offset first".to_owned());
    }
    if !contains(code, "11FC0001ECE0") {
        problems.push("does not restore it to 1".to_owned());
    }
    if !contains(code, &play_sound(0xE7)) || !contains(code, &play_sound(0xFC)) {
        problems.push("lacks the loop and stop sounds".to_owned());
    }
    if !contains(code, &jsr(OVERLAP_CHARACTERS)) {
        problems.push("lacks Event_OverlapCharacters".to_owned());
    }
    // `cmpi.b #lo, d7 / bcs / cmpi.b #hi, d7 / bhi`: the same range twice, the
    // start test and the loop test.
    let tests: Vec<(u8, u8)> = find_all(code, "0C0700 .. 65 .. 0C0700 .. 62", super::any)
        .into_iter()
        .map(|at| (code[at + 3], code[at + 9]))
        .collect();
    let [first, second] = tests[..] else {
        problems.push(format!(
            "chunk range tests are not the same pair twice: {tests:X?}"
        ));
        return Err(problems);
    };
    if first != second {
        problems.push(format!(
            "chunk range tests are not the same pair twice: {tests:X?}"
        ));
        return Err(problems);
    }
    // `move.w $34(a4) or $30(a4), d0 / addi.w #delta, d0 / move.w d0,
    // $3A(a4) or $38(a4)`: the leader's destination on the axis it read.
    let writes = find_all(code, "302C00 .. 0640 .... 3940 00 ..", |window| {
        matches!(window[3], 0x34 | 0x30) && matches!(window[11], 0x3A | 0x38)
    });
    let Some(&at) = writes.first() else {
        problems.push("the leader destination write is not the expected shape".to_owned());
        return Err(problems);
    };
    let vertical = code[at + 3] == 0x34;
    if code[at + 11] != if vertical { 0x3A } else { 0x38 } {
        problems.push("the destination word is not the read axis's".to_owned());
    }
    let direction = match (vertical, signed(code, at + 6)) {
        (true, 16) => Some(Direction::Down),
        (true, -16) => Some(Direction::Up),
        (false, 16) => Some(Direction::Right),
        (false, -16) => Some(Direction::Left),
        _ => None,
    };
    if !problems.is_empty() {
        return Err(problems);
    }
    Ok(Retail {
        direction,
        chunks: first,
    })
}

fn check(rom: &[u8], extents: &Extents, belt_row: &Belt, ops: &[SceneOp]) -> Vec<String> {
    let &(event, _, direction, range_name, range) = belt_row;
    let retail = match decode(routine(rom, extents, event)) {
        Ok(retail) => retail,
        Err(problems) => {
            return problems
                .iter()
                .map(|p| format!("${event:02X}: {p}"))
                .collect();
        }
    };
    let mut problems = Vec::new();
    let rides: Vec<_> = ops
        .iter()
        .filter_map(|op| match op {
            SceneOp::Ride(RideOp::Conveyor {
                direction,
                first_chunk,
                last_chunk,
            }) => Some((*direction, (*first_chunk, *last_chunk))),
            _ => None,
        })
        .collect();
    let [(scene_direction, scene_chunks)] = rides[..] else {
        return vec![format!(
            "${event:02X}: {} conveyor rides, retail 1",
            rides.len()
        )];
    };
    if retail.direction != Some(scene_direction) {
        problems.push(format!(
            "${event:02X}: retail carries {:?}, scene is {scene_direction:?}",
            retail.direction
        ));
    }
    if retail.chunks != scene_chunks {
        problems.push(format!(
            "${event:02X}: retail chunk range {:#x}..{:#x}, scene {:#x}..{:#x}",
            retail.chunks.0, retail.chunks.1, scene_chunks.0, scene_chunks.1
        ));
    }
    if ops != belt(direction, range) {
        problems.push(format!(
            "${event:02X}: the scene is not `belt(Direction::{direction:?}, {range_name})`"
        ));
    }
    problems
}

fn check_all(rom: &[u8], mutate: impl Fn(usize, &mut Vec<SceneOp>)) -> Vec<String> {
    let extents = event_extents(rom);
    belts()
        .iter()
        .flat_map(|row| {
            let mut ops = row.1.ops.to_vec();
            mutate(row.0, &mut ops);
            check(rom, &extents, row, &ops)
        })
        .collect()
}

#[test]
fn every_belt_matches_retail() {
    let Some(rom) = rom() else { return };
    let problems = check_all(rom, |_, _| {});
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// Negative control: the down belt read with the horizontal range's top.
#[test]
fn a_swapped_belt_range_is_named() {
    let Some(rom) = rom() else { return };
    let problems = check_all(rom, |event, ops| {
        for op in ops.iter_mut() {
            if let SceneOp::Ride(RideOp::Conveyor { last_chunk, .. }) = op
                && event == 0x1D
            {
                *last_chunk = 0xAF;
            }
        }
    });
    assert!(
        problems
            .iter()
            .any(|p| p.contains("retail chunk range 0xa8..0xab")),
        "{problems:#?}"
    );
}

#[test]
fn a_flipped_belt_direction_is_named() {
    let Some(rom) = rom() else { return };
    let problems = check_all(rom, |event, ops| {
        for op in ops.iter_mut() {
            if let SceneOp::Ride(RideOp::Conveyor { direction, .. }) = op
                && event == 0x1E
            {
                *direction = Direction::Down;
            }
        }
    });
    assert!(
        problems
            .iter()
            .any(|p| p.contains("scene is not `belt(Direction::Up, VERTICAL)`")),
        "{problems:#?}"
    );
    assert!(
        problems
            .iter()
            .any(|p| p.contains("retail carries Some(Up), scene is Down")),
        "{problems:#?}"
    );
}
