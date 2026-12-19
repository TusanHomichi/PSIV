//! The Zelan-to-Kuran fixtures: forced captures of the status and stat abilities.

use std::process::ExitCode;

use super::arc::entry;
use super::forced_cases::{Case, FIXTURE_ROOT_REL, run_cases};
use crate::host_binary::repo_root;
use crate::paths::join_rel;

/// Repository-relative fixture output directory for `zelan`.
pub const FIXTURES_REL: &str = "rust/psiv-core/src/battle/replay_fixtures/arc_zelan";

/// Every case in the Zelan-to-Kuran capture recipe.
#[must_use]
pub fn entries() -> Vec<Case> {
    vec![
        entry(
            0x9A,
            0,
            8,
            8,
            "THREAD: three CarrionCr (the crawler arm, through enemy_effect)",
            false,
        ),
        entry(0x61, 0, 8, 8, "POISONMIST: two Mistralgec", false),
        entry(0x11E, 0, 8, 8, "SLEEP GAS: three GerotLux", false),
        entry(
            0x124,
            0,
            6,
            1,
            "WARNING: CommndBall between two FloatMine2, before EXPLOSION",
            false,
        ),
        entry(
            0x124,
            2,
            6,
            2,
            "WARNING twice: an ambush, the refilled FloatMine2 acts in round 2",
            false,
        ),
        entry(
            0x170,
            0,
            5,
            1,
            "SHADOWBIND: ChaosSorcr opens with it, before FLAELI",
            false,
        ),
        entry(
            8,
            9,
            3,
            3,
            "SHADOWBIND twice: the sabotage's Chaos Sorcerer, before FLAELI",
            true,
        ),
        entry(9, 0, 3, 1, "Dark Force 1: the latch's first action", true),
    ]
}

/// CLI entry point for `psiv-oracle sweep zelan`.
pub fn run_cli(args: &[String]) -> ExitCode {
    let root = repo_root();
    let list = entries();
    run_cases(
        &list,
        &join_rel(&root, FIXTURE_ROOT_REL).join("arc_zelan"),
        &join_rel(&root, "build/zelan"),
        "The Zelan-to-Kuran fixtures: forced captures of the status and stat abilities.",
        args,
    )
}
