//! The Air Castle fixtures: forced captures of the stretch's enemy abilities.

use std::process::ExitCode;

use serde_json::{Value, json};

use super::forced_cases::{Case, FIXTURE_ROOT_REL, defend, round_with_defend, run_cases};
use crate::host_binary::repo_root;
use crate::paths::join_rel;

pub use super::forced_cases::{capture_argv, extract_argv, seated_in, used_in};

/// Repository-relative fixture output directory for `air_castle`.
pub const FIXTURES_REL: &str = "rust/psiv-core/src/battle/replay_fixtures/air_castle";

fn enduring() -> Value {
    json!({ "hp": 999, "max_hp": 999, "agility": 1 })
}

/// Every case in the Air Castle capture recipe.
#[must_use]
pub fn cases() -> Vec<Case> {
    let mut gra = Case::new(
        "gra",
        "GRA: two DimensWorm, four rounds, three uses",
        Some(0x31),
        4,
    );
    gra.formation = Some(0x167);

    let mut deban = Case::new(
        "deban",
        "DEBAN: two FrostSaber, after the party's physical hits",
        Some(0x2D),
        6,
    );
    deban.formation = Some(0x164);

    let mut dthspell = Case::new(
        "dthspell",
        "DTHSPELL: two Spector, both cast it",
        Some(0x4E),
        6,
    );
    dthspell.keep = Some(3);
    dthspell.formation = Some(0x16D);

    let mut airslash = Case::new(
        "airslash",
        "AIRSLASH: FrostSaber at half HP after two FOIs",
        Some(0x2C),
        4,
    );
    airslash.formation = Some(0x164);
    let mut foi_cmd = serde_json::Map::new();
    foi_cmd.insert(
        "1".to_owned(),
        json!({ "command": "technique", "id": 1, "target": 6 }),
    );
    let foi_round = round_with_defend(foi_cmd, &[2, 3]);
    let def_all = Value::Object(defend(&[1, 2, 3]));
    airslash.script = Some(json!({
        "defaults": { "hp": 999, "max_hp": 999 },
        "party": { "1": { "mental": 30, "agility": 255 } },
        "rounds": [foi_round.clone(), foi_round, def_all.clone(), def_all.clone()],
    }));

    let mut combine = Case::new(
        "combine",
        "COMBINE: one BladeRight falls, its pair becomes TwinArms",
        Some(0x3B),
        3,
    );
    combine.keep = Some(2);
    combine.seated = Some(87);
    combine.formation = Some(0x1BA);
    let mut chaz_atk = serde_json::Map::new();
    chaz_atk.insert("2".to_owned(), json!({ "command": "attack", "target": 6 }));
    combine.script = Some(json!({
        "defaults": { "hp": 999, "max_hp": 999, "agility": 120 },
        "party": { "2": { "attack": 999, "dexterity": 120 } },
        "rounds": [round_with_defend(chaz_atk, &[1, 3]), def_all.clone()],
    }));

    let mut xe_a_thoul = Case::new(
        "xe_a_thoul",
        "GIZAN and THNDRBLAST: the three Xe-A-Thouls after a ZAN",
        Some(0x5C),
        4,
    );
    xe_a_thoul.event = Some(14);
    let mut zan_cmd = serde_json::Map::new();
    zan_cmd.insert(
        "1".to_owned(),
        json!({ "command": "technique", "id": 10, "target": -1 }),
    );
    xe_a_thoul.script = Some(json!({
        "defaults": enduring(),
        "party": { "1": { "mental": 20 } },
        "rounds": [round_with_defend(zan_cmd, &[2, 3]), def_all.clone(), def_all.clone(), def_all],
    }));

    let mut lashiec = Case::new(
        "lashiec",
        "Lashiec: ANOTHRGATE, THNDHALBRT and POSESSION",
        Some(0x60),
        6,
    );
    lashiec.event = Some(16);
    lashiec.script = Some(json!({
        "defaults": {
            "hp": 999, "max_hp": 999, "agility": 1,
            "attack": 500, "defence": 999, "mental_defence": 999
        },
        "rounds": [{
            "1": { "command": "attack", "target": -1 },
            "2": { "command": "attack", "target": 6 },
            "3": { "command": "attack", "target": 6 },
        }],
    }));

    let mut reinforce = Case::new(
        "reinforce",
        "REINFORCE: Lashiec under a quarter of its HP",
        Some(0x62),
        6,
    );
    reinforce.event = Some(16);
    reinforce.script = Some(json!({
        "defaults": {
            "hp": 999, "max_hp": 999, "agility": 1,
            "attack": 500, "dexterity": 120,
            "defence": 999, "mental_defence": 999
        },
        "rounds": [{
            "1": { "command": "attack", "target": -1 },
            "2": { "command": "attack", "target": 6 },
            "3": { "command": "attack", "target": 6 },
        }],
    }));

    let mut dark_force_2 = Case::new(
        "dark_force_2",
        "Dark Force 2: the latch's first action, then its three arms",
        Some(0x64),
        8,
    );
    dark_force_2.event = Some(17);

    vec![
        gra,
        deban,
        dthspell,
        airslash,
        combine,
        xe_a_thoul,
        lashiec,
        reinforce,
        dark_force_2,
    ]
}

/// CLI entry point for `psiv-oracle sweep air-castle`.
pub fn run_cli(args: &[String]) -> ExitCode {
    let root = repo_root();
    let list = cases();
    run_cases(
        &list,
        &join_rel(&root, FIXTURE_ROOT_REL).join("air_castle"),
        &join_rel(&root, "build/air-castle"),
        "The Air Castle fixtures: forced captures of the stretch's enemy abilities.",
        args,
    )
}
