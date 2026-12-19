//! The Motavia status/stat capture recipe, using the shared case runner.

use std::process::ExitCode;

use super::forced_cases::{Case, FIXTURE_ROOT_REL, run_cases};
use crate::host_binary::repo_root;
use crate::paths::join_rel;

/// Repository-relative fixture output directory for `arc`.
pub const FIXTURES_REL: &str = "rust/psiv-core/src/battle/replay_fixtures/arc_motavia";

/// Declare a legacy arc capture in the common `Case` format.
#[must_use]
pub fn entry(
    formation: i64,
    delay: i64,
    capture_rounds: i64,
    rounds: i64,
    note: &str,
    event: bool,
) -> Case {
    let name = if event {
        format!("event_{formation:02X}_d{delay}")
    } else {
        format!("formation_{formation:X}_d{delay}")
    };
    let mut case = Case::new(name, note, None, capture_rounds);
    case.keep = Some(rounds);
    if event {
        case.event = Some(formation);
    } else {
        case.formation = Some(formation);
    }
    case.delay = delay;
    case.augment_cells = true;
    case
}

/// Every case in the Motavia arc recipe.
#[must_use]
pub fn entries() -> Vec<Case> {
    vec![
        entry(
            0xD7,
            0,
            8,
            8,
            "VOICE: FlyScreamr x3; the party is paralyzed and loses",
            false,
        ),
        entry(
            0xD5,
            0,
            8,
            8,
            "VOICE: one FlyScreamr; sleepers wake on the round-end roll",
            false,
        ),
        entry(
            0xD6,
            0,
            8,
            8,
            "VOICE: two FlyScreamr; wake rolls, a repeat on a sleeper",
            false,
        ),
        entry(
            0xD6,
            1,
            8,
            6,
            "VOICE: two FlyScreamr, a second shift of the same fight",
            false,
        ),
        entry(
            0x100,
            0,
            10,
            10,
            "STASISBALL: Blauzen; two landings and one skipped target",
            false,
        ),
        entry(0x1A3, 0, 8, 8, "STASISBALL: Goldine; three landings", false),
        entry(
            0x1A5,
            5,
            8,
            1,
            "STASISBALL: LifeDeletr, before its MICROMISSL",
            false,
        ),
        entry(0x119, 0, 12, 3, "SEALS, DORAN, SEALS: Greneris", false),
        entry(0x119, 2, 6, 3, "SEALS, GELUN, DORAN: Greneris", false),
        entry(
            0x119,
            8,
            8,
            3,
            "VOL kills, RIMIT sleeps, DORAN: Greneris",
            false,
        ),
        entry(0x1C6, 0, 8, 8, "VOL: two BloodSaber kill the party", false),
        entry(
            0x1C6,
            1,
            8,
            3,
            "VOL: two BloodSaber, three kills in three rounds",
            false,
        ),
        entry(
            0x1E1,
            0,
            8,
            1,
            "VOL: SoldrFiend (a miss), before BLADESHINE",
            false,
        ),
        entry(0xFB, 1, 8, 3, "EVIL EYE: two Haunt; the party wins", false),
        entry(
            0xFB,
            2,
            8,
            3,
            "EVIL EYE: two Haunt, a second shift of the same fight",
            false,
        ),
        entry(
            0x16D,
            1,
            8,
            2,
            "EVIL EYE: two Spector, before CORRSION",
            false,
        ),
        entry(0x12E, 10, 8, 2, "RIMIT: two TechPlant, before GIZAN", false),
        entry(
            0x12E,
            12,
            8,
            2,
            "RIMIT: two TechPlant, a second shift of the same fight",
            false,
        ),
        entry(0xD8, 0, 10, 10, "DEBAN then its guard: ShadowSabr", false),
        entry(
            0xD2,
            2,
            8,
            8,
            "Fusion: two Zol slugs become a MetaSlug",
            false,
        ),
        entry(
            0x116,
            2,
            8,
            8,
            "GIRES: TechMaster beside a ZiosGuard",
            false,
        ),
    ]
}

/// CLI entry point for `psiv-oracle sweep arc`.
pub fn run_cli(args: &[String]) -> ExitCode {
    let root = repo_root();
    let list = entries();
    run_cases(
        &list,
        &join_rel(&root, FIXTURE_ROOT_REL).join("arc_motavia"),
        &join_rel(&root, "build/arc"),
        "The Motavia status/stat capture recipe, using the shared case runner.",
        args,
    )
}
