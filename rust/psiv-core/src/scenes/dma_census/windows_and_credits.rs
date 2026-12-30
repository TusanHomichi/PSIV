//! Window, dialogue, credits-stage, and layout-animation DMA classifications
//! for the remaining census callers (#599). Every uncovered call is verified
//! semantically against the local US ROM and tied to its owning native op or
//! to #546's shared layout-refresh gap.

use super::{DMA_HELPERS, Row, SceneOp, VINT_PREPARE, Why, jsr_target};
use crate::{
    DestinationMask, DialogueId, DialogueSource, DialogueWindow, JobBoardStep, PresentationOp,
    SystemLine,
};

const RUN_TEXT: u32 = 0x06_A090;
const RUN_MAP_UPDATES: u32 = 0x05_4938;
const REFRESH_PLANE_FG: u32 = 0x05_4098;
const REFRESH_PLANE_BG: u32 = 0x05_40FA;
const LOAD_WINDOW_TILES: u32 = 0x06_9A64;
const WIN_UPDATE_CURSOR_UP_DOWN: u32 = 0x06_98DA;
const PANEL_DESTROY: u32 = 0x06_B168;
const FADE_CONTROL_ADDR: u16 = 0xED95;

pub(super) const fn row(scene: &'static str, ops: usize, calls: usize) -> Row {
    Row {
        scene,
        ops,
        calls,
        why: Why::WindowOrCreditsFrames,
    }
}

fn word(rom: &[u8], at: usize) -> u16 {
    u16::from_be_bytes(rom[at..at + 2].try_into().unwrap())
}

fn long(rom: &[u8], at: usize) -> u32 {
    u32::from_be_bytes(rom[at..at + 4].try_into().unwrap())
}

fn bra_short_target(rom: &[u8], at: usize) -> Option<usize> {
    let op = word(rom, at);
    let disp = (op & 0xFF) as i8;
    ((op & 0xFF00) == 0x6000 && disp != 0).then(|| (at as i64 + 2 + i64::from(disp)) as usize)
}

fn dbf_target(rom: &[u8], at: usize, register: u16) -> Option<usize> {
    (word(rom, at) == 0x51C8 + register)
        .then(|| (at as i64 + 2 + i64::from(word(rom, at + 2) as i16)) as usize)
}

/// Inline scene dialogue: `jsr RunText`, `jsr DMAPlane_A_VInt`, then a
/// `Joypad_Pressed` poll loop calling `jsr DMAPlane_A_VInt` and branching back
/// with `bra.s`. Both DMA calls are owned by the scene's dialogue op.
fn is_inline_dialogue_pair(rom: &[u8], run_text_at: usize) -> bool {
    jsr_target(rom, run_text_at) == Some(RUN_TEXT)
        && jsr_target(rom, run_text_at + 6) == Some(DMA_HELPERS[1])
        && jsr_target(rom, run_text_at + 22) == Some(DMA_HELPERS[1])
        && bra_short_target(rom, run_text_at + 28) == Some(run_text_at + 12)
}

/// One retail `CreditsStage` frame-end branch: `bclr #0, FadeControl` ->
/// `DMAPlane_A_VInt`, `bclr #1, FadeControl` -> `DMAPlane_B_VInt`, else
/// `VInt_Prepare`. Both DMA branches are owned by `EndingCreditsStage`.
fn is_credits_stage_dma_branch(rom: &[u8], at: usize) -> bool {
    let join = at + 38;
    word(rom, at) == 0x08B8
        && word(rom, at + 2) == 0
        && word(rom, at + 4) == FADE_CONTROL_ADDR
        && jsr_target(rom, at + 8) == Some(DMA_HELPERS[1])
        && bra_short_target(rom, at + 14) == Some(join)
        && word(rom, at + 16) == 0x08B8
        && word(rom, at + 18) == 1
        && word(rom, at + 20) == FADE_CONTROL_ADDR
        && jsr_target(rom, at + 24) == Some(DMA_HELPERS[2])
        && bra_short_target(rom, at + 30) == Some(join)
        && jsr_target(rom, at + 32) == Some(VINT_PREPARE)
}

struct TableLoopSpec {
    lea_at: usize,
    table: usize,
    outer_head: usize,
    refresh_at: usize,
    refresh_target: u32,
    map_update_at: usize,
    dma_at: usize,
    dma_helper: u32,
    dbf_at: usize,
    dbf_head: usize,
    bra_at: usize,
    rows: usize,
    frames: u16,
    coords: &'static [(u32, u32)],
    first_op: usize,
}

fn check_table_loop(
    rom: &[u8],
    ops: &[SceneOp],
    spec: &TableLoopSpec,
    check: &mut impl FnMut(bool, &str),
) {
    let stride = spec.coords.len();
    check(
        word(rom, spec.lea_at) == 0x41F9
            && long(rom, spec.lea_at + 2) == spec.table as u32
            && word(rom, spec.outer_head) == 0x7000 | (spec.frames - 1)
            && jsr_target(rom, spec.refresh_at) == Some(spec.refresh_target)
            && jsr_target(rom, spec.map_update_at) == Some(RUN_MAP_UPDATES)
            && jsr_target(rom, spec.dma_at) == Some(spec.dma_helper)
            && dbf_target(rom, spec.dbf_at, 0) == Some(spec.dbf_head)
            && bra_short_target(rom, spec.bra_at) == Some(spec.outer_head)
            && rom[spec.table + spec.rows * stride] == 0xFF,
        "table-driven layout animation loop changed",
    );
    for row in 0..spec.rows {
        let base = spec.table + row * stride;
        let expected: Vec<(u32, u32, u16)> = spec
            .coords
            .iter()
            .enumerate()
            .map(|(j, &(x, y))| (x, y, u16::from(rom[base + j])))
            .collect();
        let op = spec.first_op + row * 2;
        let matches_row = matches!(
            ops.get(op),
            Some(SceneOp::WriteMapChunks { chunks }) if chunks.as_ref() == expected.as_slice()
        ) && ops.get(op + 1) == Some(&SceneOp::Wait(spec.frames));
        check(
            matches_row,
            "unrolled table row must write US chunks and wait exact map-update DMA frames",
        );
    }
}

pub(super) fn problems(rom: &[u8], name: &str, ops: &[SceneOp]) -> Vec<String> {
    let mut errors = Vec::new();
    let mut check = |holds: bool, what: &str| {
        if !holds {
            errors.push(format!("{name}: {what}"));
        }
    };
    match name {
        "Cutscene_AlysWounded" => {
            check(
                is_inline_dialogue_pair(rom, 0x07_4BAA),
                "inline RunText/Joypad DMA pair changed",
            );
            check(
                ops.get(3)
                    == Some(&SceneOp::RunDialogue {
                        source: DialogueSource::Entry(DialogueId(0x43)),
                        window: DialogueWindow::Inline,
                    }),
                "inline dialogue op must own $074BB0/$074BC0",
            );
        }
        "Cutscene_PsycoWand" => {
            for at in [0x07_53DA, 0x07_54A8, 0x07_5662, 0x07_572A] {
                check(
                    is_inline_dialogue_pair(rom, at),
                    "inline RunText/Joypad DMA pair changed",
                );
            }
            for panel in [0x57u16, 0x5B, 0x67, 0x6A] {
                let owns_inline = ops.windows(5).any(|w| {
                    matches!(
                        w,
                        [
                            SceneOp::PanelCreate(id),
                            SceneOp::DmaPlanes,
                            SceneOp::WaitFrames(_),
                            SceneOp::SetRenderSpritesInCutscene(true),
                            SceneOp::RunDialogueResume,
                        ] if *id == panel
                    )
                });
                check(
                    owns_inline,
                    "inline RunDialogueResume must own each RunText/Joypad DMA pair",
                );
            }
            // `$075828/$07582E/$075834`: RefreshPlaneFG + RefreshPlaneBG +
            // DMAPlanes_VInt after Krup chunk writes; owned by #546.
            check(
                jsr_target(rom, 0x07_5828) == Some(REFRESH_PLANE_FG)
                    && jsr_target(rom, 0x07_582E) == Some(REFRESH_PLANE_BG)
                    && jsr_target(rom, 0x07_5834) == Some(DMA_HELPERS[0]),
                "Krup refresh/DMA sequence changed (#546)",
            );
            let refresh_idx = ops.iter().position(|op| {
                matches!(
                    op,
                    SceneOp::WriteMapChunks { chunks }
                        if chunks.as_ref() == [(9, 5, 0x8F), (9, 6, 0x90)]
                )
            });
            check(
                refresh_idx.is_some_and(|i| {
                    ops.get(i + 1) == Some(&SceneOp::Presentation(PresentationOp::ReloadMapChunks))
                        && !ops.get(i + 2).is_some_and(|op| {
                            matches!(
                                op,
                                SceneOp::DmaPlanes | SceneOp::WaitFrames(_) | SceneOp::Wait(_)
                            )
                        })
                }),
                "Krup WriteMapChunks/ReloadMapChunks refresh gap changed (#546)",
            );
        }
        "Cutscene_ZioDefeated" => {
            check(
                is_inline_dialogue_pair(rom, 0x07_5AA0),
                "inline RunText/Joypad DMA pair changed",
            );
            check(
                ops.get(12)
                    == Some(&SceneOp::RunDialogue {
                        source: DialogueSource::Entry(DialogueId(0)),
                        window: DialogueWindow::Inline,
                    }),
                "inline dialogue op must own $075AA6/$075AB6",
            );
            check_table_loop(
                rom,
                ops,
                &TableLoopSpec {
                    lea_at: 0x07_5EF0,
                    table: 0x07_5F34,
                    outer_head: 0x07_5EF6,
                    refresh_at: 0x07_5F0E,
                    refresh_target: REFRESH_PLANE_FG,
                    map_update_at: 0x07_5F1C,
                    dma_at: 0x07_5F26,
                    dma_helper: DMA_HELPERS[1],
                    dbf_at: 0x07_5F2C,
                    dbf_head: 0x07_5F18,
                    bra_at: 0x07_5F30,
                    rows: 10,
                    frames: 8,
                    coords: &[(14, 12), (15, 12), (16, 12)],
                    first_op: 36,
                },
                &mut check,
            );
            check_table_loop(
                rom,
                ops,
                &TableLoopSpec {
                    lea_at: 0x07_5F64,
                    table: 0x07_5FA8,
                    outer_head: 0x07_5F6A,
                    refresh_at: 0x07_5F82,
                    refresh_target: REFRESH_PLANE_FG,
                    map_update_at: 0x07_5F90,
                    dma_at: 0x07_5F9A,
                    dma_helper: DMA_HELPERS[1],
                    dbf_at: 0x07_5FA0,
                    dbf_head: 0x07_5F8C,
                    bra_at: 0x07_5FA4,
                    rows: 10,
                    frames: 6,
                    coords: &[(14, 12), (15, 12), (16, 12)],
                    first_op: 60,
                },
                &mut check,
            );
        }
        "Cutscene_SpaceshipSabotage" => {
            // `$07611C/$076122` and `$0761E2..$0761F4`: DestinationMenu window.
            check(
                jsr_target(rom, 0x07_611C) == Some(LOAD_WINDOW_TILES)
                    && jsr_target(rom, 0x07_6122) == Some(DMA_HELPERS[1])
                    && jsr_target(rom, 0x07_61E2) == Some(WIN_UPDATE_CURSOR_UP_DOWN)
                    && jsr_target(rom, 0x07_61EE) == Some(DMA_HELPERS[1])
                    && bra_short_target(rom, 0x07_61F4) == Some(0x07_61CE),
                "sabotage destination menu DMA calls changed",
            );
            check(
                ops.iter().any(|op| {
                    matches!(
                        op,
                        SceneOp::DestinationMenu {
                            mask: DestinationMask::Fixed(0x08),
                            ..
                        }
                    )
                }),
                "DestinationMenu must own $076122/$0761EE",
            );
            // `$076442..$076465`: three restored `Panel_Destroy` + `DMAPlanes_VInt`.
            for (destroy, dma) in [
                (0x07_6442, 0x07_6448),
                (0x07_644E, 0x07_6454),
                (0x07_645A, 0x07_6460),
            ] {
                check(
                    jsr_target(rom, destroy) == Some(PANEL_DESTROY)
                        && jsr_target(rom, dma) == Some(DMA_HELPERS[0]),
                    "sabotage panel teardown DMA sequence changed",
                );
            }
            let teardown = [
                SceneOp::PanelDestroyLast,
                SceneOp::DmaPlanes,
                SceneOp::PanelDestroyLast,
                SceneOp::DmaPlanes,
                SceneOp::PanelDestroyLast,
                SceneOp::DmaPlanes,
                SceneOp::WaitFrames(20),
            ];
            check(
                ops.windows(teardown.len()).any(|w| w == teardown),
                "three PanelDestroyLast/DmaPlanes pairs must precede WaitFrames(20)",
            );
        }
        "Cutscene_CrashLaanding" => {
            check(
                is_inline_dialogue_pair(rom, 0x07_6646),
                "inline RunText/Joypad DMA pair changed",
            );
            check(
                ops.get(19)
                    == Some(&SceneOp::RunDialogue {
                        source: DialogueSource::Entry(DialogueId(3)),
                        window: DialogueWindow::Inline,
                    }),
                "inline dialogue op must own $07664C/$07665C",
            );
            check_table_loop(
                rom,
                ops,
                &TableLoopSpec {
                    lea_at: 0x07_6E10,
                    table: 0x07_6E58,
                    outer_head: 0x07_6E16,
                    refresh_at: 0x07_6E32,
                    refresh_target: REFRESH_PLANE_BG,
                    map_update_at: 0x07_6E40,
                    dma_at: 0x07_6E4A,
                    dma_helper: DMA_HELPERS[2],
                    dbf_at: 0x07_6E50,
                    dbf_head: 0x07_6E3C,
                    bra_at: 0x07_6E54,
                    rows: 5,
                    frames: 6,
                    coords: &[(47, 9), (48, 9), (47, 10), (48, 10)],
                    first_op: 72,
                },
                &mut check,
            );
        }
        "Cutscene_Elsydeon" => {
            for at in [0x07_876C, 0x07_8956] {
                check(
                    is_inline_dialogue_pair(rom, at),
                    "inline RunText/Joypad DMA pair changed",
                );
            }
            let first = ops.windows(5).any(|w| {
                matches!(
                    w,
                    [
                        SceneOp::PanelCreate(0x130),
                        SceneOp::DmaPlanes,
                        SceneOp::WaitFrames(20),
                        SceneOp::SetRenderSpritesInCutscene(true),
                        SceneOp::RunDialogueResume,
                    ]
                )
            });
            let second = ops.windows(4).any(|w| {
                matches!(
                    w,
                    [
                        SceneOp::Presentation(PresentationOp::PaletteRestoreTone { frames: 40 }),
                        SceneOp::WaitFrames(40),
                        SceneOp::SetRenderSpritesInCutscene(true),
                        SceneOp::RunDialogueResume,
                    ]
                )
            });
            check(
                first && second,
                "both inline RunDialogueResume ops must own $078772/$078782 and $07895C/$07896C",
            );
        }
        "Cutscene_Ending" => {
            check(
                jsr_target(rom, 0x07_9E6A) == Some(DMA_HELPERS[0])
                    && jsr_target(rom, 0x07_A210) == Some(DMA_HELPERS[0]),
                "ending credits-assets or finale DMA call changed",
            );
            let assets_dma = ops.windows(3).any(|w| {
                matches!(
                    w,
                    [
                        SceneOp::Presentation(PresentationOp::EndingCreditsAssets { .. }),
                        SceneOp::DmaPlanes,
                        SceneOp::FadeIn,
                    ]
                )
            });
            let finale_dma = ops.windows(3).any(|w| {
                matches!(
                    w,
                    [
                        SceneOp::Presentation(PresentationOp::EndingFinale { .. }),
                        SceneOp::DmaPlanes,
                        SceneOp::WaitForStart,
                    ]
                )
            });
            check(
                assets_dma && finale_dma,
                "ending credits-assets and finale must spend their explicit DmaPlanes frames",
            );
            for (stage, at) in [(1u8, 0x07_9EEE), (2, 0x07_9FAE), (3, 0x07_A066)] {
                check(
                    is_credits_stage_dma_branch(rom, at),
                    "credits stage FadeControl DMA branches changed",
                );
                check(
                    ops.iter().any(|op| {
                        matches!(
                            op,
                            SceneOp::Presentation(PresentationOp::EndingCreditsStage { stage: s, .. })
                                if *s == stage
                        )
                    }),
                    "EndingCreditsStage must own its stage DMA branches",
                );
            }
        }
        "Event_HuntersGuild" => {
            check(
                jsr_target(rom, 0x07_1A50) == Some(RUN_TEXT)
                    && jsr_target(rom, 0x07_1A56) == Some(DMA_HELPERS[1])
                    && jsr_target(rom, 0x07_1B84) == Some(WIN_UPDATE_CURSOR_UP_DOWN)
                    && jsr_target(rom, 0x07_1B8A) == Some(DMA_HELPERS[1])
                    && bra_short_target(rom, 0x07_1B90) == Some(0x07_1B72)
                    && jsr_target(rom, 0x07_1D2C) == Some(WIN_UPDATE_CURSOR_UP_DOWN)
                    && jsr_target(rom, 0x07_1D32) == Some(DMA_HELPERS[1])
                    && bra_short_target(rom, 0x07_1D38) == Some(0x07_1D1A),
                "Hunter's Guild welcome/board DMA calls changed",
            );
            check(
                ops.get(23) == Some(&SceneOp::WaitFrames(1))
                    && ops.contains(&SceneOp::JobBoard(JobBoardStep::Choose))
                    && ops.contains(&SceneOp::JobBoard(JobBoardStep::Linger)),
                "op 23 WaitFrames(1) and JobBoard Choose/Linger must own guild DMAs",
            );
        }
        "Event_GettingOffVehicle" => {
            check(
                jsr_target(rom, 0x06_C006) == Some(DMA_HELPERS[1])
                    && bra_short_target(rom, 0x06_C00C) == Some(0x06_BFFC),
                "GettingOffVehicle notice loop DMA changed",
            );
            check(
                ops.get(7)
                    == Some(&SceneOp::RunDialogue {
                        source: DialogueSource::System(SystemLine::CannotGetOff),
                        window: DialogueWindow::Standard,
                    }),
                "CannotGetOff dialogue op must own $06C006",
            );
        }
        _ => check(false, "no window/credits DMA classification"),
    }
    errors
}

#[cfg(test)]
mod tests;
