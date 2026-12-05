//! The two terminals against their retail routines: the alarm and red fades,
//! then `cmpi.w #threshold, $30(a4)` / `bcs` choosing which temp flag to
//! toggle.

use super::{Extents, TEMP_TOGGLE, contains, count, event_extents, find_all, jmp, jsr, routine};
use crate::scene::{ActorRef, Axis, SceneOp};
use crate::scene_presentation::PresentationOp;
use crate::scene_runner::Scene;
use crate::scene_runner::drift::CoordCmp;
use crate::scenes::dialogue_callers_image::rom;
use crate::scenes::vahal_common::{SFX_ALARM, sound, toggle_temp};
use crate::scenes::{vahal_fort, weapon_plant};

fn terminals() -> [(usize, &'static Scene); 2] {
    [
        (0x1B, &vahal_fort::VAHAL_FORT_TERMINAL),
        (0x1C, &weapon_plant::WEAPON_PLANT_TERMINAL),
    ]
}

/// The alarm sound, then `move.b #3, ($ED52).w` (the fade's delay byte).
const ALARM: &str = "13FC00DBFFFF500A 11FC0003ED52";
const FADE_DELAY: u8 = 3;
/// `Pal_VariableFadeToRed` and `Pal_VariableFadeFromRed`.
const FADE_TO_RED: u32 = 0x05_B2BE;
const FADE_FROM_RED: u32 = 0x05_B30E;

struct Retail {
    threshold: u16,
    bcs: bool,
    at_least: u8,
    below: u8,
}

fn decode(code: &[u8]) -> Result<Retail, Vec<String>> {
    let mut problems = Vec::new();
    if count(code, ALARM) != 2 {
        problems.push("does not sound the alarm twice with `$ED52 = 3`".to_owned());
    }
    if !contains(code, &jsr(FADE_TO_RED)) || !contains(code, &jsr(FADE_FROM_RED)) {
        problems.push("lacks the red fades".to_owned());
    }
    // `lea ($C000).w, a4 / cmpi.w #v, $30(a4) / b<cc> below / moveq #a, d0 /
    // jmp TempEveFlags_Toggle / below: moveq #b, d0 / jmp TempEveFlags_Toggle`.
    let toggle = jmp(TEMP_TOGGLE);
    let tail = format!("49F8C000 0C6C .... 0030 .. .. 70 .. {toggle} 70 .. {toggle}");
    let found = find_all(code, &tail, |window| window[10] >> 4 == 6);
    let Some(&at) = found.first() else {
        problems.push("the compare / branch / toggle tail is not the expected shape".to_owned());
        return Err(problems);
    };
    if !problems.is_empty() {
        return Err(problems);
    }
    Ok(Retail {
        threshold: super::word(code, at + 6),
        bcs: code[at + 10] & 0x0F == 5,
        at_least: code[at + 13],
        below: code[at + 21],
    })
}

fn check(rom: &[u8], extents: &Extents, event: usize, ops: &[SceneOp]) -> Vec<String> {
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
    let branches: Vec<_> = ops
        .iter()
        .filter_map(|op| match op {
            SceneOp::BranchIfActorCoord {
                axis,
                cmp,
                value,
                if_true,
                if_false,
                ..
            } => Some((*axis, *cmp, *value, *if_true, *if_false)),
            _ => None,
        })
        .collect();
    let [(axis, cmp, value, if_true, if_false)] = branches[..] else {
        return vec![format!(
            "${event:02X}: {} coordinate branches, retail 1",
            branches.len()
        )];
    };
    if cmp != CoordCmp::Below || axis != Axis::X {
        problems.push(format!(
            "${event:02X}: the branch is not `cmpi.w #v, $30(a4)` / `bcs`"
        ));
    }
    if !retail.bcs {
        problems.push(format!("${event:02X}: retail branch is not bcs"));
    }
    if value != retail.threshold {
        problems.push(format!(
            "${event:02X}: threshold {value:#x}, retail {:#x}",
            retail.threshold
        ));
    }
    // Op order: the `x >= threshold` toggle, `End`, then the `x < threshold`
    // toggle.
    let toggles: Vec<u16> = ops
        .iter()
        .filter_map(|op| match op {
            SceneOp::ToggleFlag { flag } => Some(flag.id),
            _ => None,
        })
        .collect();
    let want = [u16::from(retail.at_least), u16::from(retail.below)];
    if toggles != want {
        problems.push(format!(
            "${event:02X}: toggles {toggles:X?}, retail {want:X?}"
        ));
    }
    if (if_true, if_false) != (7, 5) {
        problems.push(format!(
            "${event:02X}: branch targets are not (below -> 7, at-least -> 5)"
        ));
    }
    if super::sounds(ops) != [SFX_ALARM, SFX_ALARM] {
        problems.push(format!("${event:02X}: sounds {:X?}", super::sounds(ops)));
    }
    let shape = [
        sound(SFX_ALARM),
        SceneOp::Presentation {
            op: PresentationOp::FadeToRed { lines: FADE_DELAY },
        },
        sound(SFX_ALARM),
        SceneOp::Presentation {
            op: PresentationOp::FadeFromRed { lines: FADE_DELAY },
        },
        SceneOp::BranchIfActorCoord {
            actor: ActorRef::PartyMember(0),
            axis: Axis::X,
            cmp: CoordCmp::Below,
            value: retail.threshold,
            if_true: 7,
            if_false: 5,
        },
        toggle_temp(want[0]),
        SceneOp::End,
        toggle_temp(want[1]),
    ];
    if ops != shape {
        problems.push(format!(
            "${event:02X}: the ops are not the alarm, the red fades and the leader's branch"
        ));
    }
    problems
}

#[test]
fn both_terminals_match_retail() {
    let Some(rom) = rom() else { return };
    let extents = event_extents(rom);
    let problems: Vec<String> = terminals()
        .into_iter()
        .flat_map(|(event, scene)| check(rom, &extents, event, scene.ops))
        .collect();
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn a_wrong_terminal_threshold_is_named() {
    let Some(rom) = rom() else { return };
    let mut ops = vahal_fort::VAHAL_FORT_TERMINAL.ops.to_vec();
    for op in &mut ops {
        if let SceneOp::BranchIfActorCoord { value, .. } = op {
            assert_eq!(*value, 0x1F0);
            *value = 0x1E0;
        }
    }
    let problems = check(rom, &event_extents(rom), 0x1B, &ops);
    assert!(
        problems
            .iter()
            .any(|p| p.contains("threshold 0x1e0, retail 0x1f0")),
        "{problems:#?}"
    );
}
