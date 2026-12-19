//! Shared helpers for the `psiv-oracle` fixture integration tests.
//!
//! Ported from the retired Python battle fixture and forced-capture test suites.

#![allow(
    dead_code,
    reason = "shared test harness; each test binary uses a subset"
)]

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::Path;

use psiv_oracle::checks::Row as CsvRow;
use psiv_oracle::fixture::{FixtureMeta, Log, RamMap, RamMapField, load_ram_map, load_rows};
use psiv_testkit::scratch_dir;

pub const M16: u32 = 0xFFFF;
pub const HV: u32 = 0x2292;
pub const FRAME_COUNT: i64 = 0x708F;
pub const SEED: u32 = 0x21E8_17F3;

pub const TRACE_HEADER: &str =
    "frame,call_index_in_frame,pc,hv,frame_count,seed_before,roll,seed_after";

pub const CAPTURE_HEADER: &[&str] = &[
    "# core=Genesis Plus GX v1.7.4 2d7131c region=NTSC",
    "# rom=/home/peter/PSIV/Phantasy Star IV (USA).md size=3145728",
    "# tape=build/lane-evidence/sweep/formation_5E/forced_5E_attack.tape steps=2412 frames=26612",
    "# rng-trace=build/lane-evidence/sweep/formation_5E/capture/forced_5E_attack_rolls.csv",
];

pub fn base_map_fields() -> Vec<RamMapField> {
    let mut fields = Vec::new();
    let hex_base =
        |name: &str| name == "battle_priority" || (name.starts_with("turn_") && name.len() == 7);
    let scalar_names = [
        "frame",
        "battle_actor",
        "battle_priority",
        "battle_exp_total",
        "battle_meseta_total",
        "enemy_count",
        "enemy_ambush_chance",
        "enemy_run_chance",
        "item_drop_rate",
        "dropped_item",
    ];
    for name in scalar_names {
        fields.push(RamMapField {
            name: name.to_owned(),
            hex: hex_base(name),
        });
    }
    for i in 0..18 {
        fields.push(RamMapField {
            name: format!("turn_{i:02}"),
            hex: true,
        });
    }
    let party_suffixes = [
        "level", "hp", "maxhp", "tp", "maxtp", "status", "str", "agi", "agi_bat", "dex", "atk",
        "dfs", "men", "exp",
    ];
    for who in ["chaz", "alys", "hahn"] {
        for suffix in party_suffixes {
            fields.push(RamMapField {
                name: format!("{who}_{suffix}"),
                hex: false,
            });
        }
    }
    let enemy_suffixes = [
        "id", "hp", "maxhp", "status", "str_bat", "men_bat", "dex_bat", "agi_bat", "atk", "dfs",
    ];
    for slot in 1..=4 {
        for suffix in enemy_suffixes {
            fields.push(RamMapField {
                name: format!("e{slot}_{suffix}"),
                hex: suffix == "id" || suffix == "status",
            });
        }
    }
    for i in 0..10 {
        fields.push(RamMapField {
            name: format!("hit_{i:02}"),
            hex: true,
        });
    }
    for i in 0..10 {
        fields.push(RamMapField {
            name: format!("dmg_{i:02}"),
            hex: false,
        });
    }
    fields
}

pub fn forced_map_fields() -> Vec<RamMapField> {
    let mut fields = base_map_fields();
    for slot in 1..=4 {
        fields.push(RamMapField {
            name: format!("e{slot}_ability"),
            hex: true,
        });
    }
    for (name, hex) in [
        ("battle_routine", true),
        ("current_target", true),
        ("vehicle_index", true),
        ("vehicle_fighter_hp", false),
        ("vehicle_land_hp", false),
        ("vehicle_land_max_hp", false),
        ("vehicle_land_skill_mask", false),
        ("vehicle_land_skill1_current", false),
        ("vehicle_land_skill1_max", false),
    ] {
        fields.push(RamMapField {
            name: name.to_owned(),
            hex,
        });
    }
    fields
}

pub fn fields_to_ram_map(fields: &[RamMapField]) -> RamMap {
    fields.iter().map(|f| (f.name.clone(), f.clone())).collect()
}

pub fn ram_map_json(fields: &[RamMapField]) -> String {
    let entries: Vec<serde_json::Value> = fields
        .iter()
        .map(|f| serde_json::json!({ "name": f.name, "hex": f.hex }))
        .collect();
    serde_json::json!({ "fields": entries }).to_string()
}

pub fn trace_row(
    frame: i64,
    index: usize,
    hv: u32,
    frame_count: i64,
    seed_before: u32,
    roll: u16,
) -> CsvRow {
    let mut row = HashMap::new();
    row.insert("frame".to_owned(), frame.to_string());
    row.insert("call_index_in_frame".to_owned(), index.to_string());
    row.insert("pc".to_owned(), "0423A2".to_owned());
    row.insert("hv".to_owned(), format!("{hv:04X}"));
    row.insert("frame_count".to_owned(), frame_count.to_string());
    row.insert("seed_before".to_owned(), format!("{seed_before:08X}"));
    row.insert("roll".to_owned(), format!("{roll:04X}"));
    row.insert("seed_after".to_owned(), format!("{seed_before:08X}"));
    row
}

pub fn cartridge_roll(hv: u32, frame_count: i64, seed_before: u32) -> u16 {
    ((i64::from(hv) + frame_count - i64::from((seed_before >> 16) & M16)) & i64::from(M16)) as u16
}

pub fn trace_low_word_roll(hv: u32, frame_count: i64, seed_before: u32) -> u16 {
    ((i64::from(hv) + frame_count - i64::from(seed_before & M16)) & i64::from(M16)) as u16
}

pub fn build_trace(frames: &[(i64, usize)]) -> Vec<CsvRow> {
    let mut rows = Vec::new();
    for &(frame, count) in frames {
        let hv = HV + frame as u32;
        for index in 0..count {
            rows.push(trace_row(
                frame,
                index,
                hv,
                FRAME_COUNT,
                SEED,
                cartridge_roll(hv, FRAME_COUNT, SEED),
            ));
        }
    }
    rows
}

#[derive(Clone, Debug)]
pub struct RowBuilder {
    pub values: BTreeMap<String, String>,
}

impl RowBuilder {
    pub fn base() -> Self {
        let mut values = BTreeMap::new();
        for (k, v) in [
            ("frame", "1"),
            ("battle_actor", "0"),
            ("battle_priority", "00"),
            ("battle_exp_total", "0"),
            ("battle_meseta_total", "0"),
            ("enemy_count", "0"),
            ("enemy_ambush_chance", "0"),
            ("enemy_run_chance", "0"),
            ("item_drop_rate", "0"),
            ("dropped_item", "0"),
        ] {
            values.insert(k.to_owned(), v.to_owned());
        }
        for i in 0..18 {
            values.insert(format!("turn_{i:02}"), "0000".to_owned());
        }
        for i in 0..10 {
            values.insert(format!("hit_{i:02}"), "FF".to_owned());
            values.insert(format!("dmg_{i:02}"), "0".to_owned());
        }
        for slot in 1..=4 {
            for suffix in [
                "id", "hp", "maxhp", "status", "str_bat", "men_bat", "dex_bat", "agi_bat", "atk",
                "dfs",
            ] {
                values.insert(format!("e{slot}_{suffix}"), "0".to_owned());
            }
        }
        for who in ["alys", "chaz", "hahn"] {
            for (suffix, val) in [
                ("level", "7"),
                ("hp", "53"),
                ("maxhp", "53"),
                ("tp", "40"),
                ("maxtp", "40"),
                ("status", "0"),
                ("str", "12"),
                ("agi", "15"),
                ("agi_bat", "15"),
                ("dex", "13"),
                ("atk", "13"),
                ("dfs", "18"),
                ("men", "12"),
                ("exp", "0"),
            ] {
                values.insert(format!("{who}_{suffix}"), val.to_owned());
            }
        }
        Self { values }
    }

    pub fn forced() -> Self {
        let mut row = Self::base();
        for slot in 1..=4 {
            row.values
                .insert(format!("e{slot}_ability"), "00".to_owned());
        }
        for (k, v) in [
            ("battle_routine", "0000"),
            ("current_target", "0000"),
            ("vehicle_index", "0000"),
            ("vehicle_fighter_hp", "0"),
            ("vehicle_land_hp", "0"),
            ("vehicle_land_max_hp", "0"),
            ("vehicle_land_skill_mask", "0"),
            ("vehicle_land_skill1_current", "0"),
            ("vehicle_land_skill1_max", "0"),
        ] {
            row.values.insert(k.to_owned(), v.to_owned());
        }
        row
    }

    pub fn set(mut self, key: &str, val: impl ToString) -> Self {
        self.values.insert(key.to_owned(), val.to_string());
        self
    }

    pub fn set_many(mut self, overrides: &[(&str, &str)]) -> Self {
        for &(k, v) in overrides {
            self.values.insert(k.to_owned(), v.to_owned());
        }
        self
    }
}

pub struct LogBuilder {
    pub rows: Vec<RowBuilder>,
    pub last: RowBuilder,
}

impl LogBuilder {
    pub fn forced() -> Self {
        Self {
            rows: Vec::new(),
            last: RowBuilder::forced(),
        }
    }

    pub fn frame(&mut self, number: i64, overrides: &[(&str, &str)]) {
        let mut next = self.last.clone();
        next.values.insert("frame".to_owned(), number.to_string());
        for &(k, v) in overrides {
            next.values.insert(k.to_owned(), v.to_owned());
        }
        self.last = next.clone();
        self.rows.push(next);
    }
}

pub fn load_log_via_disk(label: &str, rows: &[RowBuilder], fields: &[RamMapField]) -> Log {
    let dir = scratch_dir(label);
    let header: Vec<String> = fields.iter().map(|f| f.name.clone()).collect();
    let log_path = dir.path().join("log.csv");
    write_csv(&log_path, &["# provenance"], &header, rows);
    let map_path = dir.path().join("ram_map.json");
    fs::write(&map_path, ram_map_json(fields)).unwrap();
    Log::new(
        load_rows(&log_path).unwrap(),
        load_ram_map(&map_path).unwrap(),
    )
    .unwrap()
}

pub fn log_from_rows(rows: Vec<CsvRow>, hex_fields: &[&str]) -> Log {
    let mut map = RamMap::new();
    for key in rows[0].keys() {
        if key != "frame" {
            map.insert(
                key.clone(),
                RamMapField {
                    name: key.clone(),
                    hex: hex_fields.contains(&key.as_str()),
                },
            );
        }
    }
    Log::new(rows, map).unwrap()
}

pub fn make_row(pairs: &[(&str, &str)]) -> CsvRow {
    pairs
        .iter()
        .map(|&(k, v)| (k.to_owned(), v.to_owned()))
        .collect()
}

pub fn write_csv(path: &Path, comments: &[&str], header: &[String], rows: &[RowBuilder]) {
    let mut out = String::new();
    for comment in comments {
        out.push_str(comment);
        out.push('\n');
    }
    out.push_str(&header.join(","));
    out.push('\n');
    for row in rows {
        let vals: Vec<&str> = header
            .iter()
            .map(|col| row.values.get(col).map(String::as_str).unwrap_or(""))
            .collect();
        out.push_str(&vals.join(","));
        out.push('\n');
    }
    fs::write(path, out).unwrap();
}

pub fn default_meta() -> FixtureMeta {
    FixtureMeta {
        tape: "t".to_owned(),
        core: "c".to_owned(),
        patch: "p".to_owned(),
        trace: "x".to_owned(),
        trace_sha256: "0".repeat(64),
        log_sha256: "1".repeat(64),
        trace_header: None,
        log_header: None,
    }
}
