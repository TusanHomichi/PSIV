//! The census's rows: one per retail wait of a censused scene, in scene-file
//! order (#470). The checks that read them are in the parent module.

use super::Claim::{Merged, Missing, Wait, Within};
use super::Retail::{Facing, Frames, Main, Map, MoveStatic, Step};
use super::{OBJECTS, Row, SHIP, frame, own, row};

/// A row whose count is the retail one, with the issue that fixes its
/// updates: a `Wait` for a frame or loop that runs no map updates, or a
/// `Within` a `VInt_Prepare`-only op for a frame that runs the objects.
const fn updates(issue: u32, row: Row) -> Row {
    Row {
        defect: Some(issue),
        exact: true,
        ..row
    }
}

#[rustfmt::skip]
pub(super) const ROWS: &[Row] = &[
    // post_rika_events.rs
    // One loop of `$170 + 1` passes the transcription splits at the door
    // chunk's beat (d7 `$3D`).
    row("Event_MachineCenterAppearing", own(0x06_B514, true, true), Wait(5)),
    row("Event_MachineCenterAppearing", own(0x06_B514, true, true), Wait(7)),
    row("Event_GettingLandRover", Main(0x06_DF08), Wait(3)),
    row("Event_GettingLandRover", Map(0x06_DF2E), Wait(6)),
    // The BG camera's scroll: `RunMapUpdates` and `VInt_Prepare`, no objects.
    row("Event_GettingLandRover", own(0x06_DF52, false, true), Wait(9)),
    row("Event_GettingLandRover", Map(0x06_DF98), Wait(12)),
    row("Event_GettingLandRover", Map(0x06_DFDA), Wait(19)),
    Row { defect: Some(496), ..row("Event_PsycoWandChest", own(0x06_EA4E, true, false), Wait(3)) },
    Row { defect: Some(496), ..row("Event_PsycoWandChest", own(0x06_EA88, true, false), Wait(6)) },
    Row { defect: Some(496), ..row("Event_PsycoWandChest", own(0x06_EAA0, true, false), Wait(8)) },
    row("Event_PsycoWandChest", Map(0x06_EAB6), Missing(496)),
    Row { defect: Some(496), ..row("Event_PsycoWandChest", own(0x06_EB32, true, false), Wait(14)) },
    row("Event_PsycoWandChest", Map(0x06_EB5E), Missing(496)),
    // The beams' own updates run through the `DoMainUpdatesLoop($27)`.
    row("Event_ZioFortBarrier", Main(0x06_ED0C), Within(15)),
    // `Palette_Line_4`'s ramp waits `DoMapUpdateLoop($1D)` between steps.
    row("Event_ZioFortBarrier", Map(0x06_ED62), Within(18)),
    row("Event_ZioFortBarrier", Map(0x06_ED70), Wait(19)),
    row("Event_ZioFortBarrier", Map(0x06_EDBC), Wait(24)),
    row("Event_ZioFortBarrier", Main(0x06_EDEA), Wait(29)),
    row("Event_ZioNurvus", Map(0x06_F2F4), Wait(1)),
    row("Event_ZioNurvus", Map(0x06_F300), Missing(496)),
    row("Event_ZioNurvus", own(0x06_F384, true, true), Wait(6)),
    row("Event_ZioNurvus", Map(0x06_F3A4), Wait(7)),
    row("Event_ZioNurvus", Map(0x06_F3CC), Wait(11)),
    // post_rika_cutscenes.rs
    row("Cutscene_AlysWounded", Map(0x07_4C0E), Wait(8)),
    row("Cutscene_AlysWounded", Map(0x07_4C58), Wait(17)),
    // The sparkle object `$1A0` run to its end: `RunSingleObject`, not the
    // field's object update, and no map updates.
    row("Cutscene_AlysWounded", own(0x07_4DD4, false, false), Missing(502)),
    row("Cutscene_AlysWounded", Map(0x07_4DFC), Missing(502)),
    row("Cutscene_PsycoWand", Map(0x07_5256), Wait(5)),
    row("Cutscene_PsycoWand", Map(0x07_5538), Wait(46)),
    row("Cutscene_PsycoWand", Map(0x07_598A), Wait(107)),
    row("Cutscene_ZioDefeated", Map(0x07_5AC0), Wait(13)),
    row("Cutscene_ZioDefeated", Map(0x07_5B0A), Wait(16)),
    row("Cutscene_ZioDefeated", Map(0x07_5B7E), Wait(25)),
    row("Cutscene_ZioDefeated", Map(0x07_5BFE), Wait(34)),
    // `loc_75EE0` (`loc_75F18`): 10 door-open rows, 8 map-update + DMA frames each.
    row("Cutscene_ZioDefeated", own(0x07_5F18, false, true), Wait(37)),
    row("Cutscene_ZioDefeated", own(0x07_5F18, false, true), Wait(39)),
    row("Cutscene_ZioDefeated", own(0x07_5F18, false, true), Wait(41)),
    row("Cutscene_ZioDefeated", own(0x07_5F18, false, true), Wait(43)),
    row("Cutscene_ZioDefeated", own(0x07_5F18, false, true), Wait(45)),
    row("Cutscene_ZioDefeated", own(0x07_5F18, false, true), Wait(47)),
    row("Cutscene_ZioDefeated", own(0x07_5F18, false, true), Wait(49)),
    row("Cutscene_ZioDefeated", own(0x07_5F18, false, true), Wait(51)),
    row("Cutscene_ZioDefeated", own(0x07_5F18, false, true), Wait(53)),
    row("Cutscene_ZioDefeated", own(0x07_5F18, false, true), Wait(55)),
    row("Cutscene_ZioDefeated", Map(0x07_5C12), Wait(56)),
    row("Cutscene_ZioDefeated", Map(0x07_5C34), Wait(58)),
    // `loc_75F54` (`loc_75F8C`): 10 door-close rows, 6 map-update + DMA frames each.
    row("Cutscene_ZioDefeated", own(0x07_5F8C, false, true), Wait(61)),
    row("Cutscene_ZioDefeated", own(0x07_5F8C, false, true), Wait(63)),
    row("Cutscene_ZioDefeated", own(0x07_5F8C, false, true), Wait(65)),
    row("Cutscene_ZioDefeated", own(0x07_5F8C, false, true), Wait(67)),
    row("Cutscene_ZioDefeated", own(0x07_5F8C, false, true), Wait(69)),
    row("Cutscene_ZioDefeated", own(0x07_5F8C, false, true), Wait(71)),
    row("Cutscene_ZioDefeated", own(0x07_5F8C, false, true), Wait(73)),
    row("Cutscene_ZioDefeated", own(0x07_5F8C, false, true), Wait(75)),
    row("Cutscene_ZioDefeated", own(0x07_5F8C, false, true), Wait(77)),
    row("Cutscene_ZioDefeated", own(0x07_5F8C, false, true), Wait(79)),
    row("Cutscene_ZioDefeated", Map(0x07_5C48), Wait(80)),
    row("Cutscene_ZioDefeated", Map(0x07_5C66), Wait(83)),
    row("Cutscene_ZioDefeated", Map(0x07_5CE4), Wait(96)),
    // post_zio_cutscenes.rs
    // Cutscene_InsideSpaceship: `loc_63BC4`'s flights ([`super::SHARED_CODE`]).
    // The spaceports' takeoff (`loc_64568`) is one loop of `$1A3` passes
    // (`loc_645E6`), split at its three propulsion requests (#629); the other
    // maps' (`loc_6488A`) is `loc_64908`. Each takeoff carries its own copy of
    // the rest of the flight, which the route runs once: the copy after
    // `loc_6488A` is merged.
    row(SHIP, own(0x06_45E6, true, true), Wait(14)),
    row(SHIP, own(0x06_45E6, true, true), Wait(16)),
    row(SHIP, own(0x06_45E6, true, true), Wait(18)),
    row(SHIP, own(0x06_45E6, true, true), Wait(20)),
    row(SHIP, own(0x06_4908, true, true), Wait(26)),
    // Before the planet screen (`:134302`, `:134463`) and after it
    // (`:134306`, `:134467`).
    row(SHIP, Map(0x06_4750), Wait(29)),
    row(SHIP, Map(0x06_49C6), Merged(29)),
    row(SHIP, Map(0x06_4762), Wait(38)),
    row(SHIP, Map(0x06_49D8), Merged(38)),
    // The descent: `$20000` down by `$200` to below zero (`loc_64800`,
    // `loc_64A76`).
    row(SHIP, own(0x06_4800, true, true), Wait(44)),
    row(SHIP, own(0x06_4A76, true, true), Merged(44)),
    row("Cutscene_CrashLaanding", Map(0x07_6734), Wait(40)),
    row("Cutscene_CrashLaanding", Map(0x07_67FE), Wait(52)),
    row("Cutscene_CrashLaanding", Map(0x07_69DC), Wait(65)),
    row("Cutscene_CrashLaanding", Map(0x07_69F2), Wait(67)),
    row("Cutscene_CrashLaanding", Map(0x07_6AD8), Wait(70)),
    // `bsr loc_76E00`: five frames of the wreck, each followed by six passes
    // of `RunMapUpdates` and `DMAPlane_B_VInt`, no objects.
    row("Cutscene_CrashLaanding", own(0x07_6E3C, false, true), Wait(73)),
    row("Cutscene_CrashLaanding", own(0x07_6E3C, false, true), Wait(75)),
    row("Cutscene_CrashLaanding", own(0x07_6E3C, false, true), Wait(77)),
    row("Cutscene_CrashLaanding", own(0x07_6E3C, false, true), Wait(79)),
    row("Cutscene_CrashLaanding", own(0x07_6E3C, false, true), Wait(81)),
    row("Cutscene_CrashLaanding", Map(0x07_6AEC), Wait(82)),
    row("Cutscene_CrashLaanding", Map(0x07_6C14), Wait(102)),
    row("Cutscene_CrashLaanding", Map(0x07_6D58), Wait(124)),
    // The shared `$170 + 1` pass loop the scene calls at `$0771C8`, split at
    // the BG chunk's beat (d7 `$3D`).
    row("Cutscene_Landale", own(0x06_C0A2, true, true), Wait(16)),
    row("Cutscene_Landale", own(0x06_C0A2, true, true), Wait(18)),
    row("Cutscene_DarkForce1Defeated", Map(0x07_71FE), Wait(6)),
    row("Cutscene_DarkForce1Defeated", Map(0x07_720E), Wait(8)),
    // dezo_endgame.rs
    // Repaired (#573): all fifteen `DoMainUpdatesLoop` calls are explicit
    // `WaitMainUpdates` ops and both `Event_StepObject` calls are eight-pass
    // `StepObjectAlongFacing` ops on guards 5 and 6 (map updates without
    // `Field_UpdateObjects`). The closing pan back to `Character_1` after
    // `$0710DE` remains #565.
    row("Event_StrengthTowerTop", Main(0x07_0E60), Wait(1)),
    row("Event_StrengthTowerTop", Main(0x07_0E7C), Wait(4)),
    row("Event_StrengthTowerTop", Main(0x07_0E9E), Wait(6)),
    row("Event_StrengthTowerTop", Main(0x07_0EC0), Wait(8)),
    row("Event_StrengthTowerTop", Main(0x07_0EE2), Wait(10)),
    row("Event_StrengthTowerTop", Main(0x07_0F04), Wait(12)),
    row("Event_StrengthTowerTop", Main(0x07_0F16), Wait(14)),
    row("Event_StrengthTowerTop", Main(0x07_0F28), Wait(16)),
    row("Event_StrengthTowerTop", Main(0x07_0F30), Wait(17)),
    row("Event_StrengthTowerTop", Step(0x07_0F44), Within(18)),
    row("Event_StrengthTowerTop", Step(0x07_0F58), Within(19)),
    row("Event_StrengthTowerTop", Main(0x07_0F60), Wait(20)),
    row("Event_StrengthTowerTop", Main(0x07_0FB4), Wait(22)),
    row("Event_StrengthTowerTop", Main(0x07_100C), Wait(23)),
    row("Event_StrengthTowerTop", Main(0x07_104C), Wait(25)),
    row("Event_StrengthTowerTop", Main(0x07_10B2), Wait(28)),
    row("Event_StrengthTowerTop", Main(0x07_10DE), Wait(29)),
    // Repaired (#573): all sixteen assigned `DoMainUpdatesLoop` calls across
    // both `$2BC` rounds and the `$2B4`/climax beats are explicit
    // `WaitMainUpdates` ops. Facing frame `$07110A` remains #164; the final
    // `$071426` 30-frame wait and closing pan back remain #565.
    row("Event_CourageTowerTop", Facing(0x07_110A), Missing(164)),
    row("Event_CourageTowerTop", Main(0x07_1122), Wait(2)),
    row("Event_CourageTowerTop", Main(0x07_1152), Wait(4)),
    row("Event_CourageTowerTop", Main(0x07_118A), Wait(7)),
    row("Event_CourageTowerTop", Main(0x07_11BA), Wait(9)),
    row("Event_CourageTowerTop", Main(0x07_11F2), Wait(12)),
    row("Event_CourageTowerTop", Main(0x07_11FA), Wait(13)),
    row("Event_CourageTowerTop", Main(0x07_122A), Wait(15)),
    row("Event_CourageTowerTop", Main(0x07_1262), Wait(18)),
    row("Event_CourageTowerTop", Main(0x07_1292), Wait(20)),
    row("Event_CourageTowerTop", Main(0x07_12CA), Wait(23)),
    row("Event_CourageTowerTop", Main(0x07_12D2), Wait(24)),
    row("Event_CourageTowerTop", Main(0x07_1332), Wait(28)),
    row("Event_CourageTowerTop", Main(0x07_139E), Wait(30)),
    row("Event_CourageTowerTop", Main(0x07_13CA), Wait(31)),
    row("Event_CourageTowerTop", Main(0x07_13F0), Wait(32)),
    row("Event_CourageTowerTop", Main(0x07_1414), Wait(34)),
    // The wait before the pan back to `Character_1`.
    row("Event_CourageTowerTop", Main(0x07_1426), Missing(565)),
    // Repaired (#574): `DoMainUpdatesLoop` at `$07160C`/`$071652`/`$0716E8`
    // are explicit `WaitMainUpdates` ops, and the 64-frame restore (`$071636`)
    // plus the Megid branch's tone/restore loops (`$071688`/`$0716B8`/`$071708`)
    // are VInt-only `WaitFrames` ops. Facing calls remain #164.
    row("Event_ReFaze", Map(0x07_1584), Wait(1)),
    row("Event_ReFaze", Facing(0x07_1590), Missing(164)),
    row("Event_ReFaze", Map(0x07_1598), Wait(3)),
    row("Event_ReFaze", Facing(0x07_15A4), Missing(164)),
    row("Event_ReFaze", Map(0x07_15AC), Wait(5)),
    row("Event_ReFaze", Facing(0x07_15C6), Missing(164)),
    row("Event_ReFaze", Map(0x07_15E2), Wait(9)),
    row("Event_ReFaze", Main(0x07_160C), Wait(12)),
    row("Event_ReFaze", Map(0x07_162E), Wait(14)),
    row("Event_ReFaze", own(0x07_1636, false, false), Within(16)),
    row("Event_ReFaze", Main(0x07_1652), Wait(18)),
    row("Event_ReFaze", own(0x07_1688, false, false), Within(25)),
    row("Event_ReFaze", own(0x07_16B8, false, false), Within(27)),
    row("Event_ReFaze", Main(0x07_16E8), Wait(28)),
    row("Event_ReFaze", own(0x07_1708, false, false), Within(32)),
    // Repaired (#574): both guardians' two 40-frame `Pal_IncreaseTone` loops,
    // 10-frame `DoMainUpdatesLoop`, and 40-frame `loc_58666` restore.
    row("Event_DeVarsDefeated", own(0x07_1772, false, false), Within(3)),
    row("Event_DeVarsDefeated", own(0x07_17A8, false, false), Within(5)),
    row("Event_DeVarsDefeated", Main(0x07_17F8), Wait(7)),
    row("Event_DeVarsDefeated", own(0x07_1808, false, false), Within(10)),
    row("Event_SaLewsDefeated", own(0x07_183A, false, false), Within(3)),
    row("Event_SaLewsDefeated", own(0x07_1870, false, false), Within(5)),
    row("Event_SaLewsDefeated", Main(0x07_18BC), Wait(7)),
    row("Event_SaLewsDefeated", own(0x07_18CC, false, false), Within(10)),
    row("Cutscene_BeforeElsydeonCave", Map(0x07_84FC), Wait(5)),
    // Repaired (#576): `Event_MoveObjectStatic` (`$05AA46`, call `$078AAA`)
    // blocks until `$FFFFC340` (`NPCRajaSpaceport`, slot 1) reaches `($1F0,$1B0)`
    // while running `Field_UpdateObjects` and `RunMapUpdates` without moving
    // the camera.
    row("Cutscene_Reunion", MoveStatic(0x07_8AAA), Within(2)),
    row("Cutscene_Reunion", Map(0x07_8AB2), Wait(3)),
    row("Cutscene_Reunion", Map(0x07_8AE4), Wait(10)),
    row("Cutscene_Reunion", Map(0x07_8AF4), Wait(12)),
    row("Cutscene_Reunion", Map(0x07_8BBE), Wait(20)),
    row("Event_AngerTowerTop", Map(0x07_224A), Wait(9)),
    row("Event_AngerTowerAlys", Facing(0x07_14A2), Missing(164)),
    row("Event_AngerTowerAlys", Step(0x07_14D0), Within(2)),
    row("Event_AngerTowerAlys", Step(0x07_1502), Within(3)),
    row("Event_AngerTowerAlys", Step(0x07_1530), Within(4)),
    // Repaired (#575): `loc_78ECE`'s 600-pass `VInt_Prepare`-only loop runs
    // `MapUpdate_TheEdgePart2_PalLine2`, `loc_55D78`, US `$0222` flashes on
    // word 0 + line 2, `SFXID_Tandle` on `d6 == 7`, and `UpdateRNGSeed2`
    // reloads on `d6 == 0`, without `RunMapUpdates`.
    row("Cutscene_ProfoundDarkness", own(0x07_8ED4, false, false), Within(12)),
    // dezo_campaign.rs
    // The `loc_70638` colour-cycle loops run no map updates; `bsr loc_705D6`
    // between the first two adds 71 passes of fade-in with no op.
    row("Event_MeetingLeRoof", Map(0x07_0492), Wait(1)),
    row("Event_MeetingLeRoof", Map(0x07_04A6), Wait(3)),
    // The `loc_70638` colour loops and `loc_705D6`'s fade-in, `VInt_Prepare`
    // only: each waited out by its own palette op (#591).
    row("Event_MeetingLeRoof", own(0x07_0538, false, false), Within(11)),
    row("Event_MeetingLeRoof", own(0x07_05DC, false, false), Within(12)),
    row("Event_MeetingLeRoof", own(0x07_0552, false, false), Within(13)),
    row("Event_MeetingLeRoof", own(0x07_0570, false, false), Within(15)),
    row("Cutscene_LeRoofAgain", Map(0x07_8366), Wait(2)),
    row("Cutscene_LeRoofAgain", own(0x07_83F2, false, false), Within(10)),
    // `jsr loc_705D6` at `$078406`: `Event_MeetingLeRoof`'s fade-in loop.
    row("Cutscene_LeRoofAgain", own(0x07_05DC, false, false), Within(11)),
    row("Cutscene_LeRoofAgain", own(0x07_840E, false, false), Within(12)),
    row("Cutscene_LeRoofAgain", Map(0x07_846C), Wait(21)),
    // Mounted: a frame of map updates after the SFX stop, a bare frame after
    // `Field_BuildSprites`, and a frame with the objects after the dismount,
    // whose object pass is a recorded deviation (#470).
    row("Event_CarnivorousTrees", Map(0x07_078C), Wait(3)),
    row("Event_CarnivorousTrees", frame(0x07_07A0, false), Within(6)),
    updates(OBJECTS, row("Event_CarnivorousTrees", frame(0x07_080C, true), Within(8))),
    row("Event_SavingKyra", Map(0x07_086E), Wait(3)),
    row("Event_SavingKyra", frame(0x07_0882, false), Within(6)),
    updates(OBJECTS, row("Event_SavingKyra", frame(0x07_08EE, true), Within(8))),
    row("Event_SavingKyra", Map(0x07_0912), Wait(12)),
    row("Cutscene_MeetingKyra", Frames(0x07_77E2), Within(11)),
    row("Cutscene_MeetingKyra", Frames(0x07_77FC), Within(14)),
    // Mounted: two bare frames around the music, and one with the objects
    // after the dismount.
    row("Event_EclipseTorchUsed", frame(0x07_01A0, false), Within(3)),
    row("Event_EclipseTorchUsed", frame(0x07_01B4, false), Within(6)),
    updates(OBJECTS, row("Event_EclipseTorchUsed", frame(0x07_0220, true), Within(8))),
    row("Event_EclipseTorchUsed", Map(0x07_0238), Wait(11)),
    // Two white flashes, each 2 frames of map updates and 40 passes of the
    // `loc_58666` restore with neither update.
    row("Event_EclipseTorchUsed", Map(0x07_0266), Wait(15)),
    row("Event_EclipseTorchUsed", own(0x07_0270, false, false), Within(17)),
    row("Event_EclipseTorchUsed", Map(0x07_02A8), Wait(21)),
    row("Event_EclipseTorchUsed", own(0x07_02B2, false, false), Within(23)),
    // After the nine `$338` creations, chunk copy, `$070430` object pass, and
    // `DMAPlane_B_VInt` (`WaitMainUpdates(80)` runs `Field_UpdateObjects` + `RunMapUpdates`).
    row("Event_EclipseTorchUsed", Main(0x07_044C), Wait(41)),
    row("Cutscene_LutzRevelation", Map(0x07_78A0), Wait(1)),
    row("Cutscene_LutzRevelation", Facing(0x07_7944), Missing(164)),
    row("Cutscene_LutzRevelation", Main(0x07_794C), Wait(10)),
    row("Cutscene_LutzRevelation", Facing(0x07_7954), Missing(164)),
    row("Cutscene_LutzRevelation", Main(0x07_795C), Wait(12)),
    row("Cutscene_LutzRevelation", Facing(0x07_7964), Missing(164)),
    row("Cutscene_LutzRevelation", Main(0x07_796C), Wait(14)),
    row("Cutscene_LutzRevelation", Facing(0x07_7974), Missing(164)),
    row("Cutscene_LutzRevelation", Main(0x07_797C), Wait(16)),
    row("Cutscene_LutzRevelation", Facing(0x07_7984), Missing(164)),
    row("Cutscene_LutzRevelation", Main(0x07_798C), Wait(18)),
    row("Cutscene_LutzRevelation", Frames(0x07_79D6), Within(25)),
    // next_arc_followup.rs. `Event_BioPlantAlarm`'s red fades and
    // `Event_LeavingChazHouse` wait nothing else.
    // `Field_BuildSprites` then a bare frame, twice.
    row("Event_GirlsSneakingOut", own(0x06_D4A8, false, false), Within(0)),
    row("Event_GirlsSneakingOut", frame(0x06_D4E2, false), Within(6)),
    row("Event_GirlsSneakingOut", Map(0x06_D52E), Wait(12)),
    row("Event_GirlsSneakingOut", frame(0x06_D580, false), Within(21)),
    row("Event_ChazHouse", Map(0x06_FAA2), Wait(8)),
    row("Cutscene_MeetingRika", Facing(0x07_45FE), Missing(164)),
    row("Cutscene_MeetingRika", frame(0x07_4652, false), Within(13)),
    row("Cutscene_MeetingRika", Map(0x07_46F0), Wait(25)),
    row("Cutscene_MeetingRika", Frames(0x07_4722), Within(32)),
    row("Cutscene_MeetingRika", Frames(0x07_473C), Within(35)),
    row("Cutscene_MeetingRika", Map(0x07_47B2), Wait(48)),
    row("Cutscene_MeetingRika", Facing(0x07_47BE), Missing(164)),
    row("Cutscene_MeetingRika", Map(0x07_47C8), Wait(50)),
    row("Cutscene_MeetingRika", Facing(0x07_47D4), Missing(164)),
    row("Cutscene_MeetingRika", Map(0x07_47DE), Wait(52)),
    row("Cutscene_MeetingRika", Map(0x07_4802), Wait(55)),
    row("Cutscene_MeetingRika", Map(0x07_4820), Wait(59)),
    // `move.w #$3B,d0` and 60 bare `VInt_Prepare`s after the palette words.
    row("Cutscene_MeetingRika", own(0x07_4836, false, false), Within(61)),
    row("Cutscene_MeetingRika", Map(0x07_494C), Wait(77)),
    row("Cutscene_MeetingRika", Facing(0x07_4972), Missing(164)),
    row("Cutscene_MeetingRika", Map(0x07_497C), Wait(80)),
    row("Cutscene_MeetingRika", Facing(0x07_4984), Missing(164)),
    row("Cutscene_MeetingRika", Map(0x07_498E), Wait(82)),
    row("Cutscene_MeetingRika", Facing(0x07_4996), Missing(164)),
    row("Cutscene_MeetingRika", frame(0x07_49DE, false), Within(93)),
    row("Cutscene_MeetingRika", Frames(0x07_4A00), Within(97)),
    row("Cutscene_MeetingRika", Frames(0x07_4A1A), Within(100)),
];
