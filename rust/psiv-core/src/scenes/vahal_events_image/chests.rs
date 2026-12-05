//! The two chest events, the three story scenes and the force-field barrier
//! against their retail routines.

use super::{
    Extents, FACE, FLAG_SET, FLAG_TEST, MAP_UPDATE_LOOP, RUN_DIALOGUE, RUN_DIALOGUE_RESUME, count,
    event_extents, events_set, find, find_all, hex, jmp, jsr, routine, sounds, standard_entries,
    waits, word,
};
use crate::geom::Direction;
use crate::scene::{ActorRef, SceneOp};
use crate::scene_runner::Scene;
use crate::scenes::WREN;
use crate::scenes::dialogue_callers_image::rom;
use crate::scenes::vahal_common::{set_event, standard};
use crate::scenes::{vahal_fort, weapon_plant};
use crate::state::Flag;

/// `skills` in the character record (`ps4.constants.asm:56`).
const SKILLS_OFFSET: u16 = 0x62;

struct Chest {
    event: usize,
    scene: &'static Scene,
    /// The lid's field object.
    chest: usize,
    entry: u16,
    slot: u8,
    skill: u8,
    flag: u16,
}

fn chests() -> [Chest; 2] {
    [
        Chest {
            event: 0x6E,
            scene: &weapon_plant::BURSTROC,
            chest: 7,
            entry: 8,
            slot: 5,
            skill: 0x0E,
            flag: 0x74,
        },
        Chest {
            event: 0x6F,
            scene: &vahal_fort::POSI_BOLT,
            chest: 8,
            entry: 6,
            slot: 6,
            skill: 0x0F,
            flag: 0x90,
        },
    ]
}

struct Retail {
    chest_object: Option<usize>,
    sounds: Vec<u8>,
    waits: Vec<u16>,
    entries: Vec<u16>,
    resumes: usize,
    /// `move.b #skill, offset(a0)` after `lea (Wren_Stats).w, a0`
    /// (`ps4.constants.asm:2406`): the skill and the displacement.
    skill: Option<(u8, u16)>,
    flag: Option<u16>,
}

fn decode(code: &[u8]) -> Retail {
    let byte_before = |text: &str| -> Vec<usize> { find_all(code, text, super::any) };
    // `lea (object).w, a4 / moveq #4, d0 / jsr Event_UpdateObjFacing`.
    let chest_object = find_all(code, &format!("49F8 .... 7004 {}", jsr(FACE)), |w| {
        w[2] >> 4 == 0xC
    })
    .first()
    .and_then(|&at| word(code, at + 2).checked_sub(0xC300))
    .map(|offset| usize::from(offset) / 0x40);
    let skill = find(code, "41F8F880 117C .... ....").map(|at| (code[at + 7], word(code, at + 8)));
    // The routine ends `moveq #flag, d0` or `move.b #flag, d0`, then
    // `jmp EventFlags_Set`.
    let set = super::bytes(&jmp(FLAG_SET));
    let flag = code
        .strip_suffix(set.as_slice())
        .and_then(|head| match head {
            [.., 0x70, flag] | [.., 0x10, 0x3C, 0x00, flag] => Some(u16::from(*flag)),
            _ => None,
        });
    Retail {
        chest_object,
        sounds: byte_before("13FC00 .. FFFF500A")
            .into_iter()
            .map(|at| code[at + 3])
            .collect(),
        waits: byte_before(&format!("70 .. {}", jsr(MAP_UPDATE_LOOP)))
            .into_iter()
            .map(|at| u16::from(code[at + 1]) + 1)
            .collect(),
        entries: byte_before(&format!("70 .. {}", jsr(RUN_DIALOGUE)))
            .into_iter()
            .map(|at| u16::from(code[at + 1]))
            .collect(),
        resumes: count(code, &jsr(RUN_DIALOGUE_RESUME)),
        skill,
        flag,
    }
}

fn check_chest(rom: &[u8], extents: &Extents, chest: &Chest, ops: &[SceneOp]) -> Vec<String> {
    let event = chest.event;
    let got = decode(routine(rom, extents, event));
    let mut problems = Vec::new();
    if got.chest_object != Some(chest.chest) {
        problems.push(format!(
            "${event:02X}: retail faces object {:?}, expected {}",
            got.chest_object, chest.chest
        ));
    }
    if got.entries != [chest.entry] {
        problems.push(format!(
            "${event:02X}: retail dialogue entries {:?}, expected [{}]",
            got.entries, chest.entry
        ));
    }
    if got.resumes != 1 {
        problems.push(format!(
            "${event:02X}: retail resumes {} dialogues, expected 1",
            got.resumes
        ));
    }
    match got.skill {
        None => problems.push(format!("${event:02X}: no skill write")),
        Some((skill, displacement)) => {
            let want = SKILLS_OFFSET + u16::from(chest.slot);
            if skill != chest.skill || displacement != want {
                problems.push(format!(
                    "${event:02X}: retail writes skill {skill:#x} at +{displacement:#x}, \
                     expected {:#x} at +{want:#x}",
                    chest.skill
                ));
            }
        }
    }
    if got.flag != Some(chest.flag) {
        problems.push(format!(
            "${event:02X}: retail flag {:?}, expected {:#x}",
            got.flag, chest.flag
        ));
    }
    if sounds(ops) != got.sounds {
        problems.push(format!(
            "${event:02X}: sounds {:X?}, retail {:X?}",
            sounds(ops),
            got.sounds
        ));
    }
    if waits(ops) != got.waits {
        problems.push(format!(
            "${event:02X}: waits {:?}, retail {:?}",
            waits(ops),
            got.waits
        ));
    }
    let lid = SceneOp::Face {
        actor: ActorRef::Npc(chest.chest),
        facing: Direction::Up,
    };
    if !ops.contains(&lid) {
        problems.push(format!(
            "${event:02X}: the lid is not `Face(Npc({}), Up)`",
            chest.chest
        ));
    }
    if standard_entries(ops) != [chest.entry] {
        problems.push(format!(
            "${event:02X}: scene dialogue entries differ from [{}]",
            chest.entry
        ));
    }
    let resumes = ops
        .iter()
        .filter(|op| matches!(op, SceneOp::RunDialogueResume))
        .count();
    if resumes != got.resumes {
        problems.push(format!(
            "${event:02X}: scene resumes {resumes} dialogues, retail {}",
            got.resumes
        ));
    }
    let implant = SceneOp::SetCharacterSkill {
        who: WREN,
        slot: chest.slot,
        skill: chest.skill,
    };
    if !ops.contains(&implant) {
        problems.push(format!(
            "${event:02X}: scene skill slot/id differ from retail ({}, {:#x})",
            chest.slot, chest.skill
        ));
    }
    if events_set(ops) != [chest.flag] {
        problems.push(format!(
            "${event:02X}: scene sets another flag than {:#x}",
            chest.flag
        ));
    }
    problems
}

/// Event, scene, its one dialogue entry and its flag.
fn story() -> [(usize, &'static Scene, u16, u16); 3] {
    [
        (0x8D, &vahal_fort::VAHAL_FORT_ENTRANCE, 0, 0xB4),
        (0x8E, &vahal_fort::VAHAL_FORT_MIDWAY, 3, 0xB5),
        (0x92, &weapon_plant::WEAPON_PLANT_ARRIVAL, 7, 0xC7),
    ]
}

fn check_story(
    rom: &[u8],
    extents: &Extents,
    event: usize,
    entry: u16,
    flag: u16,
    ops: &[SceneOp],
) -> Vec<String> {
    let code = hex(routine(rom, extents, event));
    let want = format!(
        "70{entry:02X}{}103C00{flag:02X}{}",
        jsr(RUN_DIALOGUE),
        jmp(FLAG_SET)
    );
    let mut problems = Vec::new();
    if code != want {
        problems.push(format!(
            "${event:02X}: retail bytes are {code}, not the expected `{want}`"
        ));
    }
    if ops != [standard(entry), set_event(flag)] {
        problems.push(format!(
            "${event:02X}: scene is not standard({entry}) then set_event(0x{flag:02X})"
        ));
    }
    problems
}

fn check_barrier(rom: &[u8], extents: &Extents, ops: &[SceneOp]) -> Vec<String> {
    let code = hex(routine(rom, extents, 0x90));
    // Flag `$B9` set: entry 2. Clear: entry 1, then set it.
    let want = format!(
        "103C00B9{}6612 7001{}103C00B9{} 7002{}",
        jsr(FLAG_TEST),
        jsr(RUN_DIALOGUE),
        jmp(FLAG_SET),
        jmp(RUN_DIALOGUE)
    )
    .replace(' ', "");
    let mut problems = Vec::new();
    if code != want {
        problems.push(format!("$90: retail bytes are {code}, not `{want}`"));
    }
    let shape = [
        SceneOp::BranchFlag {
            flag: Flag::event(0xB9),
            if_set: 4,
            if_clear: 1,
        },
        standard(1),
        set_event(0xB9),
        SceneOp::End,
        standard(2),
    ];
    if ops != shape {
        problems.push(
            "$90: scene is not `BranchFlag(event $B9, set -> 4, clear -> 1)`, standard(1), \
             set_event(0xB9), End, standard(2)"
                .to_owned(),
        );
    }
    problems
}

#[test]
fn both_chest_events_match_retail() {
    let Some(rom) = rom() else { return };
    let extents = event_extents(rom);
    let problems: Vec<String> = chests()
        .iter()
        .flat_map(|chest| check_chest(rom, &extents, chest, chest.scene.ops))
        .collect();
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn the_story_scenes_match_retail() {
    let Some(rom) = rom() else { return };
    let extents = event_extents(rom);
    let mut problems: Vec<String> = story()
        .into_iter()
        .flat_map(|(event, scene, entry, flag)| {
            check_story(rom, &extents, event, entry, flag, scene.ops)
        })
        .collect();
    problems.extend(check_barrier(
        rom,
        &extents,
        vahal_fort::VAHAL_FORT_BARRIER.ops,
    ));
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// Negative control: Burstroc's skill id (`move.b #$0E, $67(a0)`) is the
/// byte after `117C 00`.
#[test]
fn a_changed_image_byte_is_named() {
    let Some(rom) = rom() else { return };
    let extents = event_extents(rom);
    let (start, end) = extents[&0x6E];
    let at = start
        + find(&rom[start..end], "41F8F880117C000E0067").expect("Burstroc writes skill $0E")
        + 7;
    let mut patched = rom.to_vec();
    patched[at] = 0x0D;
    let burstroc = &chests()[0];
    let problems = check_chest(&patched, &extents, burstroc, burstroc.scene.ops);
    assert!(
        problems
            .iter()
            .any(|p| p.contains("retail writes skill 0xd")),
        "{problems:#?}"
    );
}

#[test]
fn a_wrong_dialogue_entry_is_named() {
    let Some(rom) = rom() else { return };
    let ops = [standard(4), set_event(0xB5)];
    let problems = check_story(rom, &event_extents(rom), 0x8E, 3, 0xB5, &ops);
    assert!(
        problems
            .iter()
            .any(|p| p.contains("scene is not standard(3)")),
        "{problems:#?}"
    );
}

#[test]
fn a_chest_that_implants_another_skill_is_named() {
    let Some(rom) = rom() else { return };
    let posi_bolt = &chests()[1];
    let ops: Vec<SceneOp> = posi_bolt
        .scene
        .ops
        .iter()
        .map(|op| match op {
            SceneOp::SetCharacterSkill { who, slot, .. } => SceneOp::SetCharacterSkill {
                who: *who,
                slot: *slot,
                skill: 0x0E,
            },
            other => other.clone(),
        })
        .collect();
    let problems = check_chest(rom, &event_extents(rom), posi_bolt, &ops);
    assert_eq!(
        problems,
        ["$6F: scene skill slot/id differ from retail (6, 0xf)"]
    );
}
