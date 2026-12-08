//! `battle/levels.json`: the port of `extract_level_progression` in
//! retired `psiv_tools.core` and `build_levels` in [retired battle_pack](https://github.com/TusanHomichi/PSIV/blob/902868b517fd6b8eb0aee15b5dd500623cc7954c/psiv_tools/battle_pack.py).
//! `CharLevelTablePtrs` holds a `(starting level .w, table .l)` pair per
//! character; each table runs `99 - starting level` 22-byte records.
//!
//! The file is `psiv_data::LevelsFile`. The pointer table, each table's
//! offset and record count, and the census have no typed home yet and are
//! laid over it.

use std::collections::BTreeSet;

use psiv_data::{Level, LevelStats, LevelTable, NamedId};
use serde::Serialize;

use super::names::{SKILLS, TECHNIQUES};
use super::range;
use crate::PackError;
use crate::json::Json;
use crate::m68k;
use crate::map_symbols::CHARACTER_SYMBOLS;
use crate::png::hex;
use crate::rom::hex6;

/// `TABLES["level_pointers"]`.
const POINTERS: usize = 0x004074;
const POINTER_BYTES: usize = 6;
const RECORD_BYTES: usize = 22;
const LAST_LEVEL: u16 = 99;

/// `_named_id`: 0 is nothing; otherwise a 1-based index into `names`.
fn named(value: u8, names: &[&str]) -> Option<NamedId> {
    (value != 0).then(|| NamedId {
        id: u16::from(value),
        name: names.get(usize::from(value) - 1).map(|&n| n.to_owned()),
    })
}

/// One 22-byte record.
fn level(record: &[u8], level: u16) -> Level {
    let be16 = |at: usize| u16::from_be_bytes([record[at], record[at + 1]]);
    Level {
        level,
        experience_required: u32::from_be_bytes(record[0..4].try_into().expect("4 bytes")),
        hp: be16(4),
        tp: be16(6),
        stats: LevelStats {
            strength: record[8],
            mental: record[9],
            agility: record[10],
            dexterity: record[11],
        },
        new_technique: named(record[12], &TECHNIQUES),
        new_skill: named(record[13], &SKILLS),
        skill_uses: record[14..22].try_into().expect("8 bytes"),
    }
}

#[derive(Serialize)]
struct LevelTableOut {
    #[serde(flatten)]
    table: LevelTable,
    table_offset: String,
    record_count: u16,
}

/// Typed `battle/levels.json` payload streamed directly through [`crate::write_typed`].
#[derive(Serialize)]
pub struct LevelsOut {
    format_version: u32,
    kind: &'static str,
    pub character_count: u32,
    pub total_records: u32,
    pointer_table: Json,
    characters: Vec<LevelTableOut>,
    pub census: Json,
}

/// The whole file.
pub fn build(rom: &[u8]) -> Result<LevelsOut, PackError> {
    let mut tables = Vec::new();
    let mut table_meta = Vec::new();
    let mut pointer_records = Vec::new();
    for (id, name) in CHARACTER_SYMBOLS.iter().enumerate() {
        let at = POINTERS + id * POINTER_BYTES;
        let starting_level = m68k::w(rom, at)?;
        let table = m68k::l(rom, at + 2)? as usize;
        let count = LAST_LEVEL
            .checked_sub(starting_level)
            .ok_or_else(|| PackError(format!("{name} starts past level {LAST_LEVEL}")))?;
        pointer_records.push(
            Json::object()
                .with("character_id", id)
                .with("character", *name)
                .with("rom_offset", hex6(at))
                .with("starting_level", starting_level)
                .with("table_offset", hex6(table))
                .with("record_count", count)
                .with("raw_hex", hex(&rom[at..at + POINTER_BYTES])),
        );
        let levels = (0..usize::from(count))
            .map(|index| {
                let offset = table + index * RECORD_BYTES;
                let record = rom.get(offset..offset + RECORD_BYTES).ok_or_else(|| {
                    PackError(format!("Level record for {name} runs past end of ROM"))
                })?;
                Ok(level(record, starting_level + index as u16 + 1))
            })
            .collect::<Result<Vec<_>, PackError>>()?;
        tables.push(LevelTable {
            character_id: id as u8,
            character: (*name).to_owned(),
            starting_level,
            levels,
        });
        table_meta.push((hex6(table), count));
    }
    let total: usize = tables.iter().map(|t| t.levels.len()).sum();
    let starting: BTreeSet<u16> = tables.iter().map(|t| t.starting_level).collect();
    let census = Json::object()
        .with("starting_levels", starting.into_iter().collect::<Vec<_>>())
        .with(
            "levels_per_character",
            range(tables.iter().map(|t| t.levels.len() as u64)),
        )
        .with(
            "highest_level",
            tables
                .iter()
                .flat_map(|t| t.levels.iter().map(|l| l.level))
                .max(),
        )
        .with(
            "characters_learning_techniques",
            tables
                .iter()
                .filter(|t| t.levels.iter().any(|l| l.new_technique.is_some()))
                .count(),
        )
        .with(
            "characters_learning_skills",
            tables
                .iter()
                .filter(|t| t.levels.iter().any(|l| l.new_skill.is_some()))
                .count(),
        );
    let character_count = tables.len() as u32;
    let characters = tables
        .into_iter()
        .zip(table_meta)
        .map(|(table, (table_offset, record_count))| LevelTableOut {
            table,
            table_offset,
            record_count,
        })
        .collect();
    Ok(LevelsOut {
        format_version: crate::PACK_FORMAT_VERSION,
        kind: "battle_levels",
        character_count,
        total_records: total as u32,
        pointer_table: Json::object()
            .with("rom_offset", hex6(POINTERS))
            .with("record_size", POINTER_BYTES)
            .with("count", CHARACTER_SYMBOLS.len())
            .with("records", pointer_records),
        characters,
        census,
    })
}

#[cfg(test)]
mod retail_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_record_reads_its_words_bytes_and_names() {
        let mut raw = [0u8; RECORD_BYTES];
        raw[0..4].copy_from_slice(&0x0001_0203u32.to_be_bytes());
        raw[4..6].copy_from_slice(&300u16.to_be_bytes());
        raw[8] = 9;
        raw[12] = 2;
        raw[13] = 54;
        raw[21] = 7;
        let record = level(&raw, 5);
        assert_eq!(record.experience_required, 0x0001_0203);
        assert_eq!(record.hp, 300);
        assert_eq!(record.stats.strength, 9);
        assert_eq!(record.new_technique.unwrap().name.as_deref(), Some("Gifoi"));
        assert_eq!(record.new_skill.unwrap().name.as_deref(), Some("Recover2"));
        assert_eq!(record.skill_uses[7], 7);
    }

    #[test]
    fn zero_is_no_name_and_an_id_past_the_list_has_none() {
        assert!(named(0, &TECHNIQUES).is_none());
        let past = named(41, &TECHNIQUES).unwrap();
        assert_eq!((past.id, past.name), (41, None));
    }
}
