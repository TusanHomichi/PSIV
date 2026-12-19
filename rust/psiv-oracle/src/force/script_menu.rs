//! Read the cartridge's live list and cursor; expand a command to joypad presses.
//!
//! Direct port of `oracle/force/script_menu.py`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::errors::ForceError;
use super::runs::GROUPS;
use super::script::{AbilityDefinitions, Command, PartyMemberState};
use crate::checks::Row;
use crate::tape::{PRESS_FRAMES, RELEASE_FRAMES, Step};

/// Horizontal strip index for each command name.
pub fn command_index(kind: &str) -> Result<i64, ForceError> {
    match kind {
        "attack" => Ok(0),
        "technique" => Ok(1),
        "skill" => Ok(2),
        "item" => Ok(3),
        "defend" => Ok(4),
        other => Err(ForceError(format!("unknown command {other:?}"))),
    }
}

/// `(kind, list_addr, count, stride, cursor_addr)` for list-window routines.
pub const LIST_MENU: &[(i64, &str, u16, usize, u16, u16)] = &[
    (0x08, "technique", 0x412E, 16, 1, 0x41AE),
    (0x11, "skill", 0x4142, 8, 2, 0x41BA),
    (0x17, "item", 0x4152, 44, 1, 0x41C4),
];

/// Routines where the pilot confirms with `C` if not handled as a command/list/target menu.
pub const READY: &[i64] = &[
    0x02, 0x05, 0x08, 0x11, 0x17, 0x0C, 0x0D, 0x1F, 0x22, 0x24, 0x26, 0x28, 0x2A, 0x2D, 0x2E, 0x2F,
];

/// Text/results routines that accept confirmation with bit 15 masked (`ps4.asm:1123-1134`).
pub const CONFIRM: &[i64] = &[0x1F, 0x20, 0x22, 0x24, 0x26, 0x28, 0x2A, 0x2D, 0x2E, 0x2F];

/// Confirm text/results in either initialized state, never a busy list.
#[must_use]
pub fn confirmation_ready(routine: i64) -> bool {
    CONFIRM.contains(&(routine & 0x7FFF))
}

/// Extra menu/support RAM fields observed during scripted captures.
#[must_use]
pub fn extra_fields() -> Vec<(String, u16, u32)> {
    let mut fields = Vec::new();
    for slot in 0..5_u16 {
        fields.push((format!("menu_command_{slot}"), 0x41A2 + slot * 2, 2));
        fields.push((format!("menu_item_source_{slot}"), 0xEE6A + slot, 1));
        for &(_, kind, _, _, _, cursor_addr) in LIST_MENU {
            fields.push((
                format!("menu_{kind}_cursor_{slot}"),
                cursor_addr + slot * 2,
                2,
            ));
        }
    }
    for &(_, kind, addr, count, stride, _) in LIST_MENU {
        for i in 0..count {
            fields.push((format!("menu_{kind}_{i}"), addr + (i as u16) * stride, 1));
        }
    }
    for i in 0..9_u16 {
        fields.push((format!("menu_object_{}", i + 1), 0x4400 + i * 0x40, 2));
    }
    for i in 0..9_u16 {
        fields.push((format!("menu_object_x_{}", i + 1), 0x440C + i * 0x40, 2));
    }
    fields.push(("menu_target_x".to_owned(), 0xD06C, 2));
    for i in 0..5_u16 {
        fields.push((format!("menu_party_{i}"), 0xF40A + i, 1));
    }
    for character in 0..11_u16 {
        for i in 0..4_u16 {
            fields.push((
                format!("menu_equipment_{character}_{i}"),
                0xF54C + character * 0x80 + i,
                1,
            ));
        }
    }
    for (prefix, character) in [("alys", 1_u16), ("chaz", 0_u16), ("hahn", 2_u16)] {
        let start = 0xF500 + character * 0x80;
        for (name, offset, width) in [
            ("str_bat", 0x1A_u16, 1_u32),
            ("men_bat", 0x1D, 1),
            ("dex_bat", 0x23, 1),
            ("atk_bat", 0x26, 2),
            ("dfs_bat", 0x2A, 2),
            ("mdfs_bat", 0x2E, 2),
        ] {
            fields.push((format!("{prefix}_player_{name}"), start + offset, width));
        }
        for index in 0..14_u16 {
            fields.push((
                format!("{prefix}_player_element_{index}"),
                start + 0x30 + 2 * index,
                1,
            ));
            fields.push((
                format!("{prefix}_player_shadow_{index}"),
                start + 0x31 + 2 * index,
                1,
            ));
        }
        for index in 0..8_u16 {
            fields.push((
                format!("{prefix}_player_use_{index}"),
                start + 0x6A + 2 * index,
                1,
            ));
        }
    }
    for slot in 0..4_u16 {
        let start = 0x4200 + slot * 0x80;
        for (name, offset) in [("atk_bat", 0x26_u16), ("dfs_bat", 0x2A), ("mdfs_bat", 0x2E)] {
            fields.push((format!("e{}_{name}", slot + 1), start + offset, 2));
        }
    }
    for i in 0..40_u16 {
        fields.push((format!("menu_inventory_{i}"), 0xF410 + i, 1));
    }
    fields
}

/// Remap legacy slot aliases (`alys_`, `chaz_`, `hahn_`) onto the actual character records.
#[must_use]
pub fn party_address(
    name: &str,
    address: u16,
    party: Option<&BTreeMap<i64, PartyMemberState>>,
) -> u16 {
    let Some(party) = party else {
        return address;
    };
    for (prefix, slot, original) in [("alys", 1_i64, 1_u16), ("chaz", 2, 0), ("hahn", 3, 2)] {
        let start = 0xF500 + original * 0x80;
        if name.starts_with(&format!("{prefix}_"))
            && address >= start
            && address < start + 0x80
            && let Some(member) = party.get(&slot)
        {
            let delta = (i32::from(member.character) - i32::from(original)) * 0x80;
            return (i32::from(address) + delta) as u16;
        }
    }
    address
}

/// Write filtered `script-map.tsv` and matching `script-map.json`.
pub fn write_map(
    base: &Path,
    out: &Path,
    party: Option<&BTreeMap<i64, PartyMemberState>>,
) -> Result<PathBuf, ForceError> {
    let groups: BTreeSet<&str> = GROUPS.split(',').collect();
    if let Some(party) = party
        && ![1_i64, 2, 3].iter().all(|s| party.contains_key(s))
    {
        return Err(ForceError(
            "script capture needs the first three occupied slots".to_owned(),
        ));
    }
    let base_text = fs::read_to_string(base)
        .map_err(|err| ForceError(format!("reading {}: {err}", base.display())))?;
    let mut lines: Vec<String> = Vec::new();
    for line in base_text.lines() {
        if line.is_empty() || line.starts_with('#') {
            lines.push(line.to_owned());
            continue;
        }
        let mut cells: Vec<String> = line.split('\t').map(ToOwned::to_owned).collect();
        if cells.len() < 4 || !groups.contains(cells[3].as_str()) {
            continue;
        }
        let raw_addr = u32::from_str_radix(&cells[1], 16)
            .map_err(|err| ForceError(format!("invalid addr {:?}: {err}", cells[1])))?;
        let remapped = party_address(&cells[0], (raw_addr & 0xFFFF) as u16, party);
        cells[1] = format!("FFFF{remapped:04X}");
        lines.push(cells.join("\t"));
    }

    let mut extras: Vec<Vec<String>> = Vec::new();
    if let Some(party) = party {
        for slot in [4_i64, 5] {
            let Some(member) = party.get(&slot) else {
                continue;
            };
            let base_char = i32::from(party[&1].character);
            let slot_char = i32::from(member.character);
            for line in &lines {
                let cells: Vec<&str> = line.split('\t').collect();
                if cells.len() < 5 || !cells[0].starts_with("alys_") {
                    continue;
                }
                let raw_addr = u32::from_str_radix(cells[1], 16).unwrap_or(0) & 0xFFFF;
                let remapped = (raw_addr as i32 + (slot_char - base_char) * 0x80) as u16;
                extras.push(vec![
                    format!("party{slot}{}", &cells[0][4..]),
                    format!("FFFF{remapped:04X}"),
                    cells[2].to_owned(),
                    cells[3].to_owned(),
                    cells[4].to_owned(),
                ]);
            }
        }
    }
    for cells in &extras {
        lines.push(cells.join("\t"));
    }

    let base_extra = extra_fields();
    let mut extra_menu: Vec<(String, u16, u32)> = Vec::new();
    if let Some(party) = party {
        for slot in [4_i64, 5] {
            let Some(member) = party.get(&slot) else {
                continue;
            };
            let delta = (i32::from(member.character) - 1) * 0x80;
            for (name, addr, size) in &base_extra {
                if name.starts_with("alys_player_") {
                    extra_menu.push((
                        format!("party{slot}{}", &name[4..]),
                        (i32::from(*addr) + delta) as u16,
                        *size,
                    ));
                }
            }
        }
    }

    let mut tsv = lines.join("\n");
    tsv.push('\n');
    for (name, addr, size) in base_extra.iter().chain(extra_menu.iter()) {
        let mapped = party_address(name, *addr, party);
        tsv.push_str(&format!("{name}\tFFFF{mapped:04X}\t{size}\tmenu\t-\n"));
    }
    fs::write(out, tsv).map_err(|err| ForceError(format!("writing {}: {err}", out.display())))?;

    let json_base = base.with_extension("json");
    let json_text = fs::read_to_string(&json_base)
        .map_err(|err| ForceError(format!("reading {}: {err}", json_base.display())))?;
    let json_doc: Value = serde_json::from_str(&json_text)
        .map_err(|err| ForceError(format!("parsing {}: {err}", json_base.display())))?;
    let mut fields: Vec<Value> = json_doc
        .get("fields")
        .and_then(Value::as_array)
        .ok_or_else(|| ForceError(format!("{}: missing 'fields'", json_base.display())))?
        .iter()
        .filter(|field| {
            field
                .get("group")
                .and_then(Value::as_str)
                .is_some_and(|g| groups.contains(g))
        })
        .cloned()
        .collect();
    for (name, addr, size) in &base_extra {
        fields.push(json!({
            "name": name,
            "addr": format!("FFFF{addr:04X}"),
            "size": size,
            "group": "menu",
            "hex": false,
        }));
    }
    for field in &mut fields {
        if let (Some(name), Some(addr_str)) = (
            field
                .get("name")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            field
                .get("addr")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
        ) {
            let raw_addr = u32::from_str_radix(&addr_str, 16).unwrap_or(0) & 0xFFFF;
            let mapped = party_address(&name, raw_addr as u16, party);
            field["addr"] = Value::String(format!("FFFF{mapped:04X}"));
        }
    }
    for cells in &extras {
        fields.push(json!({
            "name": cells[0],
            "addr": cells[1],
            "size": cells[2].parse::<u32>().unwrap_or(0),
            "group": cells[3],
            "hex": cells[4] == "hex",
        }));
    }
    for (name, addr, size) in &extra_menu {
        fields.push(json!({
            "name": name,
            "addr": format!("FFFF{addr:04X}"),
            "size": size,
            "group": "menu",
            "hex": false,
        }));
    }
    let out_json = out.with_extension("json");
    let mut out_text = serde_json::to_string_pretty(&json!({ "fields": fields }))
        .map_err(|err| ForceError(format!("serializing script map: {err}")))?;
    out_text.push('\n');
    fs::write(&out_json, out_text)
        .map_err(|err| ForceError(format!("writing {}: {err}", out_json.display())))?;
    Ok(out.to_path_buf())
}

/// Expand button names into press/release tape steps.
#[must_use]
pub fn presses(buttons: &[String]) -> Vec<Step> {
    let mut steps = Vec::with_capacity(buttons.len() * 2);
    for button in buttons {
        steps.push(Step::new(PRESS_FRAMES, button.as_str(), ""));
        steps.push(Step::new(RELEASE_FRAMES, ".", ""));
    }
    steps
}

/// Shortest wrap-around horizontal movement between `current` and `wanted`.
#[must_use]
pub fn horizontal(current: i64, wanted: i64, count: i64) -> Vec<String> {
    let right = (wanted - current).rem_euclid(count);
    let left = (current - wanted).rem_euclid(count);
    if right <= left {
        vec!["R".to_owned(); right as usize]
    } else {
        vec!["L".to_owned(); left as usize]
    }
}

/// Change one page at a time or wrap inside a four-row page and confirm with `C`.
#[must_use]
pub fn list_buttons(current: i64, wanted: i64) -> Vec<String> {
    if current.div_euclid(4) != wanted.div_euclid(4) {
        return vec![
            if current.div_euclid(4) < wanted.div_euclid(4) {
                "R"
            } else {
                "L"
            }
            .to_owned(),
        ];
    }
    let down = (wanted - current).rem_euclid(4);
    let up = (current - wanted).rem_euclid(4);
    let mut out = if down <= up {
        vec!["D".to_owned(); down as usize]
    } else {
        vec!["U".to_owned(); up as usize]
    };
    out.push("C".to_owned());
    out
}

fn row_dec(row: &Row, col: &str) -> Result<i64, ForceError> {
    let raw = row
        .get(col)
        .ok_or_else(|| ForceError(format!("missing column {col:?}")))?;
    raw.trim()
        .parse::<i64>()
        .map_err(|err| ForceError(format!("invalid integer {col} value {raw:?}: {err}")))
}

fn row_hex(row: &Row, col: &str) -> Result<i64, ForceError> {
    let raw = row
        .get(col)
        .ok_or_else(|| ForceError(format!("missing column {col:?}")))?;
    let trimmed = raw.trim();
    let digits = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    i64::from_str_radix(digits, 16)
        .map_err(|err| ForceError(format!("invalid hex {col} value {raw:?}: {err}")))
}

/// Compute the joypad buttons that move the live menu toward `command`.
pub fn command_buttons(row: &Row, command: &Command) -> Result<Vec<String>, ForceError> {
    let routine = row_hex(row, "battle_routine_2")?;
    let slot = row_dec(row, "battle_total_comd")?;
    if routine == 5 {
        let current = row_dec(row, &format!("menu_command_{slot}"))?;
        let mut buttons = horizontal(current, command_index(&command.kind)?, 5);
        buttons.push("C".to_owned());
        return Ok(buttons);
    }
    if let Some(&(_, kind, _, count, _, _)) = LIST_MENU.iter().find(|&&(r, ..)| r == routine) {
        if command.kind != kind {
            return Err(ForceError(format!(
                "entered {kind} window for {} command",
                command.kind
            )));
        }
        let mut values = Vec::with_capacity(count);
        for i in 0..count {
            values.push(row_dec(row, &format!("menu_{kind}_{i}"))?);
        }
        let wanted = command.id.unwrap_or(-1);
        let Some(pos) = values.iter().position(|&v| v == wanted) else {
            return Err(ForceError(format!(
                "fighter {}'s live {kind} list rejects id {wanted}: {values:?}",
                slot + 1
            )));
        };
        let current = row_dec(row, &format!("menu_{kind}_cursor_{slot}"))?;
        return Ok(list_buttons(current, pos as i64));
    }
    if routine == 0x0C || routine == 0x0D {
        let range = if routine == 0x0C {
            6..=9_i64
        } else {
            1..=5_i64
        };
        let mut targets = Vec::new();
        for i in range {
            if row_dec(row, &format!("menu_object_{i}"))? != 0 {
                targets.push(i);
            }
        }
        let wanted = command.target.unwrap_or(-1);
        if !targets.contains(&wanted) {
            return Err(ForceError(format!(
                "live target list {targets:?} rejects target {wanted}"
            )));
        }
        if routine == 0x0D {
            let mut spatial: Vec<(i64, i64)> = Vec::with_capacity(targets.len());
            for &i in &targets {
                spatial.push((row_dec(row, &format!("menu_object_x_{i}"))?, i));
            }
            spatial.sort_by_key(|&(x, _)| x);
            let idx = spatial
                .iter()
                .position(|&(_, id)| id == wanted)
                .unwrap_or(0) as i64;
            let mut buttons = horizontal(
                row_dec(row, "battle_char_index")?,
                idx,
                spatial.len() as i64,
            );
            buttons.push("C".to_owned());
            return Ok(buttons);
        }
        let current = row_dec(row, "battle_enemy_index")?;
        let idx = targets.iter().position(|&id| id == wanted).unwrap_or(0) as i64;
        let mut buttons = horizontal(current, idx, targets.len() as i64);
        buttons.push("C".to_owned());
        return Ok(buttons);
    }
    Err(ForceError(format!("not a command menu: ${routine:04X}")))
}

/// Read back the selected commands at queue build; never patch a mismatch.
pub fn verify_commands(
    raw: &[u8],
    commands: &BTreeMap<i64, Command>,
    records: &AbilityDefinitions,
    fighters: &[i64],
) -> Result<(), ForceError> {
    for &fighter in fighters {
        if !(1..=5).contains(&fighter) {
            continue;
        }
        let command = commands
            .get(&fighter)
            .ok_or_else(|| ForceError(format!("missing command for fighter {fighter}")))?;
        let offset = 0x410A + ((fighter - 1) as usize) * 4;
        if offset + 4 > raw.len() {
            return Err(ForceError("RAM dump too short for command data".to_owned()));
        }
        let selected = &raw[offset..offset + 4];
        if i64::from(selected[0]) != command_index(&command.kind)? + 1 {
            return Err(ForceError(format!(
                "fighter {fighter}'s menu selected another command"
            )));
        }
        if let Some(id) = command.id
            && i64::from(selected[1]) != id
        {
            return Err(ForceError(format!(
                "fighter {fighter}'s menu selected another record id"
            )));
        }
        let single = if command.kind == "attack" {
            true
        } else if matches!(command.kind.as_str(), "technique" | "skill" | "item") {
            let id = command.id.unwrap_or(0);
            let record = records
                .get(&command.kind)
                .and_then(|m| m.get(&id))
                .ok_or_else(|| ForceError(format!("unknown {} {id}", command.kind)))?;
            let range = if command.kind == "item" {
                record
                    .get("targeting_or_parameter_3")
                    .and_then(Value::as_i64)
                    .unwrap_or(0)
                    & 15
            } else {
                record
                    .get("targeting")
                    .and_then(|t| t.get("raw"))
                    .and_then(Value::as_i64)
                    .unwrap_or(0)
                    & 15
            };
            matches!(range, 1 | 4 | 6 | 8)
        } else {
            false
        };
        if single {
            let selected_target = i64::from(i16::from_be_bytes([selected[2], selected[3]]));
            if Some(selected_target) != command.target {
                return Err(ForceError(format!(
                    "fighter {fighter}'s menu selected another target; \
                     check the weapon/command range"
                )));
            }
        }
    }
    Ok(())
}
