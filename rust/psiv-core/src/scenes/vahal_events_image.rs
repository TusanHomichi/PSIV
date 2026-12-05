//! Guard: the Vahal Fort and Weapon Plant transcriptions equal the retail
//! bytes.
//!
//! Nineteen events (issue #82) are scenes in `vahal_fort.rs`,
//! `weapon_plant.rs` and `conveyors.rs`: six moving platforms, two terminals,
//! four conveyor belts, two chest events, five story scenes. The scene tests
//! prove what the scenes *do*; these prove they were copied from the
//! cartridge. They re-derive every literal from the US image through the event
//! pointer table (`EventPtrs` at `$05A2B4`) and compare it with the compiled
//! scene's ops:
//!
//! - each platform's flag, both start rows, both ride rows (chunk ids, step
//!   word, coordinates), the frame count the step and the distance imply, the
//!   two `DMAPlane_A_VInt` calls and the map's first free object slot, against
//!   the scene's `platform(...)` ops (`platforms.rs`);
//! - the terminals' compare literal, branch sense and flag ids
//!   (`terminals.rs`);
//! - each belt's axis and sign (the leader destination write) and its chunk
//!   range (`belts.rs`);
//! - the chest events' object, dialogue entries, sound and wait sequence, the
//!   skill slot and id they write into `Wren_Stats`, and the flag; the story
//!   scenes' dialogue entries and flags and the force-field barrier's branch
//!   (`chests.rs`);
//! - `Event_DominatorsDefeated`'s five destinations, six membership tests,
//!   palette words and tail (`dominators.rs`);
//! - the pointer table itself: every event's routine starts and ends where the
//!   documents say (here).
//!
//! That every platform write has a scene chunk-atlas row is
//! `rust/psiv-pack/tests/scene_chunk_atlas.rs`'s.
//!
//! The ROM is a local input: without it the tests print a note and pass. The
//! negative controls change one op in a scene, or one byte in the image, and
//! show the comparison names it, so a green run is agreement and not a vacuous
//! pass.

use std::collections::BTreeMap;

use super::dialogue_callers_image::rom;
use crate::scene::{DialogueId, DialogueSource, DialogueWindow, SceneOp};
use crate::state::{Flag, FlagBank};

mod belts;
mod chests;
mod dominators;
mod platforms;
mod terminals;

const EVENT_PTRS: usize = 0x05_A2B4;
const EVENT_COUNT: usize = 161;
const CUTSCENE_PTRS: usize = 0x05_A580;
const CUTSCENE_COUNT: usize = 34;

// The `jsr` targets the routines call.
/// `Event_GetCharacter`.
const GET_CHARACTER: u32 = 0x05_A6D6;
/// `Event_GetAndRunDialogue`.
const RUN_DIALOGUE: u32 = 0x05_AC66;
/// `Event_RunDialogue`: resumes the open dialogue.
const RUN_DIALOGUE_RESUME: u32 = 0x05_AC6C;
/// `DoMapUpdateLoop`: waits `d0 + 1` frames.
const MAP_UPDATE_LOOP: u32 = 0x05_A71E;
/// `Event_UpdateObjFacing`.
const FACE: u32 = 0x05_A936;
/// `EventFlags_Set`.
const FLAG_SET: u32 = 0x05_7666;
/// `EventFlags_Test`.
const FLAG_TEST: u32 = 0x05_7624;
/// `TempEveFlags_Toggle`.
const TEMP_TOGGLE: u32 = 0x05_76EA;
/// `TempEveFlags_Test`.
const TEMP_TEST: u32 = 0x05_7638;
/// `Event_OverlapCharacters`.
const OVERLAP_CHARACTERS: u32 = 0x05_A87A;

/// Event index -> `(start, end_exclusive)`.
type Extents = BTreeMap<usize, (usize, usize)>;

fn long(rom: &[u8], at: usize) -> usize {
    u32::from_be_bytes(rom[at..at + 4].try_into().unwrap()) as usize
}

fn word(code: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([code[at], code[at + 1]])
}

fn signed(code: &[u8], at: usize) -> i16 {
    i16::from_be_bytes([code[at], code[at + 1]])
}

/// A routine ends where the next one in the address-sorted pointer tables
/// begins.
fn event_extents(rom: &[u8]) -> Extents {
    let events: Vec<usize> = (0..EVENT_COUNT)
        .map(|i| long(rom, EVENT_PTRS + 4 * i))
        .collect();
    let mut starts: Vec<usize> = (0..CUTSCENE_COUNT)
        .map(|i| long(rom, CUTSCENE_PTRS + 4 * i))
        .chain(events.iter().copied())
        .collect();
    starts.sort_unstable();
    starts.dedup();
    events
        .iter()
        .enumerate()
        .map(|(index, &start)| {
            let end = starts.iter().copied().find(|&s| s > start);
            (index, (start, end.unwrap_or(start)))
        })
        .collect()
}

fn routine<'a>(rom: &'a [u8], extents: &Extents, event: usize) -> &'a [u8] {
    let (start, end) = extents[&event];
    &rom[start..end]
}

/// `jsr target.l`, as hex.
fn jsr(target: u32) -> String {
    format!("4EB9{target:08X}")
}

/// `jmp target.l`, as hex.
fn jmp(target: u32) -> String {
    format!("4EF9{target:08X}")
}

/// `move.b #id, (Sound_Index).l`, as hex.
fn play_sound(id: u8) -> String {
    format!("13FC00{id:02X}FFFF500A")
}

/// A byte pattern: hex pairs, `..` for any one byte; spaces are ignored.
fn pattern(text: &str) -> Vec<Option<u8>> {
    let digits: Vec<char> = text.chars().filter(|c| !c.is_whitespace()).collect();
    assert!(digits.len().is_multiple_of(2), "odd pattern {text}");
    digits
        .chunks(2)
        .map(|pair| match pair {
            ['.', '.'] => None,
            _ => Some(u8::from_str_radix(&pair.iter().collect::<String>(), 16).unwrap()),
        })
        .collect()
}

fn bytes(text: &str) -> Vec<u8> {
    pattern(text)
        .into_iter()
        .map(|byte| byte.expect("a literal"))
        .collect()
}

fn hex(code: &[u8]) -> String {
    code.iter().map(|byte| format!("{byte:02X}")).collect()
}

/// Every non-overlapping match of `text` that `accept` takes, left to right.
fn find_all(code: &[u8], text: &str, accept: impl Fn(&[u8]) -> bool) -> Vec<usize> {
    let pattern = pattern(text);
    let mut found = Vec::new();
    let mut at = 0;
    while at + pattern.len() <= code.len() {
        let window = &code[at..at + pattern.len()];
        let fits = window
            .iter()
            .zip(&pattern)
            .all(|(byte, want)| want.is_none_or(|want| want == *byte));
        if fits && accept(window) {
            found.push(at);
            at += pattern.len();
        } else {
            at += 1;
        }
    }
    found
}

fn any(_: &[u8]) -> bool {
    true
}

fn find(code: &[u8], text: &str) -> Option<usize> {
    find_all(code, text, any).first().copied()
}

fn count(code: &[u8], text: &str) -> usize {
    find_all(code, text, any).len()
}

fn contains(code: &[u8], text: &str) -> bool {
    find(code, text).is_some()
}

/// The sound ids a scene plays, in op order.
fn sounds(ops: &[SceneOp]) -> Vec<u8> {
    ops.iter()
        .filter_map(|op| match op {
            SceneOp::PlaySound { id } => Some(*id),
            _ => None,
        })
        .collect()
}

/// The `Wait` lengths, in op order.
fn waits(ops: &[SceneOp]) -> Vec<u16> {
    ops.iter()
        .filter_map(|op| match op {
            SceneOp::Wait { ticks } => Some(*ticks),
            _ => None,
        })
        .collect()
}

/// The entries `standard(entry)` runs, in op order.
fn standard_entries(ops: &[SceneOp]) -> Vec<u16> {
    ops.iter()
        .filter_map(|op| match op {
            SceneOp::RunDialogue {
                source: DialogueSource::Entry(DialogueId(entry)),
                window: DialogueWindow::Standard,
            } => Some(*entry),
            _ => None,
        })
        .collect()
}

/// The event flags `set_event(id)` sets, in op order.
fn events_set(ops: &[SceneOp]) -> Vec<u16> {
    ops.iter()
        .filter_map(|op| match op {
            SceneOp::SetFlag {
                flag:
                    Flag {
                        bank: FlagBank::Event,
                        id,
                    },
                value: true,
            } => Some(*id),
            _ => None,
        })
        .collect()
}

#[test]
fn the_nineteen_events_are_where_the_documents_say() {
    let Some(rom) = rom() else { return };
    let extents = event_extents(rom);
    for (event, extent) in [
        (0x15, (0x6C478, 0x6C608)),
        (0x16, (0x6C608, 0x6C798)),
        (0x17, (0x6C798, 0x6C928)),
        (0x18, (0x6C928, 0x6CAB8)),
        (0x19, (0x6CAB8, 0x6CC48)),
        (0x1A, (0x6CC48, 0x6CDD4)),
        (0x1B, (0x6CDD4, 0x6CE18)),
        (0x1C, (0x6CE18, 0x6CE5C)),
        (0x1D, (0x6CE5C, 0x6CFA4)),
        (0x1E, (0x6CFA4, 0x6D0EC)),
        (0x1F, (0x6D0EC, 0x6D234)),
        (0x20, (0x6D234, 0x6D37C)),
        (0x6E, (0x724A4, 0x72520)),
        (0x6F, (0x72520, 0x7259E)),
        (0x8D, (0x7318E, 0x731A0)),
        (0x8E, (0x731A0, 0x731B2)),
        (0x90, (0x731DA, 0x73200)),
        (0x91, (0x73200, 0x733BA)),
        (0x92, (0x733BA, 0x733CC)),
    ] {
        assert_eq!(extents[&event], extent, "event ${event:02X}");
    }
}

#[test]
fn a_pattern_matches_whole_bytes_left_to_right() {
    let code = bytes("70 05 70 05 70");
    assert_eq!(find_all(&code, "70 ..", any), [0, 2]);
    // Byte-aligned: the nibbles `0570` straddling two bytes are not a match.
    assert_eq!(count(&bytes("A0 57 0B"), "57 0B"), 1);
    assert_eq!(count(&bytes("A0 57 0B"), "05 70"), 0);
    assert_eq!(
        find_all(&code, "70 ..", |w| w[1] == 0x06),
        Vec::<usize>::new()
    );
}
