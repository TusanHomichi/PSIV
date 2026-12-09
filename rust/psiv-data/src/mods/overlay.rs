//! In-memory pack overlay layer: resolves patched JSON tables and mod assets
//! without mirroring `runtime-pack/` into a staging folder (#791).
//!
//! [`PackOverlay`] owns the read-only view over a base runtime pack plus zero
//! or more active mods in load order:
//!
//! - Patched JSON tables (and reconciled live-palette map metadata) live in
//!   memory and are consumed directly by [`GameData::load_overlay`],
//!   [`BattleFiles::load_overlay`], and the rest of `psiv-data`'s loaders.
//! - Replacement assets resolve directly from active mods' `assets/` folders in
//!   reverse load order (latest mod wins) before falling back to `base_pack`.
//! - Neither `base_pack` nor any staging directory under `mods/` is ever
//!   written or mutated.

use super::{
    DiscoveredMod, MOD_ASSETS_DIR, MOD_MANIFEST_FILE, MOD_PATCHES_DIR, MOD_SCENES_DIR, ModError,
    ModManifest, collect_relative_files, map_art, normalize_rel,
    patch::{self, AddedRecordOwners, DeletedRecords, TouchedRecords},
    tables::MAPS_JSON,
    validate_mod_dependencies,
};
use crate::error::DataError;
use crate::scene_script::parse_scene_script;
use crate::{BattleFiles, ContentsType, DataSceneProgram, GameData, MapId};
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// How one pack-relative file is supplied by an active mod layer.
#[derive(Debug, Clone, PartialEq, Eq)]
enum FileOverride {
    /// JSON table patched in memory (or reconciled for live-palette map art).
    Memory(String),
    /// Replacement asset residing directly inside the winning mod's `assets/`.
    ModAsset(PathBuf),
}

/// How one pack-relative file resolves after layer lookup.
enum ResolvedFile<'a> {
    /// JSON table held in memory.
    Memory(&'a str),
    /// On-disk mod asset or base-pack fallback file.
    Disk(PathBuf),
}

/// Validated pack records loaded alongside a [`PackOverlay`].
///
/// Returned by [`PackOverlay::load_validated`] so callers such as the Godot
/// shell can reuse the already-validated records instead of parsing them twice.
#[derive(Debug, Clone)]
pub struct ValidatedPack {
    /// Validated [`GameData`] loaded from the overlay.
    pub game_data: GameData,
    /// Validated [`BattleFiles`] when `battle/enemies.json` is present.
    pub battle_files: Option<BattleFiles>,
    /// Validated [`crate::battle::CommandUiArt`] when present.
    pub command_ui_art: Option<crate::battle::CommandUiArt>,
    /// Validated [`crate::battle::DamageDigitArt`] when present.
    pub damage_digit_art: Option<crate::battle::DamageDigitArt>,
}

/// Read-only overlaid view of a base runtime pack plus zero or more active mods.
///
/// Patched JSON tables are merged in memory and replacement assets resolve
/// directly from active mods' `assets/` directories (latest mod in load order
/// wins) before falling back to `base_pack`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackOverlay {
    base_pack: PathBuf,
    active: Vec<ModManifest>,
    mod_roots: Vec<PathBuf>,
    patched_files: Vec<String>,
    replaced_assets: Vec<String>,
    overrides: BTreeMap<String, FileOverride>,
    provenance: BTreeMap<String, String>,
    asset_layers: BTreeMap<String, usize>,
    added_record_owners: AddedRecordOwners,
    touched_records: TouchedRecords,
    deleted_records: DeletedRecords,
    mod_scenes: BTreeMap<u16, DataSceneProgram>,
    mod_scene_sources: BTreeMap<u16, (String, String)>,
}

impl PackOverlay {
    /// Constructs an unmodified view backed directly by `base_pack`.
    #[must_use]
    pub fn base(base_pack: impl Into<PathBuf>) -> Self {
        Self {
            base_pack: base_pack.into(),
            active: Vec::new(),
            mod_roots: Vec::new(),
            patched_files: Vec::new(),
            replaced_assets: Vec::new(),
            overrides: BTreeMap::new(),
            provenance: BTreeMap::new(),
            asset_layers: BTreeMap::new(),
            added_record_owners: AddedRecordOwners::new(),
            touched_records: TouchedRecords::new(),
            deleted_records: DeletedRecords::new(),
            mod_scenes: BTreeMap::new(),
            mod_scene_sources: BTreeMap::new(),
        }
    }

    /// Layers `mods` in order over `base_pack` in memory and runs the full
    /// fail-closed schema validation (`GameData`, `BattleFiles`, command UI
    /// art, damage digit art).
    ///
    /// When `mods` is empty, returns [`PackOverlay::base`] without reading
    /// `base_pack`. Never mutates `base_pack` and never writes to disk.
    pub fn load(base_pack: &Path, mods: &[DiscoveredMod]) -> Result<Self, ModError> {
        if mods.is_empty() {
            return Ok(Self::base(base_pack));
        }
        Self::load_validated(base_pack, mods).map(|(overlay, _)| overlay)
    }

    /// Layers `mods` in order over `base_pack` in memory, runs full fail-closed
    /// schema validation, and returns both the overlay and the loaded records.
    pub fn load_validated(
        base_pack: &Path,
        mods: &[DiscoveredMod],
    ) -> Result<(Self, ValidatedPack), ModError> {
        let overlay = Self::build_in_memory(base_pack, mods)?;
        let validated = overlay.validate()?;
        Ok((overlay, validated))
    }

    /// Builds the in-memory overlay (patches, asset lookup map, and live-palette
    /// map art reconciliation) without running the full `GameData` loader.
    pub(crate) fn build_in_memory(
        base_pack: &Path,
        mods: &[DiscoveredMod],
    ) -> Result<Self, ModError> {
        if mods.is_empty() {
            return Ok(Self::base(base_pack));
        }
        validate_mod_dependencies(mods)?;

        let mut overlay = Self {
            base_pack: base_pack.to_path_buf(),
            active: mods.iter().map(|m| m.manifest.clone()).collect(),
            mod_roots: mods.iter().map(|m| m.root.clone()).collect(),
            patched_files: Vec::new(),
            replaced_assets: Vec::new(),
            overrides: BTreeMap::new(),
            provenance: BTreeMap::new(),
            asset_layers: BTreeMap::new(),
            added_record_owners: AddedRecordOwners::new(),
            touched_records: TouchedRecords::new(),
            deleted_records: DeletedRecords::new(),
            mod_scenes: BTreeMap::new(),
            mod_scene_sources: BTreeMap::new(),
        };
        // One parsed tree per patched file, carried across mods so each later
        // patch applies to the tree the earlier ones left, then rendered once.
        let mut patched: BTreeMap<String, serde_json::Value> = BTreeMap::new();

        for (mod_idx, m) in mods.iter().enumerate() {
            let mod_id = &m.manifest.id;
            let patches_root = m.root.join(MOD_PATCHES_DIR);
            if patches_root.is_dir() {
                let files = collect_relative_files(&patches_root, mod_id, MOD_PATCHES_DIR)?;
                for rel in files {
                    let rel_str = normalize_rel(&rel, mod_id, MOD_PATCHES_DIR)?;
                    let patch_label = format!("{MOD_PATCHES_DIR}/{rel_str}");
                    if rel_str == "manifest.json" {
                        return Err(ModError::new(
                            mod_id,
                            patch_label,
                            "pack manifest.json cannot be patched by a mod",
                        ));
                    }
                    if !rel_str.ends_with(".json") {
                        return Err(ModError::new(
                            mod_id,
                            patch_label,
                            "patch files must have a .json extension",
                        ));
                    }
                    if let Some(&layer) = overlay.asset_layers.get(&rel_str) {
                        return Err(ModError::new(
                            mod_id,
                            patch_label,
                            format!(
                                "`{rel_str}` is an asset mod `{}` supplies, not a base pack \
                                 table; patches apply only over the base pack",
                                mods[layer].manifest.id
                            ),
                        ));
                    }
                    let tree = match patched.entry(rel_str.clone()) {
                        Entry::Occupied(entry) => entry.into_mut(),
                        Entry::Vacant(entry) => {
                            let base_path = base_pack.join(&rel_str);
                            if !base_path.is_file() {
                                return Err(ModError::new(
                                    mod_id,
                                    patch_label,
                                    format!("base pack has no `{rel_str}` to patch"),
                                ));
                            }
                            let base_text = fs::read_to_string(&base_path).map_err(|error| {
                                ModError::new(
                                    mod_id,
                                    &rel_str,
                                    format!("could not read base file: {error}"),
                                )
                            })?;
                            let base_json = serde_json::from_str(&base_text).map_err(|error| {
                                ModError::new(
                                    mod_id,
                                    &rel_str,
                                    format!("base JSON invalid: {error}"),
                                )
                            })?;
                            entry.insert(base_json)
                        }
                    };
                    let patch_text =
                        fs::read_to_string(patches_root.join(&rel)).map_err(|error| {
                            ModError::new(
                                mod_id,
                                &patch_label,
                                format!("could not read patch: {error}"),
                            )
                        })?;
                    let patch_json: serde_json::Value =
                        serde_json::from_str(&patch_text).map_err(|error| {
                            ModError::new(
                                mod_id,
                                &patch_label,
                                format!("invalid patch JSON: {error}"),
                            )
                        })?;
                    patch::apply_json_patch_tracked(
                        tree,
                        &patch_json,
                        &rel_str,
                        mod_id,
                        &mut overlay.added_record_owners,
                        &mut overlay.touched_records,
                        &mut overlay.deleted_records,
                    )
                    .map_err(|detail| ModError::new(mod_id, &patch_label, detail))?;
                    overlay.provenance.insert(rel_str, mod_id.clone());
                }
            }

            let assets_root = m.root.join(MOD_ASSETS_DIR);
            if assets_root.is_dir() {
                let files = collect_relative_files(&assets_root, mod_id, MOD_ASSETS_DIR)?;
                for rel in files {
                    let rel_str = normalize_rel(&rel, mod_id, MOD_ASSETS_DIR)?;
                    if rel_str == "manifest.json" {
                        return Err(ModError::new(
                            mod_id,
                            format!("{MOD_ASSETS_DIR}/{rel_str}"),
                            "manifest.json cannot be replaced as a raw asset; patch individual tables instead",
                        ));
                    }
                    if let Some(detail) = json_asset_conflict(base_pack, &rel_str) {
                        return Err(ModError::new(
                            mod_id,
                            format!("{MOD_ASSETS_DIR}/{rel_str}"),
                            detail,
                        ));
                    }
                    let src = assets_root.join(&rel);
                    overlay
                        .overrides
                        .insert(rel_str.clone(), FileOverride::ModAsset(src));
                    overlay.provenance.insert(rel_str.clone(), mod_id.clone());
                    overlay.asset_layers.insert(rel_str, mod_idx);
                }
            }

            let scenes_root = m.root.join(MOD_SCENES_DIR);
            if scenes_root.is_dir() {
                let mut files = collect_relative_files(&scenes_root, mod_id, MOD_SCENES_DIR)?;
                files.sort();
                let mut mod_seen_scenes: BTreeMap<u16, String> = BTreeMap::new();
                for rel in files {
                    let rel_str = normalize_rel(&rel, mod_id, MOD_SCENES_DIR)?;
                    let scene_label = format!("{MOD_SCENES_DIR}/{rel_str}");
                    let raw = fs::read_to_string(scenes_root.join(&rel)).map_err(|error| {
                        ModError::new(
                            mod_id,
                            &scene_label,
                            format!("could not read scene file: {error}"),
                        )
                    })?;
                    let program = if rel_str.ends_with(".script") {
                        parse_scene_script(&raw)
                            .map_err(|err| ModError::new(mod_id, &scene_label, err.to_string()))?
                    } else if rel_str.ends_with(".json") {
                        DataSceneProgram::from_json(&raw)
                            .map_err(|err| ModError::new(mod_id, &scene_label, err.to_string()))?
                    } else {
                        return Err(ModError::new(
                            mod_id,
                            scene_label,
                            "scene files must have a `.script` or `.json` extension",
                        ));
                    };
                    if let Some(prev_file) =
                        mod_seen_scenes.insert(program.event_id, scene_label.clone())
                    {
                        return Err(ModError::new(
                            mod_id,
                            scene_label,
                            format!(
                                "duplicate scene event_id 0x{:04X} inside the same mod (already defined by `{prev_file}`)",
                                program.event_id
                            ),
                        ));
                    }
                    let event_id = program.event_id;
                    overlay.mod_scenes.insert(event_id, program);
                    overlay
                        .mod_scene_sources
                        .insert(event_id, (mod_id.clone(), scene_label));
                }
            }
        }

        for (rel_str, tree) in patched {
            let rendered = serde_json::to_string(&tree).map_err(|error| {
                let owner = overlay
                    .provenance
                    .get(&rel_str)
                    .map_or("overlay", String::as_str);
                ModError::new(
                    owner,
                    &rel_str,
                    format!("could not serialize JSON: {error}"),
                )
            })?;
            overlay
                .overrides
                .insert(rel_str.clone(), FileOverride::Memory(rendered));
            overlay.patched_files.push(rel_str);
        }
        overlay.replaced_assets = overlay.asset_layers.keys().cloned().collect();
        map_art::reconcile_replaced_map_update_images(&mut overlay)?;
        Ok(overlay)
    }

    /// Runs the full fail-closed schema loaders and cross-table reference
    /// checks against this overlay and attributes any defect to the offending
    /// mod, file, and location.
    pub fn validate(&self) -> Result<ValidatedPack, ModError> {
        let game_data =
            GameData::load_overlay(self).map_err(|error| self.attribute_data_error(&error))?;
        let battle_files = if self.is_file("battle/enemies.json") {
            Some(
                BattleFiles::load_overlay(self)
                    .map_err(|error| self.attribute_data_error(&error))?,
            )
        } else {
            None
        };
        self.validate_cross_pack_refs(&game_data, battle_files.as_ref())
            .map_err(|error| self.attribute_data_error_with_maps(&error, Some(&game_data)))?;
        self.validate_entry_overrides(&game_data)?;
        let command_ui_art = if self.is_file(crate::battle::COMMAND_UI_ART_PATH) {
            Some(
                crate::battle::CommandUiArt::load_overlay(self)
                    .map_err(|error| self.attribute_data_error(&error))?,
            )
        } else {
            None
        };
        let damage_digit_art = if self.is_file(crate::battle::DAMAGE_DIGIT_ART_PATH) {
            Some(
                crate::battle::DamageDigitArt::load_overlay(self)
                    .map_err(|error| self.attribute_data_error(&error))?,
            )
        } else {
            None
        };
        Ok(ValidatedPack {
            game_data,
            battle_files,
            command_ui_art,
            damage_digit_art,
        })
    }

    /// Validates the references between tables that no single loader sees:
    /// treasure chests and shop stock naming `battle/equipment.json` items,
    /// and mod-added or mod-edited NPCs naming `dialogue/trees.json` entries.
    ///
    /// Each of those references starts in a map, the equipment table or the
    /// shop table, so when no mod patched one of them the base pack's own
    /// references are all there is, and there is nothing new to check.
    fn validate_cross_pack_refs(
        &self,
        game_data: &GameData,
        battle_files: Option<&BattleFiles>,
    ) -> Result<(), DataError> {
        let feeds_a_reference = |rel: &str| {
            MAPS_JSON.matches(rel)
                || rel == "battle/equipment.json"
                || rel == "shops.json"
                || rel == "dialogue/trees.json"
                || rel == "battle/formations.json"
        };
        if !self.patched_files.iter().any(|rel| feeds_a_reference(rel)) {
            return Ok(());
        }

        if let Some(battle) = battle_files {
            let valid_items: BTreeSet<u16> = battle
                .equipment
                .items
                .iter()
                .map(|item| u16::from(item.id))
                .collect();
            for (map_id, record) in game_data.maps() {
                for (pos, chest) in record.treasure_chests.iter().enumerate() {
                    if chest.contents_type == ContentsType::Item
                        && let Some(item_id) = chest.item_id
                        && !valid_items.contains(&item_id)
                    {
                        return Err(DataError::validation(
                            map_id,
                            format!("treasure_chests[{pos}].item_id"),
                            format!(
                                "treasure chest index {} references unknown item_id {item_id} (not in battle/equipment.json)",
                                chest.index
                            ),
                        ));
                    }
                }
            }
            // A shop selling an item with no record would show a blank row and
            // hand the player an item the battle tables cannot describe.
            if let Some(shops) = game_data.shops() {
                for inventory in &shops.inventories {
                    for (pos, item) in inventory.items.iter().enumerate() {
                        if !valid_items.contains(&u16::from(item.item_id)) {
                            return Err(DataError::invalid_table(
                                self.logical_path("shops.json"),
                                format!(
                                    "inventory {} items[{pos}] sells item_id {}, which \
                                     battle/equipment.json does not define",
                                    inventory.index, item.item_id
                                ),
                            ));
                        }
                    }
                }
            }
            self.validate_deleted_formation_refs(battle)?;
        }

        self.validate_deleted_dialogue_refs(game_data)?;

        // Strict check for any mod-added or mod-edited NPC dialogue reference
        // (even on retail MileHouse maps). Only the NPCs a patch touched can
        // carry a new reference, so only those are looked up.
        let touched_npcs: Vec<(&str, &str)> = self
            .touched_records
            .iter()
            .filter(|(_, table, _)| table == "npcs")
            .map(|(file, _, key)| (file.as_str(), key.as_str()))
            .collect();
        if touched_npcs.is_empty() {
            return Ok(());
        }
        let Some(dialogue) = game_data.dialogue() else {
            return Ok(());
        };
        let map_by_file: BTreeMap<&str, MapId> = game_data
            .manifest()
            .maps
            .iter()
            .map(|entry| (entry.json.as_str(), entry.id))
            .collect();
        for (file, key) in touched_npcs {
            let Some(record) = map_by_file.get(file).and_then(|&id| game_data.map(id)) else {
                continue;
            };
            // A touched NPC a later patch removed has no reference left.
            let Some((pos, npc)) = record
                .npcs
                .iter()
                .enumerate()
                .find(|(_, npc)| npc.index.to_string() == key)
            else {
                continue;
            };
            if dialogue
                .entry(record.dialogue_tree, npc.dialogue_id)
                .is_none()
            {
                let count = dialogue
                    .tree(record.dialogue_tree)
                    .map_or(0, |t| t.entries.len());
                return Err(DataError::validation(
                    record.id,
                    format!("npcs[{pos}].dialogue_id"),
                    format!(
                        "npc index {} references dialogue_id {} in tree {}, which has {count} entries",
                        npc.index, npc.dialogue_id, record.dialogue_tree
                    ),
                ));
            }
        }
        Ok(())
    }

    fn validate_deleted_formation_refs(&self, battle: &BattleFiles) -> Result<(), DataError> {
        let deleted: BTreeSet<u16> = self
            .deleted_records
            .keys()
            .filter(|(f, t, _)| f == "battle/formations.json" && t == "formations")
            .filter_map(|(_, _, k)| k.parse::<u16>().ok())
            .collect();
        if deleted.is_empty() {
            return Ok(());
        }
        let valid: BTreeSet<u16> = battle
            .formations
            .formations
            .iter()
            .filter_map(|f| f.id)
            .collect();
        for group in battle
            .formations
            .encounter_groups
            .iter()
            .flat_map(|g| &g.groups)
        {
            for (pos, &fid) in group.formation_ids.iter().enumerate() {
                if deleted.contains(&fid) && !valid.contains(&fid) {
                    return Err(DataError::invalid_table(
                        self.logical_path("battle/formations.json"),
                        format!(
                            "encounter group {} formation_ids[{pos}] references deleted formation_id {fid}",
                            group.group
                        ),
                    ));
                }
            }
        }
        Ok(())
    }

    fn validate_deleted_dialogue_refs(&self, game_data: &GameData) -> Result<(), DataError> {
        let mut deleted_by_tree: BTreeMap<u8, BTreeSet<u16>> = BTreeMap::new();
        for (file, table, key) in self.deleted_records.keys() {
            if file == "dialogue/trees.json"
                && let Some(tree_str) = table
                    .strip_prefix("trees.")
                    .and_then(|r| r.strip_suffix(".entries"))
                && let (Ok(tree_id), Ok(entry_id)) = (tree_str.parse::<u8>(), key.parse::<u16>())
            {
                deleted_by_tree.entry(tree_id).or_default().insert(entry_id);
            }
        }
        let Some(dialogue) = (!deleted_by_tree.is_empty())
            .then(|| game_data.dialogue())
            .flatten()
        else {
            return Ok(());
        };
        for (_, record) in game_data.maps() {
            let Some(deleted_ids) = deleted_by_tree.get(&record.dialogue_tree) else {
                continue;
            };
            for (pos, npc) in record.npcs.iter().enumerate() {
                if deleted_ids.contains(&npc.dialogue_id)
                    && dialogue
                        .entry(record.dialogue_tree, npc.dialogue_id)
                        .is_none()
                {
                    return Err(DataError::validation(
                        record.id,
                        format!("npcs[{pos}].dialogue_id"),
                        format!(
                            "npc index {} references deleted dialogue_id {} in tree {} (dialogue/trees.json)",
                            npc.index, npc.dialogue_id, record.dialogue_tree
                        ),
                    ));
                }
            }
            for effect in &record.map_effects {
                for write in effect.paths.iter().flat_map(|p| &p.writes) {
                    if write.kind == "object_dialogue"
                        && let Some(id) = write.dialogue_id
                        && deleted_ids.contains(&id)
                        && dialogue.entry(record.dialogue_tree, id).is_none()
                    {
                        return Err(DataError::validation(
                            record.id,
                            format!("map_effects[{}].dialogue_id", effect.entry),
                            format!(
                                "map effect entry {} references deleted dialogue_id {} in tree {} (dialogue/trees.json)",
                                effect.entry, id, record.dialogue_tree
                            ),
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    fn validate_entry_overrides(&self, game_data: &GameData) -> Result<(), ModError> {
        for m in &self.active {
            let Some(map_id) = m.entry_map else {
                continue;
            };
            if game_data.map(MapId(map_id)).is_none() {
                return Err(ModError::new(
                    &m.id,
                    MOD_MANIFEST_FILE,
                    format!("entry_map 0x{map_id:04X} does not exist in pack"),
                ));
            }
            let spawn_idx = m.entry_spawn.unwrap_or(0);
            let incoming_warps = game_data
                .maps()
                .flat_map(|(_, r)| r.warps.iter())
                .filter(|w| w.target.id == MapId(map_id))
                .count();
            if incoming_warps == 0 {
                if spawn_idx > 0 {
                    return Err(ModError::new(
                        &m.id,
                        MOD_MANIFEST_FILE,
                        format!(
                            "entry_spawn {spawn_idx} is out of range for entry_map 0x{map_id:04X} (no incoming warps; omit entry_spawn or use 0)"
                        ),
                    ));
                }
            } else if usize::from(spawn_idx) >= incoming_warps {
                return Err(ModError::new(
                    &m.id,
                    MOD_MANIFEST_FILE,
                    format!(
                        "entry_spawn {spawn_idx} is out of range for entry_map 0x{map_id:04X} (pack has {incoming_warps} incoming warp(s), valid indices 0..{incoming_warps})"
                    ),
                ));
            }
        }
        Ok(())
    }

    /// The unmodified base pack directory.
    #[must_use]
    pub fn base_pack(&self) -> &Path {
        &self.base_pack
    }

    /// Active mods in exact load order (empty for an unmodified pack).
    #[must_use]
    pub fn active_mods(&self) -> &[ModManifest] {
        &self.active
    }

    /// Whether one or more mods are active on this overlay.
    #[must_use]
    pub fn is_modded(&self) -> bool {
        !self.active.is_empty()
    }

    /// Pack-relative JSON paths modified by active mods' `patches/`.
    #[must_use]
    pub fn patched_files(&self) -> &[String] {
        &self.patched_files
    }

    /// Pack-relative asset paths supplied by active mods' `assets/`.
    #[must_use]
    pub fn replaced_assets(&self) -> &[String] {
        &self.replaced_assets
    }

    /// Winning mod load-order index (0-based) that supplied `rel_path` via
    /// `assets/`, or `None` when `rel_path` comes from the base pack.
    #[must_use]
    pub fn asset_layer(&self, rel_path: &str) -> Option<usize> {
        let norm = normalize_pack_rel_path(rel_path)?;
        self.asset_layers.get(&norm).copied()
    }

    /// Whether a live-palette `map_update_images` redirect `image_rel -> index_rel`
    /// is stale because a mod replaced `image_rel` at a strictly newer layer than
    /// `index_rel` (or without replacing `index_rel` at all). Either path may be
    /// spelled in any form [`Self::resolve_asset`] accepts.
    #[must_use]
    pub fn map_redirect_is_stale(&self, image_rel: &str, index_rel: &str) -> bool {
        map_art::redirect_is_stale(&self.asset_layers, image_rel, index_rel)
    }

    fn resolve(&self, rel_path: &str) -> Option<ResolvedFile<'_>> {
        let norm = normalize_pack_rel_path(rel_path)?;
        Some(match self.overrides.get(&norm) {
            Some(FileOverride::Memory(text)) => ResolvedFile::Memory(text.as_str()),
            Some(FileOverride::ModAsset(path)) => ResolvedFile::Disk(path.clone()),
            None => ResolvedFile::Disk(self.base_pack.join(&norm)),
        })
    }

    fn resolve_io(&self, rel_path: &str) -> io::Result<ResolvedFile<'_>> {
        self.resolve(rel_path).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("invalid pack-relative path: {rel_path:?}"),
            )
        })
    }

    /// Resolves a pack-relative disk asset path, checking active mods' `assets/`
    /// in reverse load order (latest mod wins) before falling back to `base_pack`.
    ///
    /// Returns `None` if `rel_path` is empty, absolute, contains `..` traversal,
    /// or names a JSON file overridden purely in memory (read those via
    /// [`Self::read_text`] or [`Self::read_asset_bytes`]).
    #[must_use]
    pub fn resolve_asset(&self, rel_path: &str) -> Option<PathBuf> {
        match self.resolve(rel_path)? {
            ResolvedFile::Disk(path) => Some(path),
            ResolvedFile::Memory(_) => None,
        }
    }

    /// Mod-authored [`DataSceneProgram`]s loaded from active mods' `scenes/*.script`
    /// and `scenes/*.json` files in load order (latest mod wins on `event_id`).
    #[must_use]
    pub fn mod_scenes(&self) -> &BTreeMap<u16, DataSceneProgram> {
        &self.mod_scenes
    }

    /// Winning `(mod_id, file)` provenance for a mod-authored scene `event_id`.
    #[must_use]
    pub fn mod_scene_source(&self, event_id: u16) -> Option<(&str, &str)> {
        self.mod_scene_sources
            .get(&event_id)
            .map(|(mod_id, file)| (mod_id.as_str(), file.as_str()))
    }

    /// Starting `(map_id, spawn_index)` override from the latest active mod that
    /// declares `entry_map`, if any.
    #[must_use]
    pub fn entry_override(&self) -> Option<(u16, u16)> {
        self.active
            .iter()
            .rev()
            .find_map(|m| m.entry_map.map(|map| (map, m.entry_spawn.unwrap_or(0))))
    }

    /// Whether any active mod declares `replaces_base: true`.
    #[must_use]
    pub fn has_total_conversion(&self) -> bool {
        self.active.iter().any(|m| m.replaces_base)
    }

    /// Resolves the first existing file from `rel_candidates` using mod priority
    /// before extension order: checks all candidates in the highest-priority
    /// mod's `assets/`, then earlier mods, then falls back to `base_pack`.
    #[must_use]
    pub fn resolve_first_by_mod_priority(&self, rel_candidates: &[String]) -> Option<PathBuf> {
        let norms: Vec<String> = rel_candidates
            .iter()
            .filter_map(|rel| normalize_pack_rel_path(rel))
            .collect();
        for root in self.mod_roots.iter().rev() {
            let assets_dir = root.join(MOD_ASSETS_DIR);
            for norm in &norms {
                let candidate = assets_dir.join(norm);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
        for norm in &norms {
            let candidate = self.base_pack.join(norm);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        None
    }

    /// Whether `rel_path` exists in the overlaid pack (either as an in-memory
    /// patched file, a mod asset, or a base pack file).
    #[must_use]
    pub fn is_file(&self, rel_path: &str) -> bool {
        match self.resolve(rel_path) {
            Some(ResolvedFile::Memory(_)) => true,
            Some(ResolvedFile::Disk(path)) => path.is_file(),
            None => false,
        }
    }

    /// Reads raw bytes for `rel_path` from the overlay (in-memory patched JSON,
    /// winning mod asset, or base pack fallback).
    pub fn read_asset_bytes(&self, rel_path: &str) -> io::Result<Vec<u8>> {
        match self.resolve_io(rel_path)? {
            ResolvedFile::Memory(text) => Ok(text.as_bytes().to_vec()),
            ResolvedFile::Disk(path) => fs::read(path),
        }
    }

    /// Reads UTF-8 text for `rel_path` from the overlay (in-memory patched JSON,
    /// winning mod asset, or base pack fallback).
    pub fn read_text(&self, rel_path: &str) -> io::Result<String> {
        match self.resolve_io(rel_path)? {
            ResolvedFile::Memory(text) => Ok(text.to_owned()),
            ResolvedFile::Disk(path) => fs::read_to_string(path),
        }
    }

    pub(crate) fn asset_layers(&self) -> &BTreeMap<String, usize> {
        &self.asset_layers
    }

    pub(crate) fn override_keys(&self) -> impl Iterator<Item = &str> {
        self.overrides.keys().map(String::as_str)
    }

    pub(crate) fn insert_memory_override(&mut self, rel_path: String, text: String) {
        self.overrides.insert(rel_path, FileOverride::Memory(text));
    }

    /// Logical path reported in [`DataError`]s (`base_pack.join(rel_path)`).
    pub(crate) fn logical_path(&self, rel_path: &str) -> PathBuf {
        self.base_pack.join(rel_path)
    }

    pub(crate) fn read_text_data(&self, rel_path: &str) -> Result<String, DataError> {
        let path = self.logical_path(rel_path);
        self.read_text(rel_path)
            .map_err(|error| DataError::io(&path, error))
    }

    pub(crate) fn read_bytes_data(&self, rel_path: &str) -> Result<Vec<u8>, DataError> {
        let path = self.logical_path(rel_path);
        self.read_asset_bytes(rel_path)
            .map_err(|error| DataError::io(&path, error))
    }

    pub(crate) fn read_json_data<T: serde::de::DeserializeOwned>(
        &self,
        rel_path: &str,
    ) -> Result<T, DataError> {
        let path = self.logical_path(rel_path);
        let text = self
            .read_text(rel_path)
            .map_err(|error| DataError::io(&path, error))?;
        serde_json::from_str(&text).map_err(|error| DataError::json(&path, error))
    }

    fn attribute_data_error(&self, error: &DataError) -> ModError {
        self.attribute_data_error_with_maps(error, None)
    }

    fn attribute_data_error_with_maps(
        &self,
        error: &DataError,
        game_data: Option<&GameData>,
    ) -> ModError {
        let message = error.to_string();
        let rel_file = extract_error_file(error, &self.base_pack)
            .or_else(|| self.resolve_map_or_sprite_error_file(error, game_data))
            .unwrap_or_else(|| {
                self.provenance
                    .keys()
                    .find(|rel| message.contains(rel.as_str()))
                    .cloned()
                    .unwrap_or_else(|| "pack".to_owned())
            });
        let mod_id = self
            .provenance
            .get(&rel_file)
            .cloned()
            .or_else(|| {
                if let DataError::Validation { field, .. } = error
                    && field.contains("dialogue")
                {
                    return self.provenance.get("dialogue/trees.json").cloned();
                }
                None
            })
            .or_else(|| {
                self.provenance
                    .iter()
                    .find(|(rel, _)| message.contains(rel.as_str()))
                    .map(|(_, id)| id.clone())
            })
            .unwrap_or_else(|| {
                self.active
                    .last()
                    .map(|m| m.id.clone())
                    .unwrap_or_else(|| "unknown".to_owned())
            });
        ModError::new(mod_id, rel_file, message)
    }

    fn resolve_map_or_sprite_error_file(
        &self,
        error: &DataError,
        game_data: Option<&GameData>,
    ) -> Option<String> {
        let map_id = match error {
            DataError::Validation { map, .. } => Some(*map),
            DataError::Sprite { who, .. } => parse_map_id_from_who(who),
            _ => None,
        };
        if let Some(map_id) = map_id {
            if let Some(gd) = game_data
                && let Some(entry) = gd.manifest().entry(map_id)
            {
                return Some(entry.json.clone());
            }
            if let Ok(manifest) = self.read_json_data::<crate::Manifest>("manifest.json")
                && let Some(entry) = manifest.entry(map_id)
            {
                return Some(entry.json.clone());
            }
        }
        None
    }
}

fn parse_map_id_from_who(who: &str) -> Option<MapId> {
    let rest = who.strip_prefix("map ")?;
    let token = rest.split_whitespace().next()?;
    crate::hex::parse_prefixed_u16(token).map(MapId)
}

/// Why a mod may not supply `rel` through `assets/`, when it is JSON the pack
/// reads as a table.
///
/// Tables change through `patches/`, where every edit is checked against the
/// base record's schema. A whole replacement file under `assets/` would skip
/// that check and, for a file another mod patches, silently win over the
/// patched copy. A table path the base pack lacks has no record to check an
/// asset against. Other new JSON, which `diff_packs` exports as an asset, is
/// allowed.
pub(super) fn json_asset_conflict(base_pack: &Path, rel: &str) -> Option<String> {
    if !rel.ends_with(".json") {
        return None;
    }
    if base_pack.join(rel).is_file() {
        return Some(format!(
            "the base pack's `{rel}` changes through `{MOD_PATCHES_DIR}/{rel}`, which checks \
             the edit; a replacement under `{MOD_ASSETS_DIR}/` would skip that check"
        ));
    }
    super::schema_check::is_patchable_table(rel).then(|| {
        format!(
            "`{rel}` is a pack table path, and the base pack has no such table to check \
             an asset against"
        )
    })
}

/// Normalizes a pack-relative path to forward-slash form, rejecting empty,
/// absolute, drive-prefixed, and `..` traversal paths.
pub(crate) fn normalize_pack_rel_path(rel_path: &str) -> Option<String> {
    if rel_path.is_empty() || rel_path.starts_with('/') || rel_path.starts_with('\\') {
        return None;
    }
    if rel_path.as_bytes().get(1) == Some(&b':') && rel_path.as_bytes()[0].is_ascii_alphabetic() {
        return None;
    }
    let mut parts = Vec::new();
    for segment in rel_path.split(['/', '\\']) {
        match segment {
            "" | "." => continue,
            ".." => return None,
            other => parts.push(other),
        }
    }
    if parts.is_empty() {
        return None;
    }
    Some(parts.join("/"))
}

fn extract_error_file(error: &DataError, base_pack: &Path) -> Option<String> {
    let path = error.path()?;
    Some(
        path.strip_prefix(base_pack)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/"),
    )
}
