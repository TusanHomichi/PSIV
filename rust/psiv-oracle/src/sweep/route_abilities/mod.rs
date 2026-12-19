//! The enemy abilities a stretch of the campaign route can meet, derived from data.

mod cli;
pub mod pattern;
mod scope;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::force::{read_text_lf, sha256};
use crate::host_binary::repo_root;
use crate::paths::join_rel;

pub use cli::run_cli;
pub use scope::{
    REGISTRY_INPUT, STRETCH_SCENE_MODULE, Scope, ScopeRow, Stretch, add_family, add_scene_doc,
    endgame_scene_docs, module_records, pattern_scope, scene_record, scene_scope, stretch_docs,
    stretch_scope, stretch_scope_with_route, stretches,
};

/// Repository-relative default runtime pack directory.
pub const PACK_REL: &str = "runtime-pack";
/// Repository-relative campaign route file.
pub const ROUTE_REL: &str = "rust/psiv-campaign/routes/main.json";
/// Repository-relative enemy abilities ledger.
pub const LEDGER_REL: &str = "docs/battle/ENEMY_ABILITIES.md";
/// Pack files read during derivation, relative to `--data-dir`.
pub const DATA_FILES: &[&str] = &[
    "battle/formations.json",
    "battle/enemies.json",
    "battle/abilities.json",
    "manifest.json",
];

/// Generated-block markers inside route ability markdown documents.
pub const DOC_BEGIN: &str = "<!-- route_abilities:begin -->";
pub const DOC_END: &str = "<!-- route_abilities:end -->";

/// One parsed row from `docs/battle/ENEMY_ABILITIES.md` section 2 or 3.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LedgerEntry {
    pub class: String,
    pub status: String,
    pub section: Option<String>,
    pub gated: bool,
}

/// The runtime pack tables a derivation joins.
#[derive(Clone, Debug)]
pub struct Data {
    pub encounters: BTreeMap<i64, Value>,
    pub groups: BTreeMap<i64, Vec<i64>>,
    pub formations: BTreeMap<i64, Value>,
    pub bosses: BTreeMap<i64, Value>,
    pub enemies: BTreeMap<i64, Value>,
    pub skills: BTreeMap<i64, Value>,
    pub map_symbols: BTreeMap<i64, String>,
}

impl Data {
    /// Load pack tables from `runtime-pack/` under `repo_root()`.
    pub fn load_default() -> Result<Self, String> {
        Self::load(&join_rel(&repo_root(), PACK_REL))
    }

    /// Load pack tables from `directory`.
    pub fn load(directory: &Path) -> Result<Self, String> {
        let read = |rel: &str| -> Result<Value, String> {
            let path = join_rel(directory, rel);
            let text = read_text_lf(&path).map_err(|err| err.to_string())?;
            serde_json::from_str(&text).map_err(|err| format!("parsing {}: {err}", path.display()))
        };
        let formations_doc = read("battle/formations.json")?;
        let manifest_doc = read("manifest.json")?;
        let enemies_doc = read("battle/enemies.json")?;
        let abilities_doc = read("battle/abilities.json")?;

        let encounters = formations_doc
            .get("map_bindings")
            .and_then(Value::as_array)
            .ok_or_else(|| "formations.json missing map_bindings".to_owned())?
            .iter()
            .filter_map(|e| Some((e.get("map_id")?.as_i64()?, e.clone())))
            .collect();
        let groups = formations_doc
            .get("encounter_groups")
            .and_then(|g| g.get("groups"))
            .and_then(Value::as_array)
            .ok_or_else(|| "formations.json missing encounter_groups.groups".to_owned())?
            .iter()
            .filter_map(|e| {
                let g = e.get("group")?.as_i64()?;
                let ids = e
                    .get("formation_ids")?
                    .as_array()?
                    .iter()
                    .filter_map(Value::as_i64)
                    .collect();
                Some((g, ids))
            })
            .collect();
        let formations = formations_doc
            .get("formations")
            .and_then(Value::as_array)
            .ok_or_else(|| "formations.json missing formations".to_owned())?
            .iter()
            .filter_map(|e| Some((e.get("id")?.as_i64()?, e.clone())))
            .collect();
        let bosses = formations_doc
            .get("boss_formations")
            .and_then(Value::as_array)
            .ok_or_else(|| "formations.json missing boss_formations".to_owned())?
            .iter()
            .filter_map(|e| Some((e.get("event_battle_index")?.as_i64()?, e.clone())))
            .collect();
        let enemies = enemies_doc
            .get("enemies")
            .and_then(Value::as_array)
            .ok_or_else(|| "enemies.json missing enemies".to_owned())?
            .iter()
            .filter_map(|e| Some((e.get("id")?.as_i64()?, e.clone())))
            .collect();
        let skills = abilities_doc
            .get("enemy_skills")
            .and_then(Value::as_array)
            .ok_or_else(|| "abilities.json missing enemy_skills".to_owned())?
            .iter()
            .filter_map(|e| Some((e.get("id")?.as_i64()?, e.clone())))
            .collect();

        let mut map_symbols = BTreeMap::new();
        for key in ["maps", "skipped"] {
            if let Some(arr) = manifest_doc.get(key).and_then(Value::as_array) {
                for e in arr {
                    if let (Some(id), Some(sym)) = (
                        e.get("id").and_then(Value::as_i64),
                        e.get("symbol").and_then(Value::as_str),
                    ) {
                        map_symbols.insert(id, sym.to_owned());
                    }
                }
            }
        }
        Ok(Self {
            encounters,
            groups,
            formations,
            bosses,
            enemies,
            skills,
            map_symbols,
        })
    }
}

/// Parse ability id -> `LedgerEntry` from `docs/battle/ENEMY_ABILITIES.md` sections 2 and 3.
pub fn ledger_classes(text: Option<&str>) -> Result<BTreeMap<i64, LedgerEntry>, String> {
    let loaded;
    let body = match text {
        Some(t) => t,
        None => {
            let path = join_rel(&repo_root(), LEDGER_REL);
            loaded = read_text_lf(&path).map_err(|err| err.to_string())?;
            &loaded
        }
    };
    let mut rows = BTreeMap::new();
    let mut section: Option<String> = None;
    for line in body.lines() {
        if let Some(rest) = line.strip_prefix("## ") {
            let head = rest.split('.').next().unwrap_or("").trim();
            section = Some(head.to_owned());
        }
        let in_scope = matches!(section.as_deref(), None | Some("2") | Some("3"));
        if !line.starts_with("| `$") || !in_scope {
            continue;
        }
        let trimmed = line.trim().trim_matches('|');
        let cells: Vec<&str> = trimmed.split(" | ").map(str::trim).collect();
        let Some(first) = cells.first() else {
            continue;
        };
        let Some(hex_and_rest) = first.strip_prefix("`$") else {
            continue;
        };
        let Some((hex, rest)) = hex_and_rest.split_once("` (") else {
            continue;
        };
        if hex.len() != 2
            || !hex
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_lowercase())
        {
            continue;
        }
        let Some((dec, _)) = rest.split_once(')') else {
            continue;
        };
        if dec.is_empty() || !dec.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let at = if section.as_deref() == Some("3") {
            4
        } else {
            5
        };
        if cells.len() <= at + 1 {
            continue;
        }
        let raw_class = cells[at];
        let status = cells[at + 1..].join(" | ");
        let gated = raw_class.contains('†');
        let mut klass = raw_class.replace('†', "").trim().to_owned();
        if klass == "—" && status.contains("enemy_damage::resolve_damage_skill") {
            klass = "damage".to_owned();
        }
        let ability = i64::from_str_radix(hex, 16).unwrap();
        rows.insert(
            ability,
            LedgerEntry {
                class: klass,
                status,
                section: section.clone(),
                gated,
            },
        );
    }
    Ok(rows)
}

/// Ability id -> class string.
pub fn classes(text: Option<&str>) -> Result<BTreeMap<i64, String>, String> {
    Ok(ledger_classes(text)?
        .into_iter()
        .map(|(id, entry)| (id, entry.class))
        .collect())
}

/// An enemy's regular ids, followed by conditional ids no regular slot holds.
#[must_use]
pub fn enemy_abilities(data: &Data, enemy_id: i64) -> BTreeMap<i64, String> {
    let mut out = BTreeMap::new();
    let Some(ai) = data.enemies.get(&enemy_id).and_then(|e| e.get("ai")) else {
        return out;
    };
    if let Some(regular) = ai.get("regular_ability_ids").and_then(Value::as_array) {
        for val in regular {
            if let Some(id) = val.as_i64()
                && id != 0
            {
                out.insert(id, "regular".to_owned());
            }
        }
    }
    let cond_ids = ai.get("condition_ids").and_then(Value::as_array);
    let cond_abs = ai.get("conditional_ability_ids").and_then(Value::as_array);
    if let (Some(cids), Some(cabs)) = (cond_ids, cond_abs) {
        for (c, a) in cids.iter().zip(cabs.iter()) {
            if let (Some(condition), Some(ability)) = (c.as_i64(), a.as_i64())
                && ability != 0
                && !out.contains_key(&ability)
            {
                out.insert(ability, format!("conditional:{condition}"));
            }
        }
    }
    out
}

#[derive(Default)]
struct AbilityAccum {
    name: String,
    effect: i64,
    carriers: BTreeMap<i64, String>,
    foot_maps: BTreeSet<i64>,
    vehicle_maps: BTreeSet<i64>,
    events: BTreeSet<i64>,
}

/// Join `data`, `scope`, and `ledger` into the derived route ability table JSON.
pub fn derive(
    data: &Data,
    scope: &Scope,
    ledger: &BTreeMap<i64, LedgerEntry>,
) -> Result<Value, String> {
    let mut table: BTreeMap<i64, AbilityAccum> = BTreeMap::new();
    let mut note = |enemy_id: i64, foot: Option<i64>, vehicle: Option<i64>, event: Option<i64>| {
        for (ability, how) in enemy_abilities(data, enemy_id) {
            let record = &data.skills[&ability];
            let entry = table.entry(ability).or_insert_with(|| AbilityAccum {
                name: record
                    .get("display_name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                effect: record.get("effect_id").and_then(Value::as_i64).unwrap_or(0),
                ..AbilityAccum::default()
            });
            entry.carriers.entry(enemy_id).or_insert(how);
            if let Some(m) = foot {
                entry.foot_maps.insert(m);
            }
            if let Some(m) = vehicle {
                entry.vehicle_maps.insert(m);
            }
            if let Some(ev) = event {
                entry.events.insert(ev);
            }
        }
    };

    let mut map_groups: BTreeMap<i64, (Vec<i64>, Vec<i64>)> = BTreeMap::new();
    let mut random_enemies: BTreeSet<i64> = BTreeSet::new();
    let mut used_groups: BTreeSet<i64> = BTreeSet::new();
    let mut used_formations: BTreeSet<i64> = BTreeSet::new();

    for &map_id in scope.maps.keys() {
        let Some(entry) = data.encounters.get(&map_id) else {
            map_groups.insert(map_id, (Vec::new(), Vec::new()));
            continue;
        };
        let mode = entry.get("mode").and_then(Value::as_str).unwrap_or("");
        if mode == "none" || mode == "outside_table" {
            map_groups.insert(map_id, (Vec::new(), Vec::new()));
            continue;
        }
        let (foot, vehicle) = if mode == "group" {
            let g = entry
                .get("group")
                .and_then(Value::as_i64)
                .ok_or_else(|| format!("map {map_id}: group mode missing group"))?;
            (vec![g], Vec::new())
        } else {
            let foot = entry
                .get("groups_available")
                .and_then(Value::as_array)
                .ok_or_else(|| format!("map {map_id}: missing groups_available for mode {mode:?}"))?
                .iter()
                .filter_map(Value::as_i64)
                .collect();
            let vehicle = entry
                .get("vehicle_groups")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().filter_map(Value::as_i64).collect())
                .unwrap_or_default();
            (foot, vehicle)
        };
        for &g in &foot {
            used_groups.insert(g);
            let fids: BTreeSet<i64> = data.groups[&g].iter().copied().collect();
            for fid in fids {
                used_formations.insert(fid);
                if let Some(enemies) = data.formations[&fid]
                    .get("enemies")
                    .and_then(Value::as_array)
                {
                    for slot in enemies {
                        if let Some(eid) = slot.get("enemy_id").and_then(Value::as_i64) {
                            random_enemies.insert(eid);
                            note(eid, Some(map_id), None, None);
                        }
                    }
                }
            }
        }
        for &g in &vehicle {
            used_groups.insert(g);
            let fids: BTreeSet<i64> = data.groups[&g].iter().copied().collect();
            for fid in fids {
                used_formations.insert(fid);
                if let Some(enemies) = data.formations[&fid]
                    .get("enemies")
                    .and_then(Value::as_array)
                {
                    for slot in enemies {
                        if let Some(eid) = slot.get("enemy_id").and_then(Value::as_i64) {
                            random_enemies.insert(eid);
                            note(eid, None, Some(map_id), None);
                        }
                    }
                }
            }
        }
        map_groups.insert(map_id, (foot, vehicle));
    }

    let mut event_rows = serde_json::Map::new();
    let mut event_enemies_all = BTreeSet::new();
    let mut event_enemy_sets: BTreeMap<i64, BTreeSet<i64>> = BTreeMap::new();
    for (&index, scenes) in &scope.battles {
        let mut enemies: BTreeSet<i64> = data.bosses[&index]
            .get("enemies")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|s| s.get("enemy_id").and_then(Value::as_i64))
                    .collect()
            })
            .unwrap_or_default();
        let mut scene_list = scenes.clone();
        if let Some(seated) = scope.battle_enemies.get(&index) {
            for (&eid, why) in seated {
                enemies.insert(eid);
                scene_list.push(why.clone());
            }
        }
        for &eid in &enemies {
            event_enemies_all.insert(eid);
            note(eid, None, None, Some(index));
        }
        let enemy_vec: Vec<i64> = enemies.iter().copied().collect();
        event_enemy_sets.insert(index, enemies);
        event_rows.insert(
            index.to_string(),
            json!({
                "scenes": scene_list,
                "enemies": enemy_vec,
            }),
        );
    }

    let mut abilities = Vec::new();
    let mut all_carriers = BTreeSet::new();
    for (ability, entry) in table {
        let Some(meta) = ledger.get(&ability) else {
            return Err(format!(
                "ability ${ability:02X} {} has no inventory classification",
                entry.name
            ));
        };
        let carriers_map: serde_json::Map<String, Value> = entry
            .carriers
            .iter()
            .map(|(&k, v)| {
                all_carriers.insert(k);
                (k.to_string(), Value::String(v.clone()))
            })
            .collect();
        let carrier_ids: Vec<i64> = entry.carriers.keys().copied().collect();
        let random_carriers: Vec<i64> = carrier_ids
            .iter()
            .copied()
            .filter(|e| random_enemies.contains(e))
            .collect();
        let event_carriers: Vec<i64> = carrier_ids
            .iter()
            .copied()
            .filter(|e| event_enemy_sets.values().any(|s| s.contains(e)))
            .collect();
        let ledger_status = meta
            .status
            .split(' ')
            .next()
            .unwrap_or("")
            .trim_end_matches([',', '-']);
        abilities.push(json!({
            "ability": ability,
            "hex": format!("${ability:02X}"),
            "name": entry.name,
            "effect": entry.effect,
            "class": meta.class,
            "ledger_status": ledger_status,
            "ledger_section": meta.section,
            "carriers": carriers_map,
            "random_carriers": random_carriers,
            "event_carriers": event_carriers,
            "foot_maps": entry.foot_maps.into_iter().collect::<Vec<_>>(),
            "vehicle_maps": entry.vehicle_maps.into_iter().collect::<Vec<_>>(),
            "events": entry.events.into_iter().collect::<Vec<_>>(),
        }));
    }

    let mut maps_json = serde_json::Map::new();
    for (&map_id, reasons) in &scope.maps {
        let (foot, vehicle) = &map_groups[&map_id];
        maps_json.insert(
            format!("{map_id:03X}"),
            json!({
                "symbol": data.map_symbols[&map_id],
                "from": reasons,
                "foot": foot,
                "vehicle": vehicle,
            }),
        );
    }
    let mut enemy_symbols = serde_json::Map::new();
    for eid in all_carriers {
        if let Some(sym) = data.enemies[&eid].get("symbol").and_then(Value::as_str) {
            enemy_symbols.insert(eid.to_string(), Value::String(sym.to_owned()));
        }
    }

    Ok(json!({
        "maps": maps_json,
        "groups": used_groups.into_iter().collect::<Vec<_>>(),
        "formations": used_formations.into_iter().collect::<Vec<_>>(),
        "event_battles": event_rows,
        "random_enemies": random_enemies.into_iter().collect::<Vec<_>>(),
        "event_enemies": event_enemies_all.into_iter().collect::<Vec<_>>(),
        "enemy_symbols": enemy_symbols,
        "abilities": abilities,
    }))
}

/// Render the derived route ability table as Markdown.
#[must_use]
pub fn markdown(result: &Value) -> String {
    let mut out = vec![
        "Maps and the groups they draw".to_owned(),
        String::new(),
        "| map | symbol | named by | groups on foot | vehicle groups |".to_owned(),
        "|---|---|---|---|---|".to_owned(),
    ];
    if let Some(maps) = result.get("maps").and_then(Value::as_object) {
        for (map_id, entry) in maps {
            let symbol = entry.get("symbol").and_then(Value::as_str).unwrap_or("?");
            let from = entry
                .get("from")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join("; ")
                })
                .unwrap_or_default();
            let join_ids = |key: &str| {
                let s = entry
                    .get(key)
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_i64)
                            .map(|n| n.to_string())
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                    .unwrap_or_default();
                if s.is_empty() { "-".to_owned() } else { s }
            };
            out.push(format!(
                "| `{map_id}` | {symbol} | {from} | {} | {} |",
                join_ids("foot"),
                join_ids("vehicle")
            ));
        }
    }
    let symbols = result.get("enemy_symbols").and_then(Value::as_object);
    out.extend([
        String::new(),
        "Event battles".to_owned(),
        String::new(),
        "| index | scenes | enemies |".to_owned(),
        "|---|---|---|".to_owned(),
    ]);
    if let Some(battles) = result.get("event_battles").and_then(Value::as_object) {
        let mut sorted_battles: Vec<(&String, &Value)> = battles.iter().collect();
        sorted_battles.sort_by_key(|(k, _)| k.parse::<i64>().unwrap_or(0));
        for (index, entry) in sorted_battles {
            let scenes = entry
                .get("scenes")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default();
            let names = entry
                .get("enemies")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_i64)
                        .map(|e| {
                            let s = symbols
                                .and_then(|m| m.get(&e.to_string()))
                                .and_then(Value::as_str)
                                .unwrap_or("?");
                            format!("{e} {s}")
                        })
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default();
            out.push(format!("| {index} | {scenes} | {names} |"));
        }
    }
    out.extend([
        String::new(),
        "Abilities the scope can meet".to_owned(),
        String::new(),
        "| ability | effect | class | ledger | carriers | foot maps | vehicle maps | events |"
            .to_owned(),
        "|---|---|---|---|---|---|---|---|".to_owned(),
    ]);
    if let Some(abilities) = result.get("abilities").and_then(Value::as_array) {
        for entry in abilities {
            let carriers = entry
                .get("carriers")
                .and_then(Value::as_object)
                .map(|m| {
                    let mut sorted_carriers: Vec<(&String, &Value)> = m.iter().collect();
                    sorted_carriers.sort_by_key(|(k, _)| k.parse::<i64>().unwrap_or(0));
                    sorted_carriers
                        .into_iter()
                        .map(|(e, how_val)| {
                            let sym = symbols
                                .and_then(|sm| sm.get(e))
                                .and_then(Value::as_str)
                                .unwrap_or("?");
                            let how = how_val.as_str().unwrap_or("");
                            if how == "regular" {
                                format!("{e} {sym}")
                            } else {
                                format!("{e} {sym} ({how})")
                            }
                        })
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default();
            let events = entry
                .get("events")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_i64)
                        .map(|n| n.to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default();
            let events_disp = if events.is_empty() { "-" } else { &events };
            let hex = entry.get("hex").and_then(Value::as_str).unwrap_or("");
            let name = entry.get("name").and_then(Value::as_str).unwrap_or("");
            let effect = entry.get("effect").and_then(Value::as_i64).unwrap_or(0);
            let klass = entry.get("class").and_then(Value::as_str).unwrap_or("");
            let status = entry
                .get("ledger_status")
                .and_then(Value::as_str)
                .unwrap_or("");
            let foot_len = entry
                .get("foot_maps")
                .and_then(Value::as_array)
                .map(Vec::len)
                .unwrap_or(0);
            let veh_len = entry
                .get("vehicle_maps")
                .and_then(Value::as_array)
                .map(Vec::len)
                .unwrap_or(0);
            out.push(format!(
                "| `{hex}` {name} | `${effect:02X}` | {klass} | {status} | {carriers} | {foot_len} | {veh_len} | {events_disp} |"
            ));
        }
    }
    out.join("\n")
}

/// SHA-256 hex digest for each unique path, keyed by path string.
pub fn sha256_of(paths: &[PathBuf]) -> Result<BTreeMap<String, String>, String> {
    let unique: BTreeSet<&PathBuf> = paths.iter().collect();
    let mut out = BTreeMap::new();
    for path in unique {
        let digest = sha256(path).map_err(|err| err.to_string())?;
        out.insert(path.to_string_lossy().into_owned(), digest);
    }
    Ok(out)
}

/// Byte span of the generated block between `DOC_BEGIN` and `DOC_END`.
pub fn doc_block(text: &str) -> Result<(usize, usize), String> {
    let Some(begin) = text.find(DOC_BEGIN) else {
        return Err(format!("no {DOC_BEGIN} ... {DOC_END} block"));
    };
    let Some(end) = text.find(DOC_END) else {
        return Err(format!("no {DOC_BEGIN} ... {DOC_END} block"));
    };
    if end < begin {
        return Err(format!("no {DOC_BEGIN} ... {DOC_END} block"));
    }
    Ok((begin + DOC_BEGIN.len(), end))
}

/// Return `text` with its generated block replaced by `table`.
pub fn with_doc_block(text: &str, table: &str) -> Result<String, String> {
    let (begin, end) = doc_block(text)?;
    Ok(format!(
        "{}\n\n{}\n\n{}",
        &text[..begin],
        table.trim(),
        &text[end..]
    ))
}
