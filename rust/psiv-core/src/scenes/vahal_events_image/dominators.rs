//! `Event_DominatorsDefeated` (`$91`) against its retail routine: the four
//! fixed members' destinations, the six membership tests and the fifth
//! member's destination, the palette words and the table loop, the dialogue,
//! the flag, the leader's walk, the waits and the follow mode.

use super::{
    FLAG_SET, GET_CHARACTER, RUN_DIALOGUE, event_extents, events_set, find, find_all, jsr, waits,
    word,
};
use crate::scene::{ActorRef, SceneOp};
use crate::scene_presentation::PresentationOp;
use crate::scenes::dialogue_callers_image::rom;
use crate::scenes::vahal_fort::DOMINATORS_DEFEATED;
use crate::state::CharId;

/// The fifth member the routine tests for, in order: Hahn, Gryz, Demi, Raja,
/// Kyra, Seth.
const FIFTH_CANDIDATES: [u8; 6] = [2, 4, 6, 8, 9, 10];
/// `Event_MoveSingleObject`.
const MOVE_SINGLE_OBJECT: u32 = 0x05_A9FC;
/// The palette word the routine writes first: `$18(a0)`, word 12.
const PALETTE_WORD: u16 = 0x18 / 2;

struct Retail {
    /// `(character, x, y)` for each `Event_GetCharacter` and destination
    /// pair.
    placements: Vec<(u8, u16, u16)>,
    candidates: Vec<u8>,
    palette_start: Option<(u16, u16)>,
    palette_table: Option<u32>,
    palette_rows: usize,
    entries: Vec<u16>,
    flag: Option<u16>,
    /// The fifth member's destination: the `loc_73296` pair, reached by a
    /// branch, read as the two immediates just before the tail
    /// (`clr.b $ECE0`).
    gap: Option<(u16, u16)>,
    leader: Option<(u16, u16)>,
}

fn decode(rom: &[u8], code: &[u8]) -> Retail {
    let get = jsr(GET_CHARACTER);
    let placements = find_all(
        code,
        &format!("70 .. {get} 397C .... 0038 397C .... 003A"),
        super::any,
    )
    .into_iter()
    .map(|at| (code[at + 1], word(code, at + 10), word(code, at + 16)))
    .collect();
    let candidates = find_all(code, &format!("70 .. {get} 6B .."), |w| {
        matches!(w[9], 0x02 | 0x0C)
    })
    .into_iter()
    .map(|at| code[at + 1])
    .collect();
    // `move.w #v12, $18(a0) / move.w #v13, $1A(a0)` before the table, then the
    // table the loop reads (`lea table.l, a1`).
    let palette_start = find(code, "317C .... 0018 317C .... 001A")
        .map(|at| (word(code, at + 2), word(code, at + 8)));
    let palette_table = find(code, "43F9 ........")
        .map(|at| u32::from_be_bytes(code[at + 2..at + 6].try_into().unwrap()));
    let palette_rows = palette_table.map_or(0, |table| {
        (table as usize..)
            .step_by(2)
            .take_while(|&at| word(rom, at) != 0xFFFF)
            .count()
    });
    Retail {
        placements,
        candidates,
        palette_start,
        palette_table,
        palette_rows,
        entries: find_all(code, &format!("70 .. {}", jsr(RUN_DIALOGUE)), super::any)
            .into_iter()
            .map(|at| u16::from(code[at + 1]))
            .collect(),
        flag: find(code, &format!("103C00 .. {}", jsr(FLAG_SET))).map(|at| u16::from(code[at + 3])),
        gap: find(code, "397C .... 0038 397C .... 003A 4238ECE0")
            .map(|at| (word(code, at + 2), word(code, at + 8))),
        leader: find(
            code,
            &format!("303C .... 323C .... {}", jsr(MOVE_SINGLE_OBJECT)),
        )
        .map(|at| (word(code, at + 2), word(code, at + 6))),
    }
}

#[allow(clippy::too_many_lines)]
fn check(rom: &[u8], ops: &[SceneOp]) -> Vec<String> {
    let (start, end) = event_extents(rom)[&0x91];
    let got = decode(rom, &rom[start..end]);
    let mut problems = Vec::new();
    let goes: Vec<(u8, i32, i32)> = ops
        .iter()
        .filter_map(|op| match op {
            SceneOp::MoveActorTo {
                actor: ActorRef::Character(CharId(who)),
                x,
                y,
                wait: false,
            } => Some((*who, *x, *y)),
            _ => None,
        })
        .collect();
    let placed = |placements: &[(u8, u16, u16)]| -> Vec<(u8, i32, i32)> {
        placements
            .iter()
            .map(|&(c, x, y)| (c, i32::from(x), i32::from(y)))
            .collect()
    };
    // The four fixed members, then the fifth's destination.
    let fixed = placed(&got.placements[..got.placements.len().min(4)]);
    if goes[..goes.len().min(4)] != fixed[..] {
        problems.push(format!(
            "$91: scene destinations {:X?}, retail {fixed:X?}",
            &goes[..goes.len().min(4)]
        ));
    }
    match got.gap {
        None => problems.push(
            "$91: the fifth member's destination is not where the retail tail puts it".to_owned(),
        ),
        Some((x, y)) => {
            let movers = goes.get(4..).unwrap_or_default();
            if movers
                .iter()
                .any(|&(_, mx, my)| (mx, my) != (i32::from(x), i32::from(y)))
            {
                problems.push(format!(
                    "$91: a fifth-member destination differs from retail ({x:#X}, {y:#X})"
                ));
            }
            let order: Vec<u8> = movers.iter().map(|&(who, _, _)| who).collect();
            if order != FIFTH_CANDIDATES {
                problems.push(format!("$91: fifth-member order {order:?}"));
            }
        }
    }
    if got.candidates != FIFTH_CANDIDATES {
        problems.push(format!(
            "$91: retail tests members {:?}, expected {FIFTH_CANDIDATES:?}",
            got.candidates
        ));
    }
    let tests: Vec<u8> = ops
        .iter()
        .filter_map(|op| match op {
            SceneOp::BranchIfPartyMember {
                who: CharId(who), ..
            } => Some(*who),
            _ => None,
        })
        .collect();
    if tests != got.candidates {
        problems.push(format!(
            "$91: scene tests members {tests:?}, retail {:?}",
            got.candidates
        ));
    }
    // The immediate pair stays in the scene; the table rows come from the
    // pack.
    let presentation: Vec<&PresentationOp> = ops
        .iter()
        .filter_map(|op| match op {
            SceneOp::Presentation { op } => Some(op),
            _ => None,
        })
        .collect();
    let words: Vec<(u16, (u16, u16))> = presentation
        .iter()
        .filter_map(|op| match op {
            PresentationOp::SetPaletteWords {
                offset,
                first,
                second,
            } => Some((*offset, (*first, *second))),
            _ => None,
        })
        .collect();
    let pairs: Vec<(u16, u16)> = words.iter().map(|&(_, pair)| pair).collect();
    let want_pairs: Vec<(u16, u16)> = got.palette_start.into_iter().collect();
    if pairs != want_pairs {
        problems.push(format!(
            "$91: palette words {pairs:X?}, retail {want_pairs:X?}"
        ));
    }
    let cycles: Vec<_> = presentation
        .iter()
        .filter_map(|op| match op {
            PresentationOp::PaletteCycleFromTable {
                source_rom_addr,
                offset,
                second_skip,
                steps,
                frame_delay,
            } => Some((
                *source_rom_addr,
                *offset,
                *second_skip,
                usize::from(*steps),
                *frame_delay,
            )),
            _ => None,
        })
        .collect();
    let want_cycle = got
        .palette_table
        .map(|table| (table, PALETTE_WORD, 8, got.palette_rows, 16));
    if cycles[..] != *want_cycle.as_slice() {
        problems.push(format!(
            "$91: palette table loop differs from retail {want_cycle:X?}"
        ));
    }
    let offsets: Vec<u16> = words.iter().map(|&(offset, _)| offset).collect();
    if offsets != [PALETTE_WORD] {
        problems.push(format!(
            "$91: palette destination {offsets:?}, retail word 12"
        ));
    }
    if got.entries.first() != Some(&5) || !super::standard_entries(ops).contains(&5) {
        problems.push("$91: the first dialogue is not entry 5".to_owned());
    }
    if got.flag.is_none_or(|flag| !events_set(ops).contains(&flag)) {
        problems.push("$91: the flag set differs from retail".to_owned());
    }
    let leader_walks = got.leader.is_some_and(|(x, y)| {
        ops.contains(&SceneOp::MoveActorTo {
            actor: ActorRef::PartyMember(0),
            x: i32::from(x),
            y: i32::from(y),
            wait: true,
        })
    });
    if !leader_walks {
        problems.push("$91: the leader's final destination differs from retail".to_owned());
    }
    // `DoMainUpdatesLoop($77)`, the `moveq #$77` loop, `DoMainUpdatesLoop($3B)`.
    if waits(ops) != [120, 120, 60] {
        problems.push("$91: the waits are not 120, 120, 60".to_owned());
    }
    let follow: Vec<u8> = ops
        .iter()
        .filter_map(|op| match op {
            SceneOp::SetFollowMode { bits } => Some(*bits),
            _ => None,
        })
        .collect();
    if follow != [0b11, 0] {
        problems.push("$91: the follow-mode bits are not bset 0 and 1, then bclr".to_owned());
    }
    problems
}

/// The compiled ops with one presentation op changed.
fn with_presentation(change: impl Fn(&mut PresentationOp)) -> Vec<SceneOp> {
    let mut ops = DOMINATORS_DEFEATED.ops.to_vec();
    for op in &mut ops {
        if let SceneOp::Presentation { op } = op {
            change(op);
        }
    }
    ops
}

#[test]
fn the_dominators_aftermath_matches_retail() {
    let Some(rom) = rom() else { return };
    let problems = check(rom, DOMINATORS_DEFEATED.ops);
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// Negative control: a byte offset where the word index belongs, or the
/// wrong table stride, is named.
#[test]
fn a_byte_offset_or_wrong_table_stride_is_named() {
    let Some(rom) = rom() else { return };
    let byte_offset = with_presentation(|op| {
        if let PresentationOp::SetPaletteWords { offset, .. } = op {
            *offset = 0x18;
        }
    });
    let stride = with_presentation(|op| {
        if let PresentationOp::PaletteCycleFromTable { second_skip, .. } = op {
            *second_skip = 10;
        }
    });
    for (ops, message) in [
        (byte_offset, "palette destination"),
        (stride, "palette table loop"),
    ] {
        assert_ne!(ops, DOMINATORS_DEFEATED.ops);
        let problems = check(rom, &ops);
        assert!(
            problems.iter().any(|p| p.contains(message)),
            "{message}: {problems:#?}"
        );
    }
}

#[test]
fn a_missing_membership_test_is_named() {
    let Some(rom) = rom() else { return };
    let mut ops = DOMINATORS_DEFEATED.ops.to_vec();
    let kyra = ops
        .iter()
        .position(|op| {
            matches!(op, SceneOp::BranchIfPartyMember { who, .. } if *who == crate::scenes::KYRA)
        })
        .expect("the scene tests for Kyra");
    ops.remove(kyra);
    let problems = check(rom, &ops);
    assert!(
        problems.iter().any(|p| p.contains("scene tests members")),
        "{problems:#?}"
    );
}
