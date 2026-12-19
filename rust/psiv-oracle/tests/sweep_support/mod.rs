//! Shared helpers for `psiv-oracle` sweep integration tests.

#![allow(
    dead_code,
    reason = "shared test harness; each test binary uses a subset"
)]

use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use psiv_oracle::force::sha256_bytes;
use psiv_oracle::sweep::forced_cases::{CommandResult, utc_now_iso};
use serde_json::{Value, json};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

/// Create a unique disposable directory via `psiv_testkit::scratch_dir`.
pub fn temp_dir(prefix: &str) -> psiv_testkit::TempDir {
    let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let label = format!("{prefix}-{}-{seq}", std::process::id());
    psiv_testkit::scratch_dir(&label)
}

/// Find the flag value immediately following `flag` in `argv`.
pub fn flag_value<'a>(argv: &'a [String], flag: &str) -> Option<&'a str> {
    argv.windows(2)
        .find_map(|pair| (pair[0] == flag).then_some(pair[1].as_str()))
}

/// Construct a synthetic `CommandResult` with the log's SHA-256 recorded.
pub fn make_result(argv: &[String], exit: i32, log: &Path) -> CommandResult {
    let hash = fs::read(log).map(|b| sha256_bytes(&b)).unwrap_or_default();
    CommandResult {
        command: argv.to_vec(),
        exit,
        seconds: 0.0,
        utc: utc_now_iso(),
        log: log.to_string_lossy().into_owned(),
        log_sha256: hash,
    }
}

/// Write minimal `battle/formations.json` and `battle/enemies.json` for sweep tests.
pub fn write_mini_pack(root: &Path, groups: &[(i64, Vec<i64>)]) {
    let battle = root.join("battle");
    fs::create_dir_all(&battle).unwrap();
    let formations = json!({
        "formations": [
            { "id": 5, "enemies": [{ "slot": 1, "enemy_id": 10 }, { "slot": 2, "enemy_id": 10 }] },
            { "id": 6, "enemies": [{ "slot": 1, "enemy_id": 15 }] }
        ],
        "boss_formations": [],
        "encounter_groups": {
            "groups": groups.iter().map(|(g, ids)| json!({
                "group": g,
                "formation_ids": ids,
            })).collect::<Vec<_>>()
        },
        "map_bindings": [
            { "map_id": 7, "map_symbol": "TestCave", "in_table": true, "group": 0, "value": 0 },
            { "map_id": 9, "map_symbol": "TestTown", "in_table": true, "group": null, "value": 255 }
        ],
        "position_grids": [{
            "map": { "id": 0 },
            "columns": 64,
            "rows": 2,
            "cells": [
                std::iter::once(255).chain([255, 255, 1]).chain(std::iter::repeat_n(255, 60)).collect::<Vec<i64>>(),
                std::iter::repeat_n(255, 64).collect::<Vec<i64>>(),
            ]
        }]
    });
    let enemies = json!({
        "enemies": [
            { "id": 10, "symbol": "TestFoe", "hp": 25,
              "ai": { "regular_ability_ids": [2, 2, 2, 2, 2, 2, 2, 2], "conditional_ability_ids": [0, 0, 0, 0] } },
            { "id": 15, "symbol": "OtherFoe", "hp": 261,
              "ai": { "regular_ability_ids": [0, 0, 0, 0, 0, 0, 8, 8], "conditional_ability_ids": [0, 0, 0, 0] } }
        ]
    });
    fs::write(
        battle.join("formations.json"),
        serde_json::to_string(&formations).unwrap(),
    )
    .unwrap();
    fs::write(
        battle.join("enemies.json"),
        serde_json::to_string(&enemies).unwrap(),
    )
    .unwrap();
}

/// Write a minimal `ram_map.json` for sweep tests.
pub fn write_mini_ram_map(path: &Path) {
    let ram_map = json!({
        "fields": [
            { "name": "map_index", "addr": "FFFFEC28", "size": 2, "hex": true },
            { "name": "c1_x_px", "addr": "FFFFC030", "size": 2 },
            { "name": "c1_y_px", "addr": "FFFFC034", "size": 2 },
            { "name": "vehicle_index", "addr": "FFFFF43C", "size": 2, "hex": true },
            { "name": "mota_battle_bg_index", "addr": "FFFFECEF", "size": 1, "hex": true },
            { "name": "rng_hi", "addr": "FFFFEF0C", "size": 2, "hex": true }
        ]
    });
    fs::write(path, serde_json::to_string(&ram_map).unwrap()).unwrap();
}

/// Read JSON from disk with LF normalization.
pub fn read_json(path: &Path) -> Value {
    let text = psiv_oracle::force::read_text_lf(path).unwrap();
    serde_json::from_str(&text).unwrap()
}
