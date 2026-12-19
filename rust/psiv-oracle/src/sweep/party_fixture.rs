//! Declared party fixtures and independent stock-capture validation.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde_json::Value;

use crate::force::script::party_state;
use crate::force::sha256;

/// `Character_Stats` 16-bit word field offsets (`ps4.constants.asm:34-73`).
pub const WORDS: &[(&str, usize)] = &[
    ("profession", 6),
    ("level", 8),
    ("hp", 14),
    ("max_hp", 16),
    ("tp", 18),
    ("max_tp", 20),
    ("attack", 36),
    ("defence", 40),
    ("mental_defence", 44),
];

/// `Character_Stats` 8-bit byte field offsets (`ps4.constants.asm:34-73`).
pub const BYTES: &[(&str, usize)] = &[
    ("status", 22),
    ("strength", 24),
    ("mental", 27),
    ("agility", 30),
    ("dexterity", 33),
];

fn lookup_field(table: &[(&str, usize)], key: &str) -> Option<usize> {
    table
        .iter()
        .find_map(|&(name, offset)| (name == key).then_some(offset))
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn parse_strict_int(value: &Value) -> Option<i64> {
    if value.is_boolean() {
        return None;
    }
    value.as_i64()
}

/// Build stock-host 64-byte-bounded `--ram-patch` specs for a declared party
/// fixture case.
pub fn patches(case: &Value, raw: &[u8], frame: i64) -> Result<Vec<String>, String> {
    let mut result = Vec::new();
    let mut working = raw.to_vec();

    if let Some(inventory_val) = case.get("inventory") {
        let Some(items) = inventory_val.as_array() else {
            return Err("inventory fixture needs at most 40 item bytes".to_owned());
        };
        if items.len() > 40 {
            return Err("inventory fixture needs at most 40 item bytes".to_owned());
        }
        let mut contents = [0u8; 40];
        for (i, item) in items.iter().enumerate() {
            let Some(n) = parse_strict_int(item) else {
                return Err("inventory fixture needs at most 40 item bytes".to_owned());
            };
            if !(0..=255).contains(&n) {
                return Err("inventory fixture needs at most 40 item bytes".to_owned());
            }
            contents[i] = n as u8;
        }
        // Inventory, ps4.constants.asm:2381 ($FFFFF410), 40 byte slots.
        result.push(format!("{frame}:FFFFF410:{}", hex_lower(&contents)));
    }

    if let Some(chars_val) = case.get("characters") {
        let Some(chars) = chars_val.as_array() else {
            return Err("capture needs three distinct character ids 0..10".to_owned());
        };
        if chars.len() != 3 {
            return Err("capture needs three distinct character ids 0..10".to_owned());
        }
        let mut parsed = Vec::with_capacity(3);
        let mut unique = BTreeSet::new();
        for c in chars {
            let Some(n) = parse_strict_int(c) else {
                return Err("capture needs three distinct character ids 0..10".to_owned());
            };
            if !(0..=10).contains(&n) || !unique.insert(n as u8) {
                return Err("capture needs three distinct character ids 0..10".to_owned());
            }
            parsed.push(n as u8);
        }
        if working.len() < 0xF40F {
            return Err(
                "script state must be the host's 65536-byte big-endian RAM dump".to_owned(),
            );
        }
        working[0xF40A..0xF40D].copy_from_slice(&parsed);
        working[0xF40D] = 0xFF;
        working[0xF40E] = 0xFF;
        result.push(format!(
            "{frame}:FFFFF40A:{}",
            hex_lower(&working[0xF40A..0xF40F])
        ));
    }

    let party = party_state(&working).map_err(|err| err.to_string())?;
    let mut needed_tech: BTreeMap<i64, Vec<u8>> = party.keys().map(|&s| (s, Vec::new())).collect();
    let mut needed_skill: BTreeMap<i64, Vec<u8>> = party.keys().map(|&s| (s, Vec::new())).collect();

    let party_slots: BTreeSet<i64> = party.keys().copied().collect();
    let rounds = case
        .get("rounds")
        .and_then(Value::as_array)
        .ok_or_else(|| "case needs a 'rounds' array".to_owned())?;
    for commands_val in rounds {
        let Some(commands) = commands_val.as_object() else {
            return Err("case round commands must be an object".to_owned());
        };
        let mut round_slots = BTreeSet::new();
        for key in commands.keys() {
            let slot = key
                .parse::<i64>()
                .map_err(|_| "case commands must name every occupied party slot".to_owned())?;
            round_slots.insert(slot);
        }
        if round_slots != party_slots {
            return Err("case commands must name every occupied party slot".to_owned());
        }
        for (slot_str, command) in commands {
            let slot = slot_str.parse::<i64>().unwrap();
            let kind = command
                .get("command")
                .and_then(Value::as_str)
                .ok_or_else(|| "command missing 'command' string".to_owned())?;
            if kind == "technique" || kind == "skill" {
                let id = command
                    .get("id")
                    .and_then(parse_strict_int)
                    .ok_or_else(|| format!("{kind} command missing integer 'id'"))?;
                if !(0..=255).contains(&id) {
                    return Err(format!("ability id out of byte range: {id}"));
                }
                let list = if kind == "technique" {
                    needed_tech.get_mut(&slot).unwrap()
                } else {
                    needed_skill.get_mut(&slot).unwrap()
                };
                if !list.contains(&(id as u8)) {
                    list.push(id as u8);
                }
            }
        }
    }

    let defaults = case.get("defaults").and_then(Value::as_object);
    let per_slot = case.get("party").and_then(Value::as_object);
    for (&slot, member) in &party {
        let start = 0xF500 + (member.character as usize) * 0x80;
        let mut record = working[start..start + 0x80].to_vec();
        let mut settings: BTreeMap<String, i64> = BTreeMap::new();
        if let Some(defs) = defaults {
            for (k, v) in defs {
                let n = parse_strict_int(v)
                    .ok_or_else(|| format!("party field {k} must be an integer"))?;
                settings.insert(k.clone(), n);
            }
        }
        if let Some(overrides) = per_slot
            .and_then(|map| map.get(&slot.to_string()))
            .and_then(Value::as_object)
        {
            for (k, v) in overrides {
                let n = parse_strict_int(v)
                    .ok_or_else(|| format!("party field {k} must be an integer"))?;
                settings.insert(k.clone(), n);
            }
        }
        for (key, value) in settings {
            if let Some(offset) = lookup_field(WORDS, &key) {
                if !(0..=0xFFFF).contains(&value) {
                    return Err(format!("party field {key} value {value} out of u16 range"));
                }
                record[offset..offset + 2].copy_from_slice(&(value as u16).to_be_bytes());
            } else if let Some(offset) = lookup_field(BYTES, &key) {
                if !(0..=0xFF).contains(&value) {
                    return Err(format!("party field {key} value {value} out of u8 range"));
                }
                let byte = value as u8;
                record[offset] = byte;
                if matches!(
                    key.as_str(),
                    "strength" | "mental" | "agility" | "dexterity"
                ) {
                    // Each byte stat has base, modified and battle copies;
                    // FillBattleStats copies modified into battle (ps4.asm:11272-11290).
                    record[offset..offset + 3].copy_from_slice(&[byte, byte, byte]);
                }
            } else {
                return Err(format!("unknown party field {key}"));
            }
        }

        for (kind, ids, offset, count) in [
            ("technique", &needed_tech[&slot], 0x52_usize, 16_usize),
            ("skill", &needed_skill[&slot], 0x62_usize, 8_usize),
        ] {
            if ids.len() > count {
                return Err(format!("fighter {slot} needs too many {kind}s: {ids:?}"));
            }
            record[offset..offset + count].fill(0);
            record[offset..offset + ids.len()].copy_from_slice(ids);
        }
        for index in 0..8 {
            // Generous explicit resources permit a bounded sequence; the
            // observed start record and round state prove actual payment.
            record[0x6A + 2 * index] = 9;
            record[0x6B + 2 * index] = 9;
        }
        // The stock host bounds each patch to 64 bytes.
        for offset in [0_usize, 64_usize] {
            result.push(format!(
                "{frame}:FFFF{:04X}:{}",
                start + offset,
                hex_lower(&record[offset..offset + 64])
            ));
        }
    }
    Ok(result)
}

/// Party technique/skill actions that actually executed in `fixture`.
#[must_use]
pub fn executed(fixture: &Value) -> BTreeSet<(String, i64)> {
    let mut found = BTreeSet::new();
    let Some(rounds) = fixture.get("rounds").and_then(Value::as_array) else {
        return found;
    };
    for round in rounds {
        let Some(actions) = round.get("actions").and_then(Value::as_array) else {
            continue;
        };
        for action in actions {
            let Some(actor) = action.get("actor").and_then(Value::as_i64) else {
                continue;
            };
            let Some(kind) = action.get("kind").and_then(Value::as_str) else {
                continue;
            };
            let Some(ability) = action.get("ability").and_then(Value::as_i64) else {
                continue;
            };
            if actor <= 5 && (kind == "technique" || kind == "skill") {
                found.insert((kind.to_owned(), ability));
            }
        }
    }
    found
}

/// Fail unless every technique/skill requested by `case["rounds"]` actually
/// executed in `fixture`.
pub fn require_executed(case: &Value, fixture: &Value) -> Result<(), String> {
    let mut wanted = BTreeSet::new();
    let rounds = case
        .get("rounds")
        .and_then(Value::as_array)
        .ok_or_else(|| "case needs a 'rounds' array".to_owned())?;
    for round in rounds {
        let Some(map) = round.as_object() else {
            continue;
        };
        for cmd in map.values() {
            let Some(kind) = cmd.get("command").and_then(Value::as_str) else {
                continue;
            };
            if kind == "technique" || kind == "skill" {
                let id = cmd
                    .get("id")
                    .and_then(parse_strict_int)
                    .ok_or_else(|| format!("{kind} command missing integer 'id'"))?;
                wanted.insert((kind.to_owned(), id));
            }
        }
    }
    let done = executed(fixture);
    let missing: Vec<_> = wanted.difference(&done).collect();
    if !missing.is_empty() {
        return Err(format!("selected abilities did not execute: {missing:?}"));
    }
    Ok(())
}

/// A resumed extraction must still have both independent stock runs matching
/// their recorded hashes.
pub fn verify_report(report: &Value) -> Result<(), String> {
    for key in ["trace", "log", "rerun_log", "start_ram", "party_script"] {
        let path_str = report
            .get(key)
            .and_then(Value::as_str)
            .ok_or_else(|| format!("report missing {key}"))?;
        let hash_key = format!("{key}_sha256");
        let expected = report
            .get(&hash_key)
            .and_then(Value::as_str)
            .ok_or_else(|| format!("report missing {hash_key}"))?;
        let actual = sha256(Path::new(path_str)).map_err(|err| err.to_string())?;
        if actual != expected {
            return Err(format!("capture {key} hash changed: {path_str}"));
        }
    }
    if report.get("log_sha256").and_then(Value::as_str)
        != report.get("rerun_log_sha256").and_then(Value::as_str)
    {
        return Err("stock capture and verification logs differ".to_owned());
    }
    Ok(())
}
