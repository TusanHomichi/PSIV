//! Early event bosses, captured through scripted party menus.

use std::process::ExitCode;

use serde_json::{Value, json};

use super::forced_cases::{Case, FIXTURE_ROOT_REL, defend, round_with_defend, run_cases};
use crate::host_binary::repo_root;
use crate::paths::join_rel;

/// Repository-relative fixture output directory for `event_bosses`.
pub const FIXTURES_REL: &str = "rust/psiv-core/src/battle/replay_fixtures/event_bosses";

/// Every case in the early event-boss recipe.
#[must_use]
pub fn cases() -> Vec<Case> {
    let def_all = Value::Object(defend(&[1, 2, 3]));

    let mut zio_psycho = Case::new(
        "zio_psycho",
        "Zio: Psycho Wand through the item menu, then CORRSION",
        Some(0x4D),
        6,
    );
    zio_psycho.event = Some(6);
    let mut item_cmd = serde_json::Map::new();
    item_cmd.insert(
        "1".to_owned(),
        json!({ "command": "item", "id": 0x39, "target": -1 }),
    );
    zio_psycho.script = Some(json!({
        "defaults": { "hp": 999, "max_hp": 999, "agility": 1 },
        "inventory": [0x39],
        "rounds": [round_with_defend(item_cmd, &[2, 3]), def_all.clone()],
    }));

    let mut juza = Case::new(
        "juza",
        "Juza: ZAN and FORCEFLASH with a defending party",
        Some(0x47),
        16,
    );
    juza.event = Some(3);
    juza.also = vec![0x56];
    juza.repeats = 1800;
    juza.script = Some(json!({
        "defaults": {
            "hp": 999, "max_hp": 999, "agility": 1,
            "defence": 999, "mental_defence": 999
        },
        "rounds": [def_all.clone()],
    }));

    let mut zio_phases = Case::new(
        "zio_phases",
        "Zio: barrier, nightmare, then BLACK WAVE",
        Some(0x6B),
        3,
    );
    zio_phases.event = Some(6);
    zio_phases.also = vec![0x53, 0x54];
    zio_phases.script = Some(json!({
        "defaults": { "hp": 999, "max_hp": 999, "agility": 1 },
        "rounds": [def_all],
    }));

    vec![zio_psycho, juza, zio_phases]
}

/// CLI entry point for `psiv-oracle sweep event-bosses`.
pub fn run_cli(args: &[String]) -> ExitCode {
    let root = repo_root();
    let list = cases();
    run_cases(
        &list,
        &join_rel(&root, FIXTURE_ROOT_REL).join("event_bosses"),
        &join_rel(&root, "build/event-bosses"),
        "Early event bosses, captured through scripted party menus.",
        args,
    )
}
