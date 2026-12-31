//! Negative controls for `windows_and_credits` (#599): dropping or changing
//! owning dialogue/UI/credits/table ops, adding an unverified wait to #546's
//! Krup refresh gap, or mutating a US ROM call target or back-edge must fail.

use super::super::{SCENES, rom};
use super::problems;
use crate::{PresentationOp, SceneOp};

fn scene(name: &str) -> &'static [SceneOp] {
    SCENES.iter().find(|s| s.name == name).unwrap().ops
}

#[test]
fn windows_and_credits_reject_missing_or_altered_owning_ops() {
    let Some(rom) = rom() else { return };

    // Dropping an inline dialogue op fails.
    let mut alys = scene("Cutscene_AlysWounded").to_vec();
    alys.remove(3);
    assert!(!problems(rom, "Cutscene_AlysWounded", &alys).is_empty());

    // Adding an unverified wait after PsycoWand's #546 Krup refresh gap fails.
    let mut psyco = scene("Cutscene_PsycoWand").to_vec();
    let krup = psyco
        .iter()
        .position(|op| matches!(op, SceneOp::WriteMapChunks { .. }))
        .unwrap();
    psyco.insert(krup + 2, SceneOp::DmaPlanes);
    assert!(
        problems(rom, "Cutscene_PsycoWand", &psyco)
            .iter()
            .any(|p| p.contains("#546"))
    );

    // Changing a ZioDefeated or CrashLaanding table wait policy or count fails.
    let mut zio = scene("Cutscene_ZioDefeated").to_vec();
    zio[37] = SceneOp::WaitFrames(8);
    assert!(!problems(rom, "Cutscene_ZioDefeated", &zio).is_empty());

    let mut crash = scene("Cutscene_CrashLaanding").to_vec();
    crash[73] = SceneOp::Wait(5);
    assert!(!problems(rom, "Cutscene_CrashLaanding", &crash).is_empty());

    // Collapsing SpaceshipSabotage's restored panel teardown back fails.
    let mut sabotage = scene("Cutscene_SpaceshipSabotage").to_vec();
    let first_destroy = sabotage
        .iter()
        .position(|op| matches!(op, SceneOp::PanelDestroyLast))
        .unwrap();
    sabotage.remove(first_destroy + 1);
    assert!(!problems(rom, "Cutscene_SpaceshipSabotage", &sabotage).is_empty());

    // Dropping Ending's restored credits-assets DMA or a credits stage fails.
    let mut ending_no_dma = scene("Cutscene_Ending").to_vec();
    let assets = ending_no_dma
        .iter()
        .position(|op| {
            matches!(
                op,
                SceneOp::Presentation(PresentationOp::EndingCreditsAssets { .. })
            )
        })
        .unwrap();
    ending_no_dma.remove(assets + 1);
    assert!(!problems(rom, "Cutscene_Ending", &ending_no_dma).is_empty());

    let mut ending_no_stage = scene("Cutscene_Ending").to_vec();
    ending_no_stage.retain(|op| {
        !matches!(
            op,
            SceneOp::Presentation(PresentationOp::EndingCreditsStage { stage: 2, .. })
        )
    });
    assert!(!problems(rom, "Cutscene_Ending", &ending_no_stage).is_empty());

    // Changing HuntersGuild op 23 from WaitFrames(1) to map-update Wait(1) fails.
    let mut guild = scene("Event_HuntersGuild").to_vec();
    guild[23] = SceneOp::Wait(1);
    assert!(!problems(rom, "Event_HuntersGuild", &guild).is_empty());

    // Dropping GettingOffVehicle's CannotGetOff dialogue op fails.
    let mut getoff = scene("Event_GettingOffVehicle").to_vec();
    getoff.remove(7);
    assert!(!problems(rom, "Event_GettingOffVehicle", &getoff).is_empty());
}

#[test]
fn windows_and_credits_reject_mutated_rom_loops_and_targets() {
    let Some(rom) = rom() else { return };

    // Mutating Elsydeon's inline poll loop bra.s back-edge fails.
    let mut bad_bra = rom.to_vec();
    bad_bra[0x07_8789] = 0xFE;
    assert!(!problems(&bad_bra, "Cutscene_Elsydeon", scene("Cutscene_Elsydeon")).is_empty());

    // Mutating Ending stage 1's bclr #1 target fails.
    let mut bad_stage = rom.to_vec();
    bad_stage[0x07_9F00] = 0x00;
    bad_stage[0x07_9F01] = 0x02;
    assert!(!problems(&bad_stage, "Cutscene_Ending", scene("Cutscene_Ending")).is_empty());

    // Mutating CrashLaanding's table terminator fails.
    let mut bad_term = rom.to_vec();
    bad_term[0x07_6E6C] = 0x00;
    assert!(
        !problems(
            &bad_term,
            "Cutscene_CrashLaanding",
            scene("Cutscene_CrashLaanding")
        )
        .is_empty()
    );
}
