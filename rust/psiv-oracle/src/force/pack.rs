//! The runtime pack's battle tables (`runtime-pack/`) and `oracle/ram_map.json`'s fields.
//!
//! Direct port of `oracle/force/pack.py`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::errors::ForceError;
use crate::checks::Row;
use crate::fixture::{RamMap, RamMapField};
use crate::paths::join_rel;

/// Regular formations are `0..503`; boss formations reached by
/// `Event_Battle_Index` are numbered `EVENT_BASE + index` here and nowhere else.
pub const EVENT_BASE: i64 = 0x1000;

/// Cells the tool writes that no capture ever reads back: `Event_Battle_Index`
/// (`ps4.constants.asm:2262`, `$FFFFECFC`), tested by `Battle_SetupEnemyData`
/// before any group (`ps4.asm:11815-11819`).
pub const EXTRA_CELLS: &[(&str, &str, u32)] = &[("event_battle_index", "FFFFECFC", 1)];

/// Metadata for one field in `oracle/ram_map.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldMeta {
    pub name: String,
    pub addr: String,
    pub size: u32,
    #[serde(default)]
    pub group: String,
    #[serde(default)]
    pub hex: bool,
}

/// `{name: field}` from `oracle/ram_map.json`.
pub type FieldLayout = BTreeMap<String, FieldMeta>;

/// Load `{name: field}` from `ram_map.json` and include `EXTRA_CELLS`.
pub fn field_layout(ram_map: &Path) -> Result<FieldLayout, ForceError> {
    let text = fs::read_to_string(ram_map)
        .map_err(|err| ForceError(format!("cannot read {}: {err}", ram_map.display())))?;
    let document: serde_json::Value = serde_json::from_str(&text)
        .map_err(|err| ForceError(format!("cannot read {}: {err}", ram_map.display())))?;
    let fields = document
        .get("fields")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| {
            ForceError(format!(
                "cannot read {}: missing 'fields' array",
                ram_map.display()
            ))
        })?;
    let mut layout = FieldLayout::new();
    for entry in fields {
        let meta: FieldMeta = serde_json::from_value(entry.clone())
            .map_err(|err| ForceError(format!("cannot read {}: {err}", ram_map.display())))?;
        layout.insert(meta.name.clone(), meta);
    }
    for &(name, addr, size) in EXTRA_CELLS {
        layout.entry(name.to_owned()).or_insert_with(|| FieldMeta {
            name: name.to_owned(),
            addr: addr.to_owned(),
            size,
            group: String::new(),
            hex: false,
        });
    }
    Ok(layout)
}

/// Convert a [`FieldLayout`] into the `fixture::RamMap` shape `fixture::Log` reads.
#[must_use]
pub fn to_fixture_map(layout: &FieldLayout) -> RamMap {
    layout
        .iter()
        .map(|(name, meta)| {
            (
                name.clone(),
                RamMapField {
                    name: meta.name.clone(),
                    hex: meta.hex,
                },
            )
        })
        .collect()
}

/// One `--ram-patch` spec (`<frame>:<address>:<hex>`) for a named cell.
pub fn patch_spec(
    frame: i64,
    layout: &FieldLayout,
    name: &str,
    value: i64,
) -> Result<String, ForceError> {
    let field = layout.get(name).ok_or_else(|| {
        ForceError(format!(
            "oracle/ram_map.json has no field {name}: the patch needs it"
        ))
    })?;
    let size = field.size;
    let limit = if size >= 8 {
        i64::MAX
    } else {
        1_i64 << (size * 8)
    };
    if value < 0 || (size < 8 && value >= limit) {
        return Err(ForceError(format!(
            "{name} = {value} does not fit {size} byte(s)"
        )));
    }
    let width = (size * 2) as usize;
    Ok(format!("{frame}:{}:{value:0width$X}", field.addr))
}

/// One selector cell as the log renders it (`ram_map`'s hex/decimal flag).
pub fn cell_from_row(row: &Row, layout: &FieldLayout, name: &str) -> Result<i64, ForceError> {
    let field = layout
        .get(name)
        .ok_or_else(|| ForceError(format!("oracle/ram_map.json has no {name} field")))?;
    let raw = row.get(name).ok_or_else(|| {
        ForceError(format!(
            "the scout log has no {name} column; the scout runs with `--groups` \
             (see oracle/force/scout.py, SCOUT_GROUPS)"
        ))
    })?;
    let trimmed = raw.trim();
    if field.hex {
        let digits = trimmed
            .strip_prefix("0x")
            .or_else(|| trimmed.strip_prefix("0X"))
            .unwrap_or(trimmed);
        i64::from_str_radix(digits, 16)
            .map_err(|err| ForceError(format!("invalid hex value {raw:?} for {name}: {err}")))
    } else {
        trimmed
            .parse::<i64>()
            .map_err(|err| ForceError(format!("invalid integer value {raw:?} for {name}: {err}")))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FormationEnemyRef {
    pub slot: i64,
    pub enemy_id: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormationRecord {
    pub id: i64,
    pub enemies: Vec<FormationEnemyRef>,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct EnemyAi {
    pub regular_ability_ids: Vec<i64>,
    pub conditional_ability_ids: Vec<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnemyRecord {
    pub id: i64,
    pub symbol: String,
    pub hp: i64,
    pub ai: EnemyAi,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnemySlotSummary {
    pub slot: i64,
    pub id: i64,
    pub maxhp: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MapBinding {
    pub map_id: i64,
    pub map_symbol: String,
    pub in_table: bool,
    pub group: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PositionGrid {
    pub map_id: i64,
    pub cells: Vec<Vec<i64>>,
}

/// Battle tables loaded from `<data_dir>/battle/formations.json` and `enemies.json`.
#[derive(Clone, Debug)]
pub struct Pack {
    pub formations: BTreeMap<i64, FormationRecord>,
    pub enemies: BTreeMap<i64, EnemyRecord>,
    pub groups: BTreeMap<i64, Vec<i64>>,
    pub maps: BTreeMap<i64, MapBinding>,
    pub grids: BTreeMap<i64, PositionGrid>,
}

fn read_json_file(path: &Path, data_dir: &Path) -> Result<serde_json::Value, ForceError> {
    let text = fs::read_to_string(path).map_err(|err| {
        ForceError(format!(
            "cannot read the pack in {}: {err}",
            data_dir.display()
        ))
    })?;
    serde_json::from_str(&text).map_err(|err| {
        ForceError(format!(
            "cannot read the pack in {}: {err}",
            data_dir.display()
        ))
    })
}

fn parse_enemy_refs(
    value: &serde_json::Value,
    data_dir: &Path,
) -> Result<Vec<FormationEnemyRef>, ForceError> {
    let list = value
        .get("enemies")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| {
            ForceError(format!(
                "cannot read the pack in {}: missing 'enemies'",
                data_dir.display()
            ))
        })?;
    list.iter()
        .map(|entry| {
            let slot = entry
                .get("slot")
                .and_then(serde_json::Value::as_i64)
                .ok_or_else(|| {
                    ForceError(format!(
                        "cannot read the pack in {}: missing enemy 'slot'",
                        data_dir.display()
                    ))
                })?;
            let enemy_id = entry
                .get("enemy_id")
                .and_then(serde_json::Value::as_i64)
                .ok_or_else(|| {
                    ForceError(format!(
                        "cannot read the pack in {}: missing 'enemy_id'",
                        data_dir.display()
                    ))
                })?;
            Ok(FormationEnemyRef { slot, enemy_id })
        })
        .collect()
}

fn parse_i64_list(value: Option<&serde_json::Value>) -> Vec<i64> {
    value
        .and_then(serde_json::Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(serde_json::Value::as_i64)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default()
}

impl Pack {
    /// Load the battle tables of the runtime pack at `data_dir`.
    pub fn load(data_dir: &Path) -> Result<Self, ForceError> {
        let forms = read_json_file(&join_rel(data_dir, "battle/formations.json"), data_dir)?;
        let enemies_doc = read_json_file(&join_rel(data_dir, "battle/enemies.json"), data_dir)?;

        let mut formations = BTreeMap::new();
        for entry in forms
            .get("formations")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| {
                ForceError(format!(
                    "cannot read the pack in {}: missing 'formations'",
                    data_dir.display()
                ))
            })?
        {
            let id = entry
                .get("id")
                .and_then(serde_json::Value::as_i64)
                .ok_or_else(|| {
                    ForceError(format!(
                        "cannot read the pack in {}: missing formation 'id'",
                        data_dir.display()
                    ))
                })?;
            let enemies = parse_enemy_refs(entry, data_dir)?;
            formations.insert(id, FormationRecord { id, enemies });
        }
        if let Some(bosses) = forms
            .get("boss_formations")
            .and_then(serde_json::Value::as_array)
        {
            for entry in bosses {
                let idx = entry
                    .get("event_battle_index")
                    .and_then(serde_json::Value::as_i64)
                    .ok_or_else(|| {
                        ForceError(format!(
                            "cannot read the pack in {}: missing 'event_battle_index'",
                            data_dir.display()
                        ))
                    })?;
                let id = EVENT_BASE + idx;
                let enemies = parse_enemy_refs(entry, data_dir)?;
                formations.insert(id, FormationRecord { id, enemies });
            }
        }

        let mut enemies = BTreeMap::new();
        for entry in enemies_doc
            .get("enemies")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| {
                ForceError(format!(
                    "cannot read the pack in {}: missing 'enemies'",
                    data_dir.display()
                ))
            })?
        {
            let id = entry
                .get("id")
                .and_then(serde_json::Value::as_i64)
                .ok_or_else(|| {
                    ForceError(format!(
                        "cannot read the pack in {}: missing enemy 'id'",
                        data_dir.display()
                    ))
                })?;
            let symbol = entry
                .get("symbol")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .to_owned();
            let hp = entry
                .get("hp")
                .and_then(serde_json::Value::as_i64)
                .ok_or_else(|| {
                    ForceError(format!(
                        "cannot read the pack in {}: missing enemy 'hp'",
                        data_dir.display()
                    ))
                })?;
            let ai_val = entry.get("ai");
            let ai = EnemyAi {
                regular_ability_ids: parse_i64_list(
                    ai_val.and_then(|v| v.get("regular_ability_ids")),
                ),
                conditional_ability_ids: parse_i64_list(
                    ai_val.and_then(|v| v.get("conditional_ability_ids")),
                ),
            };
            enemies.insert(id, EnemyRecord { id, symbol, hp, ai });
        }

        let mut groups = BTreeMap::new();
        for entry in forms
            .get("encounter_groups")
            .and_then(|v| v.get("groups"))
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| {
                ForceError(format!(
                    "cannot read the pack in {}: missing 'encounter_groups.groups'",
                    data_dir.display()
                ))
            })?
        {
            let group = entry
                .get("group")
                .and_then(serde_json::Value::as_i64)
                .ok_or_else(|| {
                    ForceError(format!(
                        "cannot read the pack in {}: missing 'group'",
                        data_dir.display()
                    ))
                })?;
            let formation_ids = parse_i64_list(entry.get("formation_ids"));
            groups.insert(group, formation_ids);
        }

        let mut maps = BTreeMap::new();
        for entry in forms
            .get("map_bindings")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| {
                ForceError(format!(
                    "cannot read the pack in {}: missing 'map_bindings'",
                    data_dir.display()
                ))
            })?
        {
            let map_id = entry
                .get("map_id")
                .and_then(serde_json::Value::as_i64)
                .ok_or_else(|| {
                    ForceError(format!(
                        "cannot read the pack in {}: missing 'map_id'",
                        data_dir.display()
                    ))
                })?;
            let map_symbol = entry
                .get("map_symbol")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .to_owned();
            let in_table = entry
                .get("in_table")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            let group = entry.get("group").and_then(serde_json::Value::as_i64);
            maps.insert(
                map_id,
                MapBinding {
                    map_id,
                    map_symbol,
                    in_table,
                    group,
                },
            );
        }

        let mut grids = BTreeMap::new();
        for entry in forms
            .get("position_grids")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| {
                ForceError(format!(
                    "cannot read the pack in {}: missing 'position_grids'",
                    data_dir.display()
                ))
            })?
        {
            let map_id = entry
                .get("map")
                .and_then(|v| v.get("id"))
                .and_then(serde_json::Value::as_i64)
                .ok_or_else(|| {
                    ForceError(format!(
                        "cannot read the pack in {}: missing 'position_grids[].map.id'",
                        data_dir.display()
                    ))
                })?;
            let cells = entry
                .get("cells")
                .and_then(serde_json::Value::as_array)
                .ok_or_else(|| {
                    ForceError(format!(
                        "cannot read the pack in {}: missing 'cells'",
                        data_dir.display()
                    ))
                })?
                .iter()
                .map(|row| parse_i64_list(Some(row)))
                .collect();
            grids.insert(map_id, PositionGrid { map_id, cells });
        }

        Ok(Self {
            formations,
            enemies,
            groups,
            maps,
            grids,
        })
    }

    /// All formation ids known to the pack (regular and `EVENT_BASE + idx`).
    #[must_use]
    pub fn formation_ids(&self) -> BTreeSet<i64> {
        self.formations.keys().copied().collect()
    }

    /// The 32 formation ids in `group`.
    pub fn group_entries(&self, group: i64) -> Result<&[i64], ForceError> {
        self.groups.get(&group).map(Vec::as_slice).ok_or_else(|| {
            ForceError(format!(
                "group {group} is not in battle/formations.json's encounter_groups"
            ))
        })
    }

    /// `{group: [entry index, ...]}` for every group holding `formation`.
    #[must_use]
    pub fn entries_for(&self, formation: i64) -> BTreeMap<i64, Vec<usize>> {
        let mut out = BTreeMap::new();
        for (&group, ids) in &self.groups {
            let hits: Vec<usize> = ids
                .iter()
                .enumerate()
                .filter_map(|(i, &fid)| (fid == formation).then_some(i))
                .collect();
            if !hits.is_empty() {
                out.insert(group, hits);
            }
        }
        out
    }

    /// Enemy slots `(slot, id, maxhp)` for `formation`.
    #[must_use]
    pub fn enemies_of(&self, formation: i64) -> Vec<EnemySlotSummary> {
        let Some(record) = self.formations.get(&formation) else {
            return Vec::new();
        };
        record
            .enemies
            .iter()
            .map(|entry| EnemySlotSummary {
                slot: entry.slot,
                id: entry.enemy_id,
                maxhp: self
                    .enemies
                    .get(&entry.enemy_id)
                    .map_or(0, |enemy| enemy.hp),
            })
            .collect()
    }

    /// Every nonzero ability id this enemy can roll (regular and conditional).
    #[must_use]
    pub fn ability_ids(&self, enemy_id: i64) -> Vec<i64> {
        let Some(enemy) = self.enemies.get(&enemy_id) else {
            return Vec::new();
        };
        let mut ids = BTreeSet::new();
        for &val in enemy
            .ai
            .regular_ability_ids
            .iter()
            .chain(enemy.ai.conditional_ability_ids.iter())
        {
            if val != 0 {
                ids.insert(val);
            }
        }
        ids.into_iter().collect()
    }

    /// First `(x, y)` cell in `world`'s position grid matching `group`.
    #[must_use]
    pub fn grid_cell(&self, world: i64, group: i64) -> Option<(i64, i64)> {
        let grid = self.grids.get(&world)?;
        for (y, row) in grid.cells.iter().enumerate() {
            for (x, &value) in row.iter().enumerate() {
                if value == group {
                    return Some((x as i64, y as i64));
                }
            }
        }
        None
    }
}

/// Parse a decimal or `0x`-prefixed integer matching Python `int(text, 0)`.
pub fn parse_int_auto(text: &str) -> Result<i64, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("empty integer".to_owned());
    }
    let (negative, rest) = if let Some(s) = trimmed.strip_prefix('-') {
        (true, s)
    } else if let Some(s) = trimmed.strip_prefix('+') {
        (false, s)
    } else {
        (false, trimmed)
    };
    if rest.starts_with(['+', '-']) {
        return Err(format!("invalid integer: {text:?}"));
    }
    let parsed = if let Some(hex) = rest.strip_prefix("0x").or_else(|| rest.strip_prefix("0X")) {
        if hex.starts_with(['+', '-']) {
            return Err(format!("invalid hex integer: {text:?}"));
        }
        i64::from_str_radix(hex, 16).map_err(|e| e.to_string())?
    } else if let Some(oct) = rest.strip_prefix("0o").or_else(|| rest.strip_prefix("0O")) {
        if oct.starts_with(['+', '-']) {
            return Err(format!("invalid octal integer: {text:?}"));
        }
        i64::from_str_radix(oct, 8).map_err(|e| e.to_string())?
    } else if let Some(bin) = rest.strip_prefix("0b").or_else(|| rest.strip_prefix("0B")) {
        if bin.starts_with(['+', '-']) {
            return Err(format!("invalid binary integer: {text:?}"));
        }
        i64::from_str_radix(bin, 2).map_err(|e| e.to_string())?
    } else {
        rest.parse::<i64>().map_err(|e| e.to_string())?
    };
    Ok(if negative { -parsed } else { parsed })
}

/// Parse a `--formation` value, checked against the pack's regular ids.
pub fn parse_formation(text: &str, pack: &Pack) -> Result<i64, ForceError> {
    let value = parse_int_auto(text)
        .map_err(|_| ForceError(format!("--formation {text:?} is not a number (try 0x5E)")))?;
    let regular: Vec<i64> = pack
        .formations
        .keys()
        .copied()
        .filter(|&fid| fid < EVENT_BASE)
        .collect();
    if !regular.contains(&value) {
        let min = regular.first().copied().unwrap_or(0);
        let max = regular.last().copied().unwrap_or(0);
        return Err(ForceError(format!(
            "formation {value} (#${value:02X}) is not in battle/formations.json, \
             whose ids run {min}..{max} (a boss formation is `--event`)"
        )));
    }
    Ok(value)
}

/// Parse an `--event` value as this tool numbers its formation (`EVENT_BASE + idx`).
pub fn parse_event(text: &str, pack: &Pack) -> Result<i64, ForceError> {
    let value = parse_int_auto(text)
        .map_err(|_| ForceError(format!("--event {text:?} is not a number (try 8)")))?;
    if !pack.formations.contains_key(&(EVENT_BASE + value)) {
        let indexes: Vec<i64> = pack
            .formations
            .keys()
            .copied()
            .filter(|&fid| fid >= EVENT_BASE)
            .map(|fid| fid - EVENT_BASE)
            .collect();
        let (min, max) = match (indexes.first(), indexes.last()) {
            (Some(&lo), Some(&hi)) => (lo, hi),
            _ => (0, -1),
        };
        return Err(ForceError(format!(
            "event battle {value} has no boss formation in battle/formations.json \
             (indexes {min}..{max})"
        )));
    }
    Ok(EVENT_BASE + value)
}

/// Human-readable description of a formation from the pack.
#[must_use]
pub fn describe(pack: &Pack, formation: i64) -> String {
    let parts: Vec<String> = pack
        .enemies_of(formation)
        .into_iter()
        .map(|entry| {
            let symbol = pack
                .enemies
                .get(&entry.id)
                .map_or("", |enemy| enemy.symbol.as_str());
            format!(
                "{}:{symbol}(id {}, hp {})",
                entry.slot, entry.id, entry.maxhp
            )
        })
        .collect();
    if formation >= EVENT_BASE {
        format!(
            "event battle {} (boss formation) = {}",
            formation - EVENT_BASE,
            parts.join(", ")
        )
    } else {
        format!(
            "formation {formation} (#${formation:02X}) = {}",
            parts.join(", ")
        )
    }
}
