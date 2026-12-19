//! Scene-registry scope definitions and stretch builders for `route_abilities`.
//!
//! Reads `psiv_core::{SCENE_METADATA, SceneRefs}` directly in-process (matching
//! `rust/psiv-compare/src/scene_loads/scope.rs`) rather than spawning an
//! external helper binary.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use psiv_core::{SCENE_METADATA, SceneMeta, SceneRefs};
use serde::Serialize;
use serde_json::{Value, json};

use super::{Data, ROUTE_REL};
use crate::force::{read_text_lf, sha256_bytes};
use crate::host_binary::repo_root;
use crate::paths::join_rel;

/// Scene module whose statics a stretch's `first_scene..last_scene` name.
pub const STRETCH_SCENE_MODULE: &str = "post_zio_cutscenes";
/// Evidence key recording the compiled scene registry hash.
pub const REGISTRY_INPUT: &str = "psiv-scene-loads scene-scope";

/// One registered scene, in `SCENES` order. Fields are declared alphabetically
/// so JSON serialization matches Python `json.dumps(scenes, sort_keys=True)`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ScopeRow {
    pub battles: Vec<u16>,
    pub event: u16,
    pub flight_legs: Vec<String>,
    pub maps: Vec<u16>,
    pub module: &'static str,
    pub name: &'static str,
    pub symbol: &'static str,
}

impl ScopeRow {
    fn of(meta: &SceneMeta) -> Self {
        let refs = SceneRefs::of(meta.scene.ops);
        Self {
            battles: refs.battles,
            event: meta.scene.event.0,
            flight_legs: refs
                .flight_legs
                .iter()
                .map(|leg| format!("{leg:?}"))
                .collect(),
            maps: refs.maps,
            module: meta.module,
            name: meta.scene.name,
            symbol: meta.symbol,
        }
    }
}

/// Every registered scene in `SCENES` order, read directly from `psiv_core`.
#[must_use]
pub fn scene_scope() -> Vec<ScopeRow> {
    SCENE_METADATA.iter().map(ScopeRow::of).collect()
}

/// A slice of the game: the chapters, scenes, and map families that bound it.
#[derive(Clone, Debug, Default)]
pub struct Stretch {
    pub first_chapter: Option<String>,
    pub last_chapter: Option<String>,
    pub first_scene: Option<String>,
    pub last_scene: Option<String>,
    pub extra_maps: Vec<(i64, String)>,
    pub extra_battles: Vec<(i64, String)>,
    pub families: Vec<(String, String)>,
    pub scene_docs: Vec<String>,
    pub extra_enemies: Vec<(i64, i64, String)>,
}

/// The scene documents of the game's last part (`docs/scenes/`, 57..=89, excluding 88).
#[must_use]
pub fn endgame_scene_docs(root: &Path) -> Vec<String> {
    let scenes_dir = join_rel(root, "docs/scenes");
    let Ok(entries) = fs::read_dir(&scenes_dir) else {
        return Vec::new();
    };
    let mut files: Vec<(u32, String)> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.ends_with(".md") {
            continue;
        }
        let Some((num_str, _)) = name.split_once('_') else {
            continue;
        };
        let Ok(num) = num_str.parse::<u32>() else {
            continue;
        };
        if (57..=89).contains(&num) && num != 88 {
            files.push((num, format!("docs/scenes/{name}")));
        }
    }
    files.sort();
    files.into_iter().map(|(_, p)| p).collect()
}

/// Named campaign stretches and their scope definitions.
#[must_use]
pub fn stretches(root: &Path) -> BTreeMap<&'static str, Stretch> {
    let mut map = BTreeMap::new();
    map.insert(
        "zelan-kuran",
        Stretch {
            first_chapter: Some("zelan-wren-canceller".to_owned()),
            last_chapter: Some("kuran-dark-force-1".to_owned()),
            first_scene: Some("SPACESHIP_SABOTAGE".to_owned()),
            last_scene: Some("DARK_FORCE_1_DEFEATED".to_owned()),
            extra_maps: (0..8)
                .map(|n| (0x190 + n, "Kuran interior (scene 45-47's map)".to_owned()))
                .collect(),
            ..Stretch::default()
        },
    );
    map.insert(
        "dezolis-air-castle",
        Stretch {
            first_chapter: Some("dezolis-ice-digger".to_owned()),
            last_chapter: Some("air-castle-arrival".to_owned()),
            extra_maps: [0x170, 0x171, 0x172, 0x173, 0x178, 0x17F, 0x181, 0x184]
                .into_iter()
                .map(|id| (id, "Air Castle walk to the Xe-A-Thoul room".to_owned()))
                .collect(),
            extra_battles: vec![
                (10, "Event_CarnivorousTrees / Event_SavingKyra".to_owned()),
                (14, "Event_XeAThoulBeforeBattle".to_owned()),
                (16, "Event_LashiecAppearance".to_owned()),
                (17, "Event_DarkForce2".to_owned()),
            ],
            ..Stretch::default()
        },
    );
    map.insert(
        "air-castle-ending",
        Stretch {
            families: vec![
                (
                    r"^AirCastle".to_owned(),
                    "Air Castle: Xe-A-Thoul, the fake chest and Lashiec (RunEventsJmpTbl $43-$47, scenes 69-73)".to_owned(),
                ),
                (
                    r"^GaruberkTower".to_owned(),
                    "Garuberk Tower: Dark Force 2 at its seventh part ($37/$38, scenes 57 and 59)".to_owned(),
                ),
                (
                    r"^ClimCenter".to_owned(),
                    "Climate Center: Gy-Laguiah and D.Elm Lars ($3E-$41, scenes 64-67)".to_owned(),
                ),
                (
                    r"^Reshel".to_owned(),
                    "Reshel: the zombie battle ($3D, scene 63)".to_owned(),
                ),
                (
                    r"^(IslandCave|SoldiersTemple)".to_owned(),
                    "Island Cave and the Soldiers' Temple: the Aero Prism ($57-$5A, scene 61)".to_owned(),
                ),
                (
                    r"^Rykros$".to_owned(),
                    "Rykros: Cutscene_Rykros once Dark Force 3 falls (loc_64C1E, scene census 88)".to_owned(),
                ),
                (
                    r"^(VahalFort|WeaponPlant)".to_owned(),
                    "Vahal Fort and the Weapon Plant (scenes 110 and 111)".to_owned(),
                ),
                (
                    r"^(StrengthTower|CourageTower|AngerTower)".to_owned(),
                    "the three towers: De Vars and Sa Lews at the tops ($49-$4C), the Alys fight and Re Faze ($4E, $51, $52, $56; scenes 75-81, 85-86)".to_owned(),
                ),
                (
                    r"^(InnerSanctuary|ElsydeonCave)".to_owned(),
                    "Elsydeon ($39, $4F; scenes 58, 82-83)".to_owned(),
                ),
                (
                    r"^TheEdge".to_owned(),
                    "The Edge: Profound Darkness and the Ending ($53, $54; scenes 87 and 89)".to_owned(),
                ),
            ],
            scene_docs: endgame_scene_docs(root),
            extra_battles: vec![(
                24,
                "Event_AngerTowerAlys (ps4.asm:150697): battle $18".to_owned(),
            )],
            extra_enemies: vec![
                (
                    26,
                    134,
                    "loc_2F8D8 (ps4.asm:61916): Profound Darkness's second form".to_owned(),
                ),
                (
                    26,
                    135,
                    "loc_2EDD8 (ps4.asm:61119): Profound Darkness's third form".to_owned(),
                ),
            ],
            ..Stretch::default()
        },
    );
    map
}

/// Committed documents holding each stretch's generated table block.
#[must_use]
pub fn stretch_docs(root: &Path) -> BTreeMap<&'static str, PathBuf> {
    let mut map = BTreeMap::new();
    map.insert(
        "zelan-kuran",
        join_rel(root, "docs/battle/ENEMY_ABILITIES_ZELAN_TO_KURAN.md"),
    );
    map.insert(
        "dezolis-air-castle",
        join_rel(root, "docs/battle/ENEMY_ABILITIES_AIR_CASTLE.md"),
    );
    map.insert(
        "air-castle-ending",
        join_rel(root, "docs/battle/ENEMY_ABILITIES_ENDGAME.md"),
    );
    map
}

/// Maps and event battles a derivation covers, each with its reason.
#[derive(Clone, Debug, Default)]
pub struct Scope {
    pub maps: BTreeMap<i64, Vec<String>>,
    pub battles: BTreeMap<i64, Vec<String>>,
    pub battle_enemies: BTreeMap<i64, BTreeMap<i64, String>>,
    pub scenes: Vec<Value>,
    pub inputs: Vec<PathBuf>,
    pub registry_sha256: Option<String>,
}

impl Scope {
    /// Snapshot the registered scenes and record the registry's SHA-256.
    pub fn registry(&mut self) -> Vec<ScopeRow> {
        let scenes = scene_scope();
        let bytes = serde_json::to_vec(&scenes).unwrap_or_default();
        self.registry_sha256 = Some(sha256_bytes(&bytes));
        scenes
    }

    pub fn add_map(&mut self, map_id: i64, why: impl Into<String>) {
        let why = why.into();
        let reasons = self.maps.entry(map_id).or_default();
        if !reasons.contains(&why) {
            reasons.push(why);
        }
    }

    pub fn add_battle(&mut self, index: i64, why: impl Into<String>) {
        let why = why.into();
        let reasons = self.battles.entry(index).or_default();
        if !reasons.contains(&why) {
            reasons.push(why);
        }
    }
}

/// `{static: (maps loaded, battles started)}` for `module`'s scenes, in registry order.
#[must_use]
pub fn module_records(scenes: &[ScopeRow], module: &str) -> Vec<(String, Vec<u16>, Vec<u16>)> {
    scenes
        .iter()
        .filter(|scene| scene.module == module)
        .map(|scene| {
            (
                scene.symbol.to_owned(),
                scene.maps.clone(),
                scene.battles.clone(),
            )
        })
        .collect()
}

/// `(maps, battles)` of registered scene `module::symbol`.
pub fn scene_record(
    scenes: &[ScopeRow],
    module: &str,
    symbol: &str,
) -> Result<(Vec<u16>, Vec<u16>), String> {
    module_records(scenes, module)
        .into_iter()
        .find(|(sym, _, _)| sym == symbol)
        .map(|(_, maps, battles)| (maps, battles))
        .ok_or_else(|| format!("no registered scene {module}::{symbol}"))
}

fn parse_data_row(text: &str) -> Option<(String, String)> {
    let marker = "**Data:** `";
    let start = text.find(marker)? + marker.len();
    let rest = &text[start..];
    let (file, rest) = rest.split_once("`, `")?;
    if !file.ends_with(".rs") {
        return None;
    }
    let (symbol, _) = rest.split_once('`')?;
    if symbol.is_empty() {
        return None;
    }
    Some((file.to_owned(), symbol.to_owned()))
}

/// Read a scene document's `**Data:**` row and add its registered maps/battles to `scope`.
pub fn add_scene_doc(scope: &mut Scope, path: &Path) -> Result<(), String> {
    let text = read_text_lf(path).map_err(|err| err.to_string())?;
    let Some((file, symbol)) = parse_data_row(&text) else {
        return Err(format!("{}: no literal scene Data row", path.display()));
    };
    let module = file
        .rsplit('/')
        .next()
        .unwrap_or(&file)
        .strip_suffix(".rs")
        .unwrap_or(&file);
    let registry = scope.registry();
    let (loaded, started) = scene_record(&registry, module, &symbol)
        .map_err(|err| format!("{}: {err}", path.display()))?;
    for &map_id in &loaded {
        scope.add_map(i64::from(map_id), format!("scene {symbol}"));
    }
    for &index in &started {
        scope.add_battle(i64::from(index), symbol.clone());
    }
    scope.scenes.push(json!({
        "document": path.to_string_lossy(),
        "record": symbol,
        "maps": loaded,
        "battles": started,
    }));
    scope.inputs.push(path.to_path_buf());
    Ok(())
}

/// Add every map whose symbol matches regex `pattern`; empty match is an error.
pub fn add_family(scope: &mut Scope, data: &Data, pattern: &str, why: &str) -> Result<(), String> {
    let mut found = Vec::new();
    for (&map_id, symbol) in &data.map_symbols {
        if super::pattern::search(pattern, symbol) {
            found.push(map_id);
        }
    }
    if found.is_empty() {
        return Err(format!("the map pattern {pattern:?} selects no maps"));
    }
    for map_id in found {
        scope.add_map(map_id, why);
    }
    Ok(())
}

/// Build the scope of a named stretch using the repository's default route file.
pub fn stretch_scope(stretch: &Stretch, data: Option<&Data>) -> Result<Scope, String> {
    let root = repo_root();
    let route_path = join_rel(&root, ROUTE_REL);
    stretch_scope_with_route(stretch, data, &route_path, &root)
}

/// Build the scope of a named stretch reading chapters from `route_path`.
pub fn stretch_scope_with_route(
    stretch: &Stretch,
    data: Option<&Data>,
    route_path: &Path,
    root: &Path,
) -> Result<Scope, String> {
    let mut scope = Scope {
        inputs: vec![route_path.to_path_buf()],
        ..Scope::default()
    };
    if let (Some(first_ch), Some(last_ch)) = (&stretch.first_chapter, &stretch.last_chapter) {
        let route_text = read_text_lf(route_path).map_err(|err| err.to_string())?;
        let route_doc: Value = serde_json::from_str(&route_text)
            .map_err(|err| format!("parsing {}: {err}", route_path.display()))?;
        let chapters = route_doc
            .get("chapters")
            .and_then(Value::as_array)
            .ok_or_else(|| format!("{}: missing chapters array", route_path.display()))?;
        let ids: Vec<&str> = chapters
            .iter()
            .filter_map(|c| c.get("id").and_then(Value::as_str))
            .collect();
        let start = ids
            .iter()
            .position(|&id| id == first_ch)
            .ok_or_else(|| format!("route missing chapter {first_ch}"))?;
        let end = ids
            .iter()
            .position(|&id| id == last_ch)
            .ok_or_else(|| format!("route missing chapter {last_ch}"))?;
        for chapter in &chapters[start..=end] {
            let ch_id = chapter.get("id").and_then(Value::as_str).unwrap_or("");
            if let Some(objectives) = chapter.get("objectives").and_then(Value::as_array) {
                for obj in objectives {
                    if let Some(map_id) = obj.get("map").and_then(Value::as_i64) {
                        scope.add_map(map_id, format!("chapter {ch_id}"));
                    }
                }
            }
        }
    }
    if !stretch.families.is_empty() {
        let loaded_data;
        let active_data = match data {
            Some(d) => d,
            None => {
                loaded_data = Data::load_default()?;
                &loaded_data
            }
        };
        for (pattern, why) in &stretch.families {
            add_family(&mut scope, active_data, pattern, why)?;
        }
    }
    for document in &stretch.scene_docs {
        add_scene_doc(&mut scope, &join_rel(root, document))?;
    }
    if let (Some(first_sc), Some(last_sc)) = (&stretch.first_scene, &stretch.last_scene) {
        let registry = scope.registry();
        let records = module_records(&registry, STRETCH_SCENE_MODULE);
        let first = records
            .iter()
            .position(|(sym, _, _)| sym == first_sc)
            .ok_or_else(|| format!("missing scene {first_sc}"))?;
        let last = records
            .iter()
            .position(|(sym, _, _)| sym == last_sc)
            .ok_or_else(|| format!("missing scene {last_sc}"))?;
        for (name, loaded, started) in &records[first..=last] {
            for &map_id in loaded {
                scope.add_map(i64::from(map_id), format!("scene {name}"));
            }
            for &index in started {
                scope.add_battle(i64::from(index), name.clone());
            }
        }
    }
    for &(index, ref why) in &stretch.extra_battles {
        scope.add_battle(index, why.clone());
    }
    for &(map_id, ref why) in &stretch.extra_maps {
        scope.add_map(map_id, why.clone());
    }
    for &(index, enemy, ref why) in &stretch.extra_enemies {
        if !scope.battles.contains_key(&index) {
            return Err(format!(
                "extra enemy {enemy} names battle {index}, which the stretch does not reach"
            ));
        }
        scope
            .battle_enemies
            .entry(index)
            .or_default()
            .insert(enemy, why.clone());
    }
    Ok(scope)
}

/// Build an explicit scope from a map-symbol pattern and scene documents.
pub fn pattern_scope(data: &Data, pattern: &str, scene_docs: &[PathBuf]) -> Result<Scope, String> {
    let mut scope = Scope::default();
    add_family(&mut scope, data, pattern, &format!("pattern {pattern:?}"))?;
    for path in scene_docs {
        add_scene_doc(&mut scope, path)?;
    }
    Ok(scope)
}
