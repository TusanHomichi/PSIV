//! The six moving platforms against their retail routines.
//!
//! Each routine opens with `lea table(pc), a3` (its two start rows) and
//! `moveq #flag, d0`; its ride table follows the loop sound. The scene must be
//! `platform(slot, flag, clear, set)` with each row's object, start and end
//! chunk pairs, step and frame count read off those tables.

use super::{
    Extents, TEMP_TEST, TEMP_TOGGLE, contains, count, event_extents, find, jsr, play_sound,
    routine, signed, word,
};
use crate::scene::{RideOp, SceneOp};
use crate::scene_runner::Scene;
use crate::scenes::dialogue_callers_image::rom;
use crate::scenes::vahal_common::{PlatformRow, platform};
use crate::scenes::{vahal_fort, weapon_plant};

/// Event, scene, and the first free object slot of its map: Vahal Fort F2
/// holds three map objects, Weapon Plant F1 five
/// (`docs/field/PLATFORMS_AND_BELTS.md`); `Field_LoadObject` takes the next.
pub(super) fn platforms() -> [(usize, &'static Scene, usize); 6] {
    [
        (0x15, &vahal_fort::VAH_FORT_MOVING_PLATFORM_1, 3),
        (0x16, &vahal_fort::VAH_FORT_MOVING_PLATFORM_2, 3),
        (0x17, &weapon_plant::WPN_PLNT_MOVING_PLATFORM_1, 5),
        (0x18, &weapon_plant::WPN_PLNT_MOVING_PLATFORM_2, 5),
        (0x19, &weapon_plant::WPN_PLNT_MOVING_PLATFORM_3, 5),
        (0x1A, &weapon_plant::WPN_PLNT_MOVING_PLATFORM_4, 5),
    ]
}

/// `jsr Field_LoadObject`.
const LOAD_OBJECT: &str = "4EB900044D82";
/// `move.w #$124, (a4)`.
const SET_OBJECT_ID: &str = "38BC0124";
/// `jsr GetMapLayoutOffset`.
const LAYOUT_OFFSET: &str = "4EB900053514";
/// The 60-frame settle loop.
const SETTLE: &str = "7E3B4EB90004204C51CFFFF8";
/// `ext.l d0 / lsl.l #8, d0`.
const SHIFT_STEP: &str = "48C0E188";
/// `jsr DMAPlane_A_VInt`.
const DMA_PLANE_A: &str = "4EB900041682";

struct StartRow {
    x: u16,
    y: u16,
    chunks: (u8, u8),
}

struct RideRow {
    step: i16,
    x: u16,
    y: u16,
    chunks: (u8, u8),
}

struct Retail {
    flag: u8,
    rows: Option<[(StartRow, RideRow); 2]>,
    problems: Vec<String>,
}

/// One platform routine's literals, with its structure asserted on the way.
fn decode(code: &[u8]) -> Retail {
    let mut problems = Vec::new();
    if word(code, 0) != 0x47FA {
        problems.push("does not open with `lea table(pc), a3`".to_owned());
    }
    let start_table = (2 + i32::from(signed(code, 2))) as usize;
    if code[4] != 0x70 {
        problems.push("the flag is not a `moveq`".to_owned());
    }
    let flag = code[5];
    let loop_sound = play_sound(0xE7);
    let stop_sound = play_sound(0xFC);
    for (marker, label) in [
        (jsr(TEMP_TEST), "TempEveFlags_Test"),
        (LOAD_OBJECT.to_owned(), "Field_LoadObject"),
        (SET_OBJECT_ID.to_owned(), "the $124 object id"),
        (jsr(super::OVERLAP_CHARACTERS), "Event_OverlapCharacters"),
        (SETTLE.to_owned(), "the 60-frame settle"),
        (loop_sound.clone(), "the loop sound"),
        (SHIFT_STEP.to_owned(), "ext.l / lsl.l #8"),
        (
            format!("70{flag:02X}{}", jsr(TEMP_TOGGLE)),
            "the temp-flag toggle",
        ),
        (stop_sound.clone(), "the stop sound"),
    ] {
        if !contains(code, &marker) {
            problems.push(format!("lacks {label}"));
        }
    }
    if count(code, LAYOUT_OFFSET) != 2 {
        problems.push("does not call GetMapLayoutOffset twice".to_owned());
    }
    // One DMA frame after each pair; `platform()` spends one `DmaPlanes` each.
    if count(code, DMA_PLANE_A) != 2 || !contains(code, &format!("{DMA_PLANE_A}{SETTLE}")) {
        problems.push("does not end each pair's writes with DMAPlane_A_VInt".to_owned());
    }
    if !contains(code, &format!("{stop_sound}4E75")) {
        problems.push("does not stop the sound and return".to_owned());
    }
    let Some(sound_at) = find(code, &loop_sound) else {
        return Retail {
            flag,
            rows: None,
            problems,
        };
    };
    if word(code, sound_at + 8) != 0x47FA {
        problems.push("the ride table's lea does not follow the loop sound".to_owned());
    }
    let ride_table = (sound_at as i32 + 10 + i32::from(signed(code, sound_at + 10))) as usize;
    let row = |state: usize| {
        let start = start_table + 6 * state;
        let ride = ride_table + 8 * state;
        (
            StartRow {
                x: word(code, start),
                y: word(code, start + 2),
                chunks: (code[start + 4], code[start + 5]),
            },
            RideRow {
                step: signed(code, ride),
                x: word(code, ride + 2),
                y: word(code, ride + 4),
                chunks: (code[ride + 6], code[ride + 7]),
            },
        )
    };
    Retail {
        flag,
        rows: Some([row(0), row(1)]),
        problems,
    }
}

type Pairs = Vec<(u32, u32, u16)>;

/// One flag state's half of a platform scene.
#[derive(Debug, PartialEq, Eq)]
struct Half {
    object: (i32, i32),
    start: Pairs,
    step: i16,
    frames: Option<u16>,
    end: Pairs,
}

fn pair(x: u16, y: u16, chunks: (u8, u8)) -> Pairs {
    let (x, y) = (u32::from(x >> 5), u32::from(y >> 5));
    vec![(x, y, u16::from(chunks.0)), (x + 1, y, u16::from(chunks.1))]
}

/// What the scene half for one flag state must contain, from the two tables;
/// `None` when the tables do not describe a straight ride.
fn expected(start: &StartRow, ride: &RideRow) -> Option<Half> {
    let step_px = i32::from(ride.step).div_euclid(256);
    let distance = i32::from(ride.y) - i32::from(start.y);
    let consistent = ride.x == start.x && (distance > 0) == (step_px > 0);
    let frames = (step_px != 0 && distance % step_px == 0)
        .then(|| u16::try_from(distance / step_px).ok())
        .flatten();
    (consistent && frames.is_some()).then(|| Half {
        object: (i32::from(start.x), i32::from(start.y)),
        start: pair(start.x, start.y, start.chunks),
        step: ride.step,
        frames,
        end: pair(ride.x, ride.y, ride.chunks),
    })
}

/// The scene's `platform(slot, flag, clear, set)` ops: the slot, the temp
/// flag and both halves; `None` when the ops are not that shape.
fn scene_platform(ops: &[SceneOp]) -> Option<(usize, u16, [Half; 2])> {
    let [
        SceneOp::BranchFlag { flag, .. },
        SceneOp::CreateFieldObject {
            slot,
            x: clear_x,
            y: clear_y,
            ..
        },
        _,
        SceneOp::WriteMapChunks {
            chunks: clear_start,
        },
        _,
        SceneOp::CreateFieldObject {
            x: set_x, y: set_y, ..
        },
        _,
        SceneOp::WriteMapChunks { chunks: set_start },
        _,
        _,
        _,
        _,
        SceneOp::Ride(RideOp::Platform {
            step_y: clear_step,
            frames: clear_frames,
            ..
        }),
        _,
        SceneOp::WriteMapChunks { chunks: clear_end },
        _,
        SceneOp::Ride(RideOp::Platform {
            step_y: set_step,
            frames: set_frames,
            ..
        }),
        _,
        SceneOp::WriteMapChunks { chunks: set_end },
        _,
        _,
        _,
    ] = ops
    else {
        return None;
    };
    // `platform_object` places the object `$20` above the row.
    let half = |x: i32, y: i32, start: &[(u32, u32, u16)], step: i32, frames: u16, end: &[_]| {
        Some(Half {
            object: (x, y + 0x20),
            start: start.to_vec(),
            step: i16::try_from(step >> 8).ok()?,
            frames: Some(frames),
            end: <[(u32, u32, u16)]>::to_vec(end),
        })
    };
    let halves = [
        half(
            *clear_x,
            *clear_y,
            clear_start,
            *clear_step,
            *clear_frames,
            clear_end,
        )?,
        half(*set_x, *set_y, set_start, *set_step, *set_frames, set_end)?,
    ];
    let row = |half: &Half| PlatformRow {
        object: half.object,
        start: Vec::leak(half.start.clone()),
        ride: (half.step, half.frames.unwrap_or_default()),
        end: Vec::leak(half.end.clone()),
    };
    // Every other op (the overlaps, the jumps, the settle, the sounds, the
    // toggles, the despawn) is `platform()`'s own.
    (platform(*slot, flag.id, row(&halves[0]), row(&halves[1])) == ops)
        .then_some((*slot, flag.id, halves))
}

fn check(
    rom: &[u8],
    extents: &Extents,
    event: usize,
    name: &str,
    ops: &[SceneOp],
    slot: usize,
) -> Vec<String> {
    let retail = decode(routine(rom, extents, event));
    let mut problems: Vec<String> = retail
        .problems
        .iter()
        .map(|problem| format!("${event:02X} {name}: {problem}"))
        .collect();
    let Some((scene_slot, flag, halves)) = scene_platform(ops) else {
        problems.push(format!(
            "${event:02X} {name}: the ops are not `platform(slot, flag, clear, set)`"
        ));
        return problems;
    };
    if scene_slot != slot {
        problems.push(format!(
            "${event:02X} {name}: the platform is object {scene_slot}, the map's first free \
             object is {slot}"
        ));
    }
    if flag != u16::from(retail.flag) {
        problems.push(format!(
            "${event:02X}: scene tests temp flag ${flag:02X}, retail ${:02X}",
            retail.flag
        ));
    }
    let Some(rows) = retail.rows else {
        return problems;
    };
    for (state, (half, (start, ride))) in halves.iter().zip(&rows).enumerate() {
        let label = format!(
            "${event:02X} {name} flag {}",
            if state == 0 { "clear" } else { "set" }
        );
        let Some(want) = expected(start, ride) else {
            problems.push(format!("{label}: retail tables are inconsistent"));
            continue;
        };
        if half.object != want.object {
            problems.push(format!(
                "{label}: platform object at {:X?}, retail {:X?}",
                half.object, want.object
            ));
        }
        if half.start != want.start {
            problems.push(format!(
                "{label}: start write {:X?}, retail {:X?}",
                half.start, want.start
            ));
        }
        if half.end != want.end {
            problems.push(format!(
                "{label}: end write {:X?}, retail {:X?}",
                half.end, want.end
            ));
        }
        if half.step != want.step {
            problems.push(format!(
                "{label}: step {:#x}, retail {:#x}",
                half.step, want.step
            ));
        }
        if half.frames != want.frames {
            problems.push(format!(
                "{label}: {} frames, retail distance/step is {}",
                half.frames.unwrap_or_default(),
                want.frames.unwrap_or_default()
            ));
        }
    }
    problems
}

fn check_all(rom: &[u8], scenes: &[(usize, &str, Vec<SceneOp>, usize)]) -> Vec<String> {
    let extents = event_extents(rom);
    scenes
        .iter()
        .flat_map(|(event, name, ops, slot)| check(rom, &extents, *event, name, ops, *slot))
        .collect()
}

fn compiled() -> Vec<(usize, &'static str, Vec<SceneOp>, usize)> {
    platforms()
        .into_iter()
        .map(|(event, scene, slot)| (event, scene.name, scene.ops.to_vec(), slot))
        .collect()
}

#[test]
fn every_platform_matches_its_retail_tables() {
    let Some(rom) = rom() else { return };
    let problems = check_all(rom, &compiled());
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// Negative control: Weapon Plant platform 2 rides 112 frames; the draft of
/// this scene said 64.
#[test]
fn a_wrong_frame_count_is_named() {
    let Some(rom) = rom() else { return };
    let mut scenes = compiled();
    let mut changed = 0;
    for (event, _, ops, _) in &mut scenes {
        for op in ops.iter_mut() {
            if let SceneOp::Ride(RideOp::Platform {
                step_y: 0x0002_0000,
                frames: frames @ 112,
                ..
            }) = op
                && *event >= 0x17
            {
                *frames = 64;
                changed += 1;
            }
        }
    }
    assert!(changed > 0);
    let problems = check_all(rom, &scenes);
    assert!(
        problems
            .iter()
            .any(|p| p.contains("64 frames, retail distance/step is 112")),
        "{problems:#?}"
    );
}

#[test]
fn a_moved_chunk_pair_is_named() {
    let Some(rom) = rom() else { return };
    let mut scenes = compiled();
    let SceneOp::WriteMapChunks { chunks } = &mut scenes[0].2[3] else {
        panic!("the clear half's start write is op 3");
    };
    assert_eq!(chunks.as_ref(), [(22, 17, 0xC2), (23, 17, 0xC3)]);
    *chunks = vec![(22, 17, 0xC2), (23, 17, 0xC4)].into();
    let problems = check_all(rom, &scenes[..1]);
    assert!(
        problems
            .iter()
            .any(|p| p.contains("flag clear: start write")),
        "{problems:#?}"
    );
}

#[test]
fn a_platform_in_another_slot_is_named() {
    let Some(rom) = rom() else { return };
    let mut scenes = compiled();
    for op in &mut scenes[2].2 {
        match op {
            SceneOp::CreateFieldObject { slot, .. }
            | SceneOp::Ride(RideOp::Platform { slot, .. })
            | SceneOp::DespawnNpc {
                npc_index: slot, ..
            } => *slot = 4,
            _ => {}
        }
    }
    let problems = check_all(rom, &scenes[2..3]);
    assert_eq!(
        problems,
        [
            "$17 Event_WpnPlntMovingPlatform1: the platform is object 4, the map's first free \
          object is 5"
        ]
    );
}

#[test]
fn a_platform_without_its_dma_frame_is_named() {
    let Some(rom) = rom() else { return };
    let mut patched = rom.to_vec();
    // `Event_WpnPlntMovingPlatform2`'s start-pair `DMAPlane_A_VInt` made the
    // call before it.
    let (start, end) = event_extents(rom)[&0x18];
    let at = start
        + find(&rom[start..end], &format!("{DMA_PLANE_A}{SETTLE}"))
            .expect("platform 2 settles after its DMA frame");
    patched.copy_within(at - 6..at, at);
    let problems = check_all(&patched, &compiled()[3..4]);
    assert!(
        problems.iter().any(|p| p.contains("DMAPlane_A_VInt")),
        "{problems:#?}"
    );
}
