//! Party scripts, validated against a previously observed base-tape RAM image.
//!
//! Direct port of `oracle/force/script.py`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::errors::ForceError;
use super::pack::parse_int_auto;
use super::runs::sha256;
use super::scout::ScoutFacts;
use crate::paths::join_rel;

/// Valid scripted command names.
pub const KINDS: &[&str] = &["attack", "technique", "skill", "item", "defend"];

fn parse_number(value: &Value, label: &str) -> Result<i64, ForceError> {
    match value {
        Value::Number(num) => num
            .as_i64()
            .ok_or_else(|| ForceError(format!("{label} must be an integer or 0x-prefixed string"))),
        Value::String(s) => {
            parse_int_auto(s).map_err(|_| ForceError(format!("invalid {label}: {s:?}")))
        }
        _ => Err(ForceError(format!(
            "{label} must be an integer or 0x-prefixed string"
        ))),
    }
}

/// One scripted command for a single party fighter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Command {
    pub kind: String,
    pub target: Option<i64>,
    pub id: Option<i64>,
}

impl Command {
    /// Construct a `Command`.
    #[must_use]
    pub fn new(kind: impl Into<String>, target: Option<i64>, id: Option<i64>) -> Self {
        Self {
            kind: kind.into(),
            target,
            id,
        }
    }

    /// Construct a `defend` command.
    #[must_use]
    pub fn defend() -> Self {
        Self::new("defend", None, None)
    }

    /// Parse a single JSON command object under the strict schema.
    pub fn parse(value: &Value) -> Result<Self, ForceError> {
        let Some(obj) = value.as_object() else {
            return Err(ForceError(format!("command must name one of {:?}", KINDS)));
        };
        let Some(kind_str) = obj.get("command").and_then(Value::as_str) else {
            return Err(ForceError(format!("command must name one of {:?}", KINDS)));
        };
        if !KINDS.contains(&kind_str) {
            return Err(ForceError(format!("command must name one of {:?}", KINDS)));
        }
        let mut expected = BTreeSet::new();
        expected.insert("command");
        if kind_str != "defend" {
            expected.insert("target");
        }
        if matches!(kind_str, "technique" | "skill" | "item") {
            expected.insert("id");
        }
        let actual: BTreeSet<&str> = obj.keys().map(String::as_str).collect();
        if actual != expected {
            let sorted: Vec<&str> = expected.into_iter().collect();
            return Err(ForceError(format!("{kind_str} needs exactly {sorted:?}")));
        }
        let target = if expected.contains("target") {
            let t = parse_number(&obj["target"], "target")?;
            if t != -1 && !(1..=9).contains(&t) {
                return Err(ForceError(
                    "target must be fighter 1..9, or -1 for a whole side".to_owned(),
                ));
            }
            Some(t)
        } else {
            None
        };
        let id = if expected.contains("id") {
            let ability = parse_number(&obj["id"], "id")?;
            let limit = if kind_str == "item" { 255 } else { 127 };
            if !(1..=limit).contains(&ability) {
                return Err(ForceError(format!("id must be in 1..{limit}")));
            }
            Some(ability)
        } else {
            None
        };
        Ok(Self {
            kind: kind_str.to_owned(),
            target,
            id,
        })
    }
}

/// Parsed per-player-round party command script.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Script {
    pub rounds: Vec<BTreeMap<i64, Command>>,
    pub repeat_last: bool,
}

impl Script {
    /// Parse a full party script JSON value under the strict schema.
    pub fn parse(value: &Value) -> Result<Self, ForceError> {
        let Some(obj) = value.as_object() else {
            return Err(ForceError(
                "script needs rounds and optional repeat_last".to_owned(),
            ));
        };
        if obj.keys().any(|k| k != "rounds" && k != "repeat_last") {
            return Err(ForceError(
                "script needs rounds and optional repeat_last".to_owned(),
            ));
        }
        let Some(rounds_val) = obj.get("rounds").and_then(Value::as_array) else {
            return Err(ForceError(
                "rounds must be a nonempty list of fighter-command maps".to_owned(),
            ));
        };
        if rounds_val.is_empty() {
            return Err(ForceError(
                "rounds must be a nonempty list of fighter-command maps".to_owned(),
            ));
        }
        let repeat_last = match obj.get("repeat_last") {
            None => false,
            Some(Value::Bool(b)) => *b,
            Some(_) => return Err(ForceError("repeat_last must be boolean".to_owned())),
        };
        let mut rounds = Vec::with_capacity(rounds_val.len());
        for round_val in rounds_val {
            let Some(round_obj) = round_val.as_object() else {
                return Err(ForceError(
                    "each round must be a nonempty fighter-command map".to_owned(),
                ));
            };
            if round_obj.is_empty() {
                return Err(ForceError(
                    "each round must be a nonempty fighter-command map".to_owned(),
                ));
            }
            let mut commands = BTreeMap::new();
            for (key, cmd_val) in round_obj {
                let fighter = parse_int_auto(key)
                    .map_err(|_| ForceError(format!("invalid fighter: {key:?}")))?;
                if !(1..=5).contains(&fighter) || commands.contains_key(&fighter) {
                    return Err(ForceError(
                        "fighter ids must be distinct party slots 1..5".to_owned(),
                    ));
                }
                commands.insert(fighter, Command::parse(cmd_val)?);
            }
            rounds.push(commands);
        }
        Ok(Self {
            rounds,
            repeat_last,
        })
    }

    /// Look up the command map for zero-based player round `index`.
    pub fn round(&self, index: i64) -> Result<&BTreeMap<i64, Command>, ForceError> {
        if index < 0 {
            return Err(ForceError(
                "queue precedes the first player command phase".to_owned(),
            ));
        }
        let idx = index as usize;
        if idx < self.rounds.len() {
            return Ok(&self.rounds[idx]);
        }
        if self.repeat_last {
            return self
                .rounds
                .last()
                .ok_or_else(|| ForceError("script has no rounds".to_owned()));
        }
        Err(ForceError(format!(
            "script has no player-command round {}",
            index + 1
        )))
    }

    /// Look up one fighter's command, returning `defend` past a `--max-rounds` cap.
    pub fn command(
        &self,
        fighter: i64,
        index: i64,
        completed_rounds: i64,
        cap: i64,
    ) -> Result<Command, ForceError> {
        if cap > 0 && completed_rounds >= cap {
            return Ok(Command::defend());
        }
        self.round(index)?.get(&fighter).cloned().ok_or_else(|| {
            ForceError(format!(
                "round {} has no command for fighter {fighter}",
                index + 1
            ))
        })
    }
}

/// Battle ability definitions loaded from `<pack>/battle/abilities.json`.
pub type AbilityDefinitions = BTreeMap<String, BTreeMap<i64, Value>>;

/// Load `techniques`, `skills`, and `item_effects` from `<pack>/battle/abilities.json`.
pub fn definitions(pack: &Path) -> Result<AbilityDefinitions, ForceError> {
    let path = join_rel(pack, "battle/abilities.json");
    let text = fs::read_to_string(&path).map_err(|err| {
        ForceError(format!(
            "cannot read runtime-pack battle definitions: {err}"
        ))
    })?;
    let abilities: Value = serde_json::from_str(&text).map_err(|err| {
        ForceError(format!(
            "cannot read runtime-pack battle definitions: {err}"
        ))
    })?;
    let mut out = AbilityDefinitions::new();
    for (kind, key) in [
        ("technique", "techniques"),
        ("skill", "skills"),
        ("item", "item_effects"),
    ] {
        let mut map = BTreeMap::new();
        let list = abilities
            .get(key)
            .and_then(Value::as_array)
            .ok_or_else(|| {
                ForceError(format!(
                    "cannot read runtime-pack battle definitions: missing {key:?}"
                ))
            })?;
        for entry in list {
            let id = entry.get("id").and_then(Value::as_i64).ok_or_else(|| {
                ForceError("cannot read runtime-pack battle definitions: missing id".to_owned())
            })?;
            map.insert(id, entry.clone());
        }
        out.insert(kind.to_owned(), map);
    }
    Ok(out)
}

fn decode_hex_bytes(hex: &str) -> Result<Vec<u8>, ()> {
    let clean: String = hex.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    if !clean.len().is_multiple_of(2) {
        return Err(());
    }
    let mut out = Vec::with_capacity(clean.len() / 2);
    for i in (0..clean.len()).step_by(2) {
        let byte = u8::from_str_radix(&clean[i..i + 2], 16).map_err(|_| ())?;
        out.push(byte);
    }
    Ok(out)
}

/// Apply explicit party/inventory fixture patches at the seam frame (`$F400..$FA7F`).
pub fn patch_state(raw: &[u8], specs: &[String], frame: i64) -> Result<Vec<u8>, ForceError> {
    let mut state = raw.to_vec();
    for spec in specs {
        let mut parts = spec.split(':');
        let (Some(when_s), Some(addr_s), Some(data_s), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(ForceError(format!("invalid --ram-patch {spec:?}")));
        };
        let address = u32::from_str_radix(addr_s, 16)
            .map_err(|_| ForceError(format!("invalid --ram-patch {spec:?}")))?;
        if address < 0xFFFF_0000 {
            return Err(ForceError(format!("invalid --ram-patch {spec:?}")));
        }
        let offset = (address & 0xFFFF) as usize;
        let data = decode_hex_bytes(data_s)
            .map_err(|()| ForceError(format!("invalid --ram-patch {spec:?}")))?;
        let when = when_s
            .parse::<i64>()
            .map_err(|_| ForceError(format!("invalid --ram-patch {spec:?}")))?;
        if when != frame
            || data.is_empty()
            || offset < 0xF400
            || offset.saturating_add(data.len()) > 0xFA80
            || offset.saturating_add(data.len()) > state.len()
        {
            return Err(ForceError(format!(
                "script fixtures must patch party/inventory RAM $F400..$FA7F \
                 at the seam frame {frame}; menu RAM is forbidden"
            )));
        }
        state[offset..offset + data.len()].copy_from_slice(&data);
    }
    Ok(state)
}

/// Observed state of one party slot from a 65536-byte big-endian RAM dump.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartyMemberState {
    pub character: u8,
    pub technique: Vec<u8>,
    pub skill: Vec<u8>,
    pub uses: Vec<u8>,
    pub equipment: Vec<u8>,
    pub tp: u16,
    pub profession: u16,
}

/// Read the occupied party slots (`$F40A..$F40E`) and their character records.
pub fn party_state(raw: &[u8]) -> Result<BTreeMap<i64, PartyMemberState>, ForceError> {
    if raw.len() != 0x10000 {
        return Err(ForceError(
            "script state must be the host's 65536-byte big-endian RAM dump".to_owned(),
        ));
    }
    let mut party = BTreeMap::new();
    for (idx, &character) in raw[0xF40A..0xF40F].iter().enumerate() {
        let slot = (idx + 1) as i64;
        if character == 0xFF {
            continue;
        }
        if character > 10 {
            return Err(ForceError(format!(
                "invalid character id {character} in party slot {slot}"
            )));
        }
        let start = 0xF500 + (character as usize) * 0x80;
        let record = &raw[start..start + 0x80];
        let uses = (0..8).map(|i| record[0x6A + i * 2]).collect();
        party.insert(
            slot,
            PartyMemberState {
                character,
                technique: record[0x52..0x62].to_vec(),
                skill: record[0x62..0x6A].to_vec(),
                uses,
                equipment: record[0x4C..0x50].to_vec(),
                tp: u16::from_be_bytes([record[0x12], record[0x13]]),
                profession: u16::from_be_bytes([record[6], record[7]]),
            },
        );
    }
    Ok(party)
}

/// Reject unavailable commands before the first capture/probe frame runs.
pub fn validate(
    script: &Script,
    raw: &[u8],
    records: &AbilityDefinitions,
) -> Result<(), ForceError> {
    let party = party_state(raw)?;
    let inventory = &raw[0xF410..0xF438];
    let party_slots: Vec<i64> = party.keys().copied().collect();
    for (index, commands) in script.rounds.iter().enumerate() {
        let round_num = index + 1;
        let cmd_slots: Vec<i64> = commands.keys().copied().collect();
        if cmd_slots != party_slots {
            return Err(ForceError(format!(
                "round {round_num} needs exactly party fighters {party_slots:?}"
            )));
        }
        for (&fighter, command) in commands {
            let member = &party[&fighter];
            if command.kind == "attack" || command.kind == "defend" {
                if command.kind == "attack" && !matches!(command.target, Some(-1 | 6 | 7 | 8 | 9)) {
                    return Err(ForceError("an attack targets the enemy side".to_owned()));
                }
                continue;
            }
            let ability_id = command.id.unwrap_or(0);
            let record = records
                .get(&command.kind)
                .and_then(|m| m.get(&ability_id))
                .ok_or_else(|| ForceError(format!("unknown {} {ability_id}", command.kind)))?;
            let range = if command.kind == "item" {
                let id_u8 = ability_id as u8;
                if !member.equipment.contains(&id_u8) && !inventory.contains(&id_u8) {
                    return Err(ForceError(format!(
                        "fighter {fighter} has no item {ability_id}"
                    )));
                }
                let activation = record
                    .get("battle_object_or_graphic_id")
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
                if activation == 0 {
                    return Err(ForceError(format!(
                        "item {ability_id} has no battle activation"
                    )));
                }
                record
                    .get("targeting_or_parameter_3")
                    .and_then(Value::as_i64)
                    .unwrap_or(0)
                    & 15
            } else {
                let id_u8 = ability_id as u8;
                let known = if command.kind == "technique" {
                    &member.technique
                } else {
                    &member.skill
                };
                if !known.contains(&id_u8) {
                    return Err(ForceError(format!(
                        "fighter {fighter} does not know {} {ability_id}",
                        command.kind
                    )));
                }
                let raw_target = record
                    .get("targeting")
                    .and_then(|t| t.get("raw"))
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
                if raw_target & 0x10 == 0 {
                    return Err(ForceError(format!(
                        "{} {ability_id} is not usable in battle",
                        command.kind
                    )));
                }
                if command.kind == "technique" {
                    let tp_cost = record.get("tp_cost").and_then(Value::as_i64).unwrap_or(0);
                    if tp_cost > i64::from(member.tp) {
                        return Err(ForceError(format!(
                            "fighter {fighter} cannot afford technique {ability_id}"
                        )));
                    }
                }
                if command.kind == "skill"
                    && let Some(pos) = member.skill.iter().position(|&s| s == id_u8)
                    && member.uses.get(pos).copied().unwrap_or(0) == 0
                {
                    return Err(ForceError(format!(
                        "fighter {fighter} has no uses of skill {ability_id}"
                    )));
                }
                raw_target & 15
            };
            let target = command.target.unwrap_or(-1);
            if matches!(range, 1 | 4 | 6 | 8) {
                let valid = if range == 1 {
                    matches!(target, 6..=9)
                } else {
                    party.contains_key(&target)
                };
                if !valid {
                    let targets: Vec<i64> = if range == 1 {
                        vec![6, 7, 8, 9]
                    } else {
                        party_slots.clone()
                    };
                    return Err(ForceError(format!(
                        "{} {ability_id} needs a single target in {targets:?}",
                        command.kind
                    )));
                }
                if matches!(range, 4 | 6) {
                    let android = party[&target].profession == 5;
                    if android == (range == 4) {
                        return Err(ForceError(format!(
                            "target {target} has the wrong biological type"
                        )));
                    }
                }
            } else if target != -1 {
                return Err(ForceError(format!(
                    "{} {ability_id} needs target -1 (no target cursor)",
                    command.kind
                )));
            }
        }
    }
    Ok(())
}

/// Read, hash-check, patch, and validate a `--party-script` against `facts`.
pub fn preflight(
    party_script: &Path,
    ram_patches: &[String],
    runtime_pack: &Path,
    facts: &ScoutFacts,
) -> Result<Script, ForceError> {
    let text = fs::read_to_string(party_script).map_err(|err| {
        ForceError(format!(
            "script needs a matching scout with --prepare-script evidence: {err}"
        ))
    })?;
    let json_val: Value = serde_json::from_str(&text).map_err(|err| {
        ForceError(format!(
            "script needs a matching scout with --prepare-script evidence: {err}"
        ))
    })?;
    let script = Script::parse(&json_val)?;
    let snapshot = facts.script_state.as_ref().ok_or_else(|| {
        ForceError(
            "script needs a matching scout with --prepare-script evidence: missing script_state"
                .to_owned(),
        )
    })?;
    if snapshot.frame != facts.battle_first {
        return Err(ForceError(
            "cached script-state frame does not match the tape seam".to_owned(),
        ));
    }
    let state_path = Path::new(&snapshot.path);
    if sha256(state_path)? != snapshot.sha256 {
        return Err(ForceError("cached script-state hash changed".to_owned()));
    }
    let raw_bytes = fs::read(state_path).map_err(|err| {
        ForceError(format!(
            "script needs a matching scout with --prepare-script evidence: {err}"
        ))
    })?;
    let patched = patch_state(&raw_bytes, ram_patches, facts.battle_first + 1)?;
    let defs = definitions(runtime_pack)?;
    validate(&script, &patched, &defs)?;
    Ok(script)
}
