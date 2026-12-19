//! Shared helpers for the `psiv-oracle force` integration tests.
//!
//! Ported from the retired Python `test_oracle_force_battle` and
//! `test_oracle_force_battle_run` test modules.

#![allow(
    dead_code,
    reason = "shared test harness; each test binary uses a subset"
)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use psiv_oracle::checks::Row;
use psiv_oracle::force::{
    FieldLayout, ForceError, OracleRequest, OracleRunner, Pack, Run, ScoutFacts, field_layout,
    read_text_lf, sha256_bytes,
};
use psiv_oracle::tape::{expand_tape, tape_frames};
use serde_json::{Value, json};

pub const BASE_TAPE: &str = "20 R walk\n20 R encounter\n40 . settled\n";

pub const BATTLE_FIRST: i64 = 40;
pub const ENEMIES_LOADED: i64 = 48;
pub const ROUND_FRAMES: &[i64] = &[50, 58, 66];
pub const ENDED: i64 = 60;
pub const PROBE_LOADED: i64 = 201;
pub const PATCH_FRAME: i64 = 47;
pub const PATCHED_SEED: u32 = 0x0011_6A13;
pub const ROTATED_SEED: u32 = 0x8008_6A13;

pub const LOG_COLUMNS: &[&str] = &[
    "frame",
    "game_mode",
    "enemy_count",
    "rng_seed",
    "main_frame_count",
    "turn_00",
    "e1_id",
    "e1_hp",
    "e1_maxhp",
    "e1_ability",
    "e2_id",
    "e2_hp",
    "e2_maxhp",
    "e2_ability",
    "e3_id",
    "e3_hp",
    "e3_maxhp",
    "e3_ability",
    "e4_id",
    "e4_hp",
    "e4_maxhp",
    "e4_ability",
    "chaz_hp",
    "chaz_maxhp",
    "alys_hp",
    "alys_maxhp",
    "hahn_hp",
    "hahn_maxhp",
    "vehicle_index",
    "vehicle_fighter_hp",
    "vehicle_fighter_max_hp",
    "battle_exp_total",
    "battle_meseta_total",
];

pub const TRACE_COLUMNS: &[&str] = &[
    "frame",
    "call_index_in_frame",
    "pc",
    "hv",
    "frame_count",
    "seed_before",
    "roll",
    "seed_after",
];

#[must_use]
pub fn default_formations() -> Value {
    json!([
        {"id": 5, "enemies": [{"slot": 1, "enemy_id": 10}, {"slot": 2, "enemy_id": 10}]},
        {"id": 6, "enemies": [{"slot": 1, "enemy_id": 15}]}
    ])
}

#[must_use]
pub fn default_enemies() -> Value {
    json!([
        {"id": 10, "symbol": "TestFoe", "hp": 25,
         "ai": {"regular_ability_ids": [2,2,2,2,2,2,2,2], "conditional_ability_ids": [0,0,0,0]}},
        {"id": 15, "symbol": "OtherFoe", "hp": 261,
         "ai": {"regular_ability_ids": [0,0,0,0,0,0,8,8], "conditional_ability_ids": [0,0,0,0]}}
    ])
}

#[must_use]
pub fn default_groups() -> BTreeMap<i64, Vec<i64>> {
    let mut map = BTreeMap::new();
    map.insert(0, vec![5; 32]);
    let mut g1 = vec![4; 32];
    g1[2] = 6;
    map.insert(1, g1);
    let mut g2 = vec![5; 20];
    g2.extend(vec![6; 12]);
    map.insert(2, g2);
    map
}

#[must_use]
pub fn default_encounters() -> Value {
    let mut row0 = vec![255_i64; 64];
    row0[3] = 1;
    let row1 = vec![255_i64; 64];
    json!({
        "map_bindings": [
            {"map_id": 7, "map_symbol": "TestCave", "in_table": true, "group": 0, "value": 0},
            {"map_id": 9, "map_symbol": "TestTown", "in_table": true, "group": Value::Null, "value": 255}
        ],
        "position_grids": [
            {"map": {"id": 0}, "columns": 64, "rows": 2, "cells": [row0, row1]}
        ]
    })
}

#[must_use]
pub fn empty_encounters() -> Value {
    json!({
        "map_bindings": [],
        "position_grids": []
    })
}

#[must_use]
pub fn ram_map_fields() -> Vec<Value> {
    vec![
        json!({"name": "map_index", "addr": "FFFFEC28", "size": 2, "hex": true}),
        json!({"name": "c1_x_px", "addr": "FFFFC030", "size": 2}),
        json!({"name": "c1_y_px", "addr": "FFFFC034", "size": 2}),
        json!({"name": "vehicle_index", "addr": "FFFFF43C", "size": 2, "hex": true}),
        json!({"name": "mota_battle_bg_index", "addr": "FFFFECEF", "size": 1, "hex": true}),
        json!({"name": "rng_hi", "addr": "FFFFEF0C", "size": 2, "hex": true}),
    ]
}

#[must_use]
pub fn ram_map_json() -> Value {
    json!({ "fields": ram_map_fields() })
}

#[must_use]
pub fn run_map_json() -> Value {
    let mut fields = ram_map_fields();
    fields.extend([
        json!({"name": "enemy_count", "addr": "FFFF440C", "size": 2}),
        json!({"name": "turn_00", "addr": "FFFFEFB0", "size": 2, "hex": true}),
        json!({"name": "e1_hp", "addr": "FFFF420E", "size": 2}),
        json!({"name": "e1_maxhp", "addr": "FFFF4210", "size": 2}),
        json!({"name": "e2_hp", "addr": "FFFF428E", "size": 2}),
        json!({"name": "e2_maxhp", "addr": "FFFF4290", "size": 2}),
        json!({"name": "e3_hp", "addr": "FFFF430E", "size": 2}),
        json!({"name": "e3_maxhp", "addr": "FFFF4310", "size": 2}),
        json!({"name": "e4_hp", "addr": "FFFF438E", "size": 2}),
        json!({"name": "e4_maxhp", "addr": "FFFF4390", "size": 2}),
        json!({"name": "chaz_hp", "addr": "FFFFF50E", "size": 2}),
        json!({"name": "chaz_maxhp", "addr": "FFFFF510", "size": 2}),
        json!({"name": "alys_hp", "addr": "FFFFF58E", "size": 2}),
        json!({"name": "alys_maxhp", "addr": "FFFFF590", "size": 2}),
        json!({"name": "hahn_hp", "addr": "FFFFF60E", "size": 2}),
        json!({"name": "hahn_maxhp", "addr": "FFFFF610", "size": 2}),
        json!({"name": "vehicle_fighter_hp", "addr": "FFFF470E", "size": 2}),
        json!({"name": "vehicle_fighter_max_hp", "addr": "FFFF4710", "size": 2}),
    ]);
    json!({ "fields": fields })
}

#[must_use]
pub fn default_scout(base_tape: &str) -> ScoutFacts {
    let mut cells = BTreeMap::new();
    cells.insert("map_index".to_owned(), 0x15);
    cells.insert("c1_x_px".to_owned(), 100);
    cells.insert("c1_y_px".to_owned(), 200);
    cells.insert("vehicle_index".to_owned(), 0);
    cells.insert("mota_battle_bg_index".to_owned(), 0);
    ScoutFacts {
        base_tape: base_tape.to_owned(),
        base_sha256: sha256_bytes(BASE_TAPE.as_bytes()),
        battle_first: 40,
        battle_last: 300,
        cells,
        scout_log: None,
        scout_log_sha256: None,
        script_state: None,
    }
}

/// The roll's own arithmetic, written out again from `UpdateRNGSeed2`.
#[must_use]
pub const fn cartridge_roll(hv: u16, frame_count: i64, seed: u32) -> u16 {
    let hi = ((seed >> 16) & 0xFFFF) as i64;
    ((hv as i64 + frame_count - hi) & 0xFFFF) as u16
}

/// The `RNG_Seed` high word that puts the draw on `index`: `(K - index) mod 32`.
#[must_use]
pub const fn cartridge_seed(k: i64, index: i64) -> i64 {
    (k - index).rem_euclid(32)
}

pub fn write_json(path: &Path, doc: &Value) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let mut text = serde_json::to_string_pretty(doc).unwrap();
    text.push('\n');
    fs::write(path, text).unwrap();
}

pub fn write_pack(
    root: &Path,
    groups: &BTreeMap<i64, Vec<i64>>,
    encounters: &Value,
    bosses: &[Value],
) {
    let battle = root.join("battle");
    fs::create_dir_all(&battle).unwrap();
    let group_list: Vec<Value> = groups
        .iter()
        .map(|(&group, ids)| json!({"group": group, "formation_ids": ids}))
        .collect();
    let mut formations_doc = json!({
        "formations": default_formations(),
        "boss_formations": bosses,
        "encounter_groups": { "groups": group_list },
    });
    if let Some(enc_obj) = encounters.as_object() {
        let map = formations_doc.as_object_mut().unwrap();
        for (k, v) in enc_obj {
            map.insert(k.clone(), v.clone());
        }
    }
    write_json(&battle.join("formations.json"), &formations_doc);
    write_json(
        &battle.join("enemies.json"),
        &json!({ "enemies": default_enemies() }),
    );
}

pub fn write_csv(path: &Path, rows: &[Row], columns: &[&str]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let mut out = String::new();
    out.push_str(&columns.join(","));
    out.push('\n');
    for row in rows {
        let line: Vec<&str> = columns
            .iter()
            .map(|c| row.get(*c).map(String::as_str).unwrap_or(""))
            .collect();
        out.push_str(&line.join(","));
        out.push('\n');
    }
    fs::write(path, out).unwrap();
}

#[must_use]
pub fn log_row(frame: i64, pairs: &[(&str, &str)]) -> Row {
    let mut row = Row::new();
    row.insert("frame".to_owned(), frame.to_string());
    for &(k, v) in pairs {
        row.insert(k.to_owned(), v.to_owned());
    }
    row
}

#[must_use]
pub fn trace_row(
    frame: i64,
    index: i64,
    hv: u16,
    frame_count: i64,
    seed_before: u32,
    roll: u16,
) -> Row {
    let hi = (seed_before >> 16) & 0xFFFF;
    let lo = seed_before & 0xFFFF;
    let rotated = (((hi >> 1) | ((hi & 1) << 15)) << 16) | lo;
    let mut row = Row::new();
    row.insert("frame".to_owned(), frame.to_string());
    row.insert("call_index_in_frame".to_owned(), index.to_string());
    row.insert("pc".to_owned(), "0423A2".to_owned());
    row.insert("hv".to_owned(), format!("{hv:04X}"));
    row.insert("frame_count".to_owned(), frame_count.to_string());
    row.insert("seed_before".to_owned(), format!("{seed_before:08X}"));
    row.insert("roll".to_owned(), format!("{roll:04X}"));
    row.insert("seed_after".to_owned(), format!("{rotated:08X}"));
    row
}

/// Hand-built pack + RAM map fixture directory.
pub struct PackFixture {
    pub dir: psiv_testkit::TempDir,
    pub data: PathBuf,
    pub ram_map: PathBuf,
    pub layout: FieldLayout,
    pub pack: Pack,
    pub pack_dir: PathBuf,
}

impl PackFixture {
    #[must_use]
    pub fn new(label: &str) -> Self {
        let dir = psiv_testkit::scratch_dir(label);
        let data = dir.path().join("runtime-pack");
        write_pack(&data, &default_groups(), &default_encounters(), &[]);
        let ram_map = dir.path().join("ram_map.json");
        write_json(&ram_map, &ram_map_json());
        let layout = field_layout(&ram_map).unwrap();
        let pack = Pack::load(&data).unwrap();
        Self {
            dir,
            pack_dir: data.clone(),
            data,
            ram_map,
            layout,
            pack,
        }
    }

    pub fn pack_from(&mut self, groups: &BTreeMap<i64, Vec<i64>>, encounters: &Value) -> Pack {
        let root = self.dir.path().join(format!(
            "pack_{}",
            groups.keys().copied().next().unwrap_or(0)
        ));
        write_pack(&root, groups, encounters, &[]);
        self.pack_dir = root.clone();
        Pack::load(&root).unwrap()
    }
}

/// Configuration for [`FakeOracle`].
#[derive(Clone, Debug)]
pub struct FakeOracleConfig {
    pub probe_ids: (&'static str, &'static str),
    pub probe_party: (&'static str, &'static str, &'static str),
    pub probe_vehicle_hp: &'static str,
    pub frames: i64,
    pub ended: bool,
    pub rounds: usize,
    pub party_all_999: bool,
    pub vehicle_hp: &'static str,
    pub ended_at: Option<i64>,
}

impl Default for FakeOracleConfig {
    fn default() -> Self {
        Self {
            probe_ids: ("10", "10"),
            probe_party: ("53", "25", "21"),
            probe_vehicle_hp: "0",
            frames: 70,
            ended: true,
            rounds: 2,
            party_all_999: false,
            vehicle_hp: "0",
            ended_at: None,
        }
    }
}

/// Recorded call metadata from [`FakeOracle`].
#[derive(Clone, Debug)]
pub struct RecordedCall {
    pub tape: String,
    pub dir: String,
    pub patches: Vec<String>,
}

/// Injectable fake `OracleRunner` matching `WholeRunBase.fake_oracle`.
pub struct FakeOracle {
    pub config: FakeOracleConfig,
    pub calls: Mutex<Vec<RecordedCall>>,
}

impl FakeOracle {
    #[must_use]
    pub fn new(config: FakeOracleConfig) -> Self {
        Self {
            config,
            calls: Mutex::new(Vec::new()),
        }
    }

    pub fn recorded(&self) -> Vec<RecordedCall> {
        self.calls.lock().unwrap().clone()
    }

    fn probe_rows(&self) -> Vec<Row> {
        let mut rows = vec![log_row(
            BATTLE_FIRST,
            &[("game_mode", "0010"), ("enemy_count", "0")],
        )];
        for frame in (BATTLE_FIRST + 1)..231 {
            let built = frame >= PROBE_LOADED;
            rows.push(log_row(
                frame,
                &[
                    ("game_mode", if frame < 230 { "0014" } else { "0004" }),
                    ("enemy_count", if built { "2" } else { "0" }),
                    ("rng_seed", "6EA56A13"),
                    ("main_frame_count", "23931"),
                    ("e1_id", if built { self.config.probe_ids.0 } else { "0" }),
                    ("e1_hp", if built { "25" } else { "0" }),
                    ("e1_maxhp", if built { "25" } else { "0" }),
                    ("e2_id", if built { self.config.probe_ids.1 } else { "0" }),
                    ("e2_hp", if built { "25" } else { "0" }),
                    ("e2_maxhp", if built { "25" } else { "0" }),
                    ("e3_hp", "0"),
                    ("e3_maxhp", "0"),
                    ("e4_hp", "0"),
                    ("e4_maxhp", "0"),
                    ("alys_hp", self.config.probe_party.0),
                    ("chaz_hp", self.config.probe_party.1),
                    ("hahn_hp", self.config.probe_party.2),
                    ("vehicle_fighter_hp", self.config.probe_vehicle_hp),
                    ("vehicle_fighter_max_hp", self.config.probe_vehicle_hp),
                    ("battle_exp_total", "0"),
                    ("battle_meseta_total", "0"),
                ],
            ));
        }
        rows
    }

    fn capture_rows(&self, frames: i64) -> Vec<Row> {
        let end = self.config.ended_at.unwrap_or(ENDED);
        let (alys_hp, alys_max, chaz_hp, chaz_max, hahn_hp, hahn_max) = if self.config.party_all_999
        {
            ("999", "999", "999", "999", "999", "999")
        } else {
            ("25", "25", "53", "53", "21", "21")
        };
        let mut rows = vec![log_row(
            BATTLE_FIRST,
            &[("game_mode", "0010"), ("enemy_count", "0")],
        )];
        for frame in (BATTLE_FIRST + 1)..=frames {
            let built = frame >= ENEMIES_LOADED;
            let over = self.config.ended && frame >= end;
            let hp = if over { "65486" } else { "25" };
            let rounds_slice = &ROUND_FRAMES[..self.config.rounds.min(ROUND_FRAMES.len())];
            let turns = rounds_slice.iter().filter(|&&start| frame >= start).count();
            let seed = if frame < PATCH_FRAME {
                "6EA56A13".to_owned()
            } else if frame == PATCH_FRAME {
                format!("{PATCHED_SEED:08X}")
            } else {
                format!("{ROTATED_SEED:08X}")
            };
            let turn_s = format!("{turns:04X}");
            rows.push(log_row(
                frame,
                &[
                    (
                        "game_mode",
                        if self.config.ended && frame > end {
                            "000C"
                        } else {
                            "0014"
                        },
                    ),
                    ("enemy_count", if built { "2" } else { "0" }),
                    ("rng_seed", &seed),
                    ("main_frame_count", "23931"),
                    ("turn_00", &turn_s),
                    ("e1_id", if built { "10" } else { "0" }),
                    ("e1_hp", if built { hp } else { "0" }),
                    ("e1_maxhp", if built { "25" } else { "0" }),
                    ("e2_id", if built { "10" } else { "0" }),
                    ("e2_hp", if built { hp } else { "0" }),
                    ("e2_maxhp", if built { "25" } else { "0" }),
                    ("e3_hp", "0"),
                    ("e3_maxhp", "0"),
                    ("e4_hp", "0"),
                    ("e4_maxhp", "0"),
                    ("e1_ability", if over { "02" } else { "00" }),
                    ("e2_ability", if frame >= 52 { "02" } else { "00" }),
                    ("e3_ability", "00"),
                    ("e4_ability", "00"),
                    ("alys_hp", alys_hp),
                    ("alys_maxhp", alys_max),
                    ("chaz_hp", chaz_hp),
                    ("chaz_maxhp", chaz_max),
                    ("hahn_hp", hahn_hp),
                    ("hahn_maxhp", hahn_max),
                    ("vehicle_fighter_hp", self.config.vehicle_hp),
                    ("vehicle_fighter_max_hp", self.config.vehicle_hp),
                    ("battle_exp_total", if over { "48" } else { "0" }),
                    ("battle_meseta_total", if over { "12" } else { "0" }),
                ],
            ));
        }
        rows
    }
}

impl OracleRunner for FakeOracle {
    fn run(&self, request: &OracleRequest) -> Result<Run, ForceError> {
        let dir_name = request
            .out_dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_owned();
        self.calls.lock().unwrap().push(RecordedCall {
            tape: request.tape.to_string_lossy().into_owned(),
            dir: dir_name.clone(),
            patches: request.patches.clone(),
        });
        fs::create_dir_all(&request.out_dir).unwrap();
        let log = request.out_dir.join(format!("{}.csv", request.stem));
        let trace = request.out_dir.join(format!("{}_rolls.csv", request.stem));
        if dir_name == "probe" {
            write_csv(&log, &self.probe_rows(), LOG_COLUMNS);
            write_csv(
                &trace,
                &[trace_row(48, 0, 0x293E, 23931, 0x6EA5_6A13, 0x1805)],
                TRACE_COLUMNS,
            );
        } else {
            let text = read_text_lf(&request.tape)?;
            let length = tape_frames(&expand_tape(&text).map_err(ForceError)?);
            write_csv(
                &log,
                &self.capture_rows(self.config.frames.min(length)),
                LOG_COLUMNS,
            );
            write_csv(
                &trace,
                &[trace_row(
                    48,
                    0,
                    0x293E,
                    23931,
                    PATCHED_SEED,
                    cartridge_roll(0x293E, 23931, PATCHED_SEED),
                )],
                TRACE_COLUMNS,
            );
        }
        Ok(Run {
            log,
            trace,
            stderr: String::new(),
            status: 0,
        })
    }
}

/// Panic runner ensuring no oracle run is invoked.
pub struct PanicOracleRunner;

impl OracleRunner for PanicOracleRunner {
    fn run(&self, request: &OracleRequest) -> Result<Run, ForceError> {
        panic!("unexpected oracle run in {:?}", request.out_dir);
    }
}

/// Whole-run test harness matching `WholeRunBase`.
pub struct WholeRunFixture {
    pub pack_fixture: PackFixture,
    pub out: PathBuf,
    pub tape: PathBuf,
    pub scout: PathBuf,
}

impl WholeRunFixture {
    #[must_use]
    pub fn new(label: &str) -> Self {
        let mut pack_fixture = PackFixture::new(label);
        let ram_map = pack_fixture.dir.path().join("run_map.json");
        write_json(&ram_map, &run_map_json());
        let layout = field_layout(&ram_map).unwrap();
        pack_fixture.ram_map = ram_map;
        pack_fixture.layout = layout;
        let out = pack_fixture.dir.path().join("out");
        let tape = pack_fixture.dir.path().join("base.tape");
        fs::write(&tape, BASE_TAPE).unwrap();
        let scout = out.join("scout.json");
        Self {
            pack_fixture,
            out,
            tape,
            scout,
        }
    }

    pub fn write_scout_cache(&self) {
        fs::create_dir_all(&self.out).unwrap();
        let facts = default_scout(&self.tape.to_string_lossy());
        let val = serde_json::to_value(&facts).unwrap();
        write_json(&self.scout, &val);
    }

    #[must_use]
    pub fn argv(&self, extra: &[&str]) -> Vec<String> {
        let mut args = vec![
            "--formation".to_owned(),
            "5".to_owned(),
            "--out".to_owned(),
            self.out.to_string_lossy().into_owned(),
            "--base-tape".to_owned(),
            self.tape.to_string_lossy().into_owned(),
            "--data-dir".to_owned(),
            self.pack_fixture.pack_dir.to_string_lossy().into_owned(),
            "--ram-map".to_owned(),
            self.pack_fixture.ram_map.to_string_lossy().into_owned(),
            "--scout".to_owned(),
            self.scout.to_string_lossy().into_owned(),
        ];
        args.extend(extra.iter().map(|&s| s.to_owned()));
        args
    }

    #[must_use]
    pub fn read_report(&self) -> Value {
        let text = fs::read_to_string(self.out.join("report.json")).unwrap();
        serde_json::from_str(&text).unwrap()
    }
}
