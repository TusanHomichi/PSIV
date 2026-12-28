//! Validation, cross-table reference checking, scene cross-ref validation, and
//! defect attribution for [`super::PackOverlay`].

use super::overlay::ValidatedPack;
use super::{MOD_MANIFEST_FILE, ModError, PackOverlay};
use crate::data_scene::{DataDialogueSource, DataSceneOp, DataSceneProgram};
use crate::diagnostics::{Diagnostic, SourceSpan, ValidationReport, suggest_closest};
use crate::error::DataError;
use crate::{BattleFiles, ContentsType, GameData, MapId, MapRecord};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

impl PackOverlay {
    /// Runs the full fail-closed schema loaders and cross-table reference
    /// checks against this overlay and attributes any defect to the offending
    /// mod, file, and location.
    pub fn validate(&self) -> Result<ValidatedPack, ModError> {
        // Before the loader, which would find the dangling reference in a
        // map no overlay wrote and could not say who removed its target.
        self.validate_deleted_dialogue_refs()?;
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
        self.validate_added_map_assets(&game_data)?;
        self.validate_cross_pack_refs(&game_data, battle_files.as_ref())
            .map_err(|error| self.attribute_data_error_with_maps(&error, Some(&game_data)))?;
        if let Some(battle) = &battle_files {
            self.validate_deleted_formation_refs(battle)?;
        }
        self.validate_entry_overrides(&game_data)?;
        self.validate_custom_trigger_mod_keys(&game_data)?;
        if !self.scenes.has_pending() {
            self.validate_mod_scenes(&game_data, battle_files.as_ref())?;
        }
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

    fn validate_custom_trigger_mod_keys(&self, game_data: &GameData) -> Result<(), ModError> {
        for entry in &game_data.manifest().maps {
            let Some(record) = game_data.map(entry.id) else {
                continue;
            };
            let owner = self
                .writers
                .get(&entry.json)
                .cloned()
                .unwrap_or_else(|| "base".to_owned());
            for trigger in &record.custom_triggers {
                for (field, key) in [
                    ("require_mod_flag", trigger.require_mod_flag.as_deref()),
                    ("forbid_mod_flag", trigger.forbid_mod_flag.as_deref()),
                    ("set_mod_flag", trigger.set_mod_flag.as_deref()),
                ] {
                    if let Some(key) = key
                        && let Err(msg) = super::mod_state::validate_mod_state_key(key)
                    {
                        return Err(ModError::new(
                            &owner,
                            &entry.json,
                            format!("custom_triggers id {} `{field}`: {msg}", trigger.id),
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    fn validate_added_map_assets(&self, game_data: &GameData) -> Result<(), ModError> {
        for (rel_str, mod_id) in &self.added_maps {
            let rel_str = rel_str.as_str();
            let Some(entry) = game_data
                .manifest()
                .maps
                .iter()
                .find(|entry| entry.json == *rel_str)
            else {
                continue;
            };
            if let Some(record) = game_data.map(entry.id) {
                if !self.is_file(&record.png) {
                    return Err(ModError::new(
                        mod_id,
                        rel_str,
                        format!(
                            "additive map {} references missing image `{}` (supply it under `assets/{}`)",
                            record.id, record.png, record.png
                        ),
                    ));
                }
                if let Some(over) = &record.png_over
                    && !self.is_file(over)
                {
                    return Err(ModError::new(
                        mod_id,
                        rel_str,
                        format!(
                            "additive map {} references missing priority overlay image `{over}`",
                            record.id
                        ),
                    ));
                }
            }
        }
        Ok(())
    }

    /// Validates the references between tables that no single loader sees:
    /// treasure chests and shop stock naming `battle/equipment.json` items,
    /// and mod-added or mod-edited NPCs naming `dialogue/trees.json` entries.
    fn validate_cross_pack_refs(
        &self,
        game_data: &GameData,
        battle_files: Option<&BattleFiles>,
    ) -> Result<(), DataError> {
        let feeds_a_reference = |rel: &str| {
            rel.starts_with("maps/")
                || rel == "battle/equipment.json"
                || rel == "shops.json"
                || rel == "dialogue/trees.json"
                || rel == "battle/formations.json"
        };
        if !self.has_total_conversion()
            && !self
                .patched_files()
                .iter()
                .any(|rel| feeds_a_reference(rel))
        {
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
        }

        if self.touched.npcs.is_empty() {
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
        for (file, index) in &self.touched.npcs {
            let Some(record) = map_by_file
                .get(file.as_str())
                .and_then(|&id| game_data.map(id))
            else {
                continue;
            };
            let Some((pos, npc)) = record
                .npcs
                .iter()
                .enumerate()
                .find(|(_, npc)| npc.index == *index)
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

    /// A formation an overlay deleted that an encounter group still
    /// names, blamed on the deleting pack whoever wrote the group.
    fn validate_deleted_formation_refs(&self, battle: &BattleFiles) -> Result<(), ModError> {
        let deleted = &self.touched.deleted_formations;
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
            for (pos, fid) in group.formation_ids.iter().enumerate() {
                if let Some(deleter) = deleted.get(fid)
                    && !valid.contains(fid)
                {
                    return Err(ModError::new(
                        deleter,
                        "battle/formations.json",
                        format!(
                            "deletes formation_id {fid}, which encounter group {} still names (formation_ids[{pos}])",
                            group.group
                        ),
                    ));
                }
            }
        }
        Ok(())
    }

    /// A dialogue entry an overlay deleted that a map's NPC or map effect
    /// still names, blamed on the deleting pack whoever wrote the map. A
    /// map or manifest that does not decode is left to the loader.
    fn validate_deleted_dialogue_refs(&self) -> Result<(), ModError> {
        let deleted = &self.touched.deleted_entries;
        if deleted.is_empty() {
            return Ok(());
        }
        let Ok(manifest) = self.read_json_data::<crate::Manifest>("manifest.json") else {
            return Ok(());
        };
        for entry in &manifest.maps {
            let Ok(record) = self.read_json_data::<MapRecord>(&entry.json) else {
                continue;
            };
            let tree = record.dialogue_tree;
            let map_id = record.id;
            for (pos, npc) in record.npcs.iter().enumerate() {
                if let Some(deleter) = deleted.get(&(tree, npc.dialogue_id)) {
                    return Err(ModError::new(
                        deleter,
                        "dialogue/trees.json",
                        format!(
                            "deletes dialogue_id {} in tree {tree}, which map {map_id} npc index {} still says (npcs[{pos}])",
                            npc.dialogue_id, npc.index
                        ),
                    ));
                }
            }
            for effect in &record.map_effects {
                for write in effect.paths.iter().flat_map(|p| &p.writes) {
                    if write.kind == "object_dialogue"
                        && let Some(id) = write.dialogue_id
                        && let Some(deleter) = deleted.get(&(tree, id))
                    {
                        return Err(ModError::new(
                            deleter,
                            "dialogue/trees.json",
                            format!(
                                "deletes dialogue_id {id} in tree {tree}, which map {map_id} map effect entry {} still writes",
                                effect.entry
                            ),
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    fn validate_entry_overrides(&self, game_data: &GameData) -> Result<(), ModError> {
        for m in self.all_packs() {
            let Some((map_id, spawn_idx)) = m.ext.entry() else {
                continue;
            };
            if game_data.map(MapId(map_id)).is_none() {
                return Err(ModError::new(
                    m.id.as_str(),
                    MOD_MANIFEST_FILE,
                    format!("entry_map 0x{map_id:04X} does not exist in pack"),
                ));
            }
            let incoming_warps = game_data
                .maps()
                .flat_map(|(_, r)| r.warps.iter())
                .filter(|w| w.target.id == MapId(map_id))
                .count();
            if incoming_warps == 0 {
                if spawn_idx > 0 {
                    return Err(ModError::new(
                        m.id.as_str(),
                        MOD_MANIFEST_FILE,
                        format!(
                            "entry_spawn {spawn_idx} is out of range for entry_map 0x{map_id:04X} (no incoming warps; omit entry_spawn or use 0)"
                        ),
                    ));
                }
            } else if usize::from(spawn_idx) >= incoming_warps {
                return Err(ModError::new(
                    m.id.as_str(),
                    MOD_MANIFEST_FILE,
                    format!(
                        "entry_spawn {spawn_idx} is out of range for entry_map 0x{map_id:04X} (pack has {incoming_warps} incoming warp(s), valid indices 0..{incoming_warps})"
                    ),
                ));
            }
        }
        Ok(())
    }

    /// Validates pack cross-references in every loaded mod scene (`scenes/*.script`
    /// and `scenes/*.json`), surfacing spanned diagnostics with closest-match
    /// suggestions when references are missing or invalid.
    pub(super) fn validate_mod_scenes(
        &self,
        game_data: &GameData,
        battle_files: Option<&BattleFiles>,
    ) -> Result<(), ModError> {
        for (&event_id, program) in &self.scenes.programs {
            let spans = self.scenes.spans.get(&event_id).map(Vec::as_slice);
            let report = validate_scene_program_refs(program, spans, game_data, battle_files);
            if report.has_errors() {
                let (mod_id, file) = self
                    .scenes
                    .sources
                    .get(&event_id)
                    .map_or(("overlay", "scenes"), |(m, f)| (m.as_str(), f.as_str()));
                let raw = self.scenes.raw.get(&event_id).map(String::as_str);
                return Err(ModError::new(mod_id, file, report.format_with_source(raw)));
            }
        }
        Ok(())
    }

    pub(super) fn attribute_data_error(&self, error: &DataError) -> ModError {
        self.attribute_data_error_with_maps(error, None)
    }

    pub(super) fn attribute_data_error_with_maps(
        &self,
        error: &DataError,
        game_data: Option<&GameData>,
    ) -> ModError {
        let rel_file = extract_error_file(error, self.base_pack())
            .or_else(|| self.resolve_map_or_sprite_error_file(error, game_data))
            .unwrap_or_else(|| "pack".to_owned());
        let mod_id = self
            .writers
            .get(&rel_file)
            .cloned()
            .or_else(|| self.active_packs().last().map(|p| p.id.as_str().to_owned()))
            .or_else(|| self.root().map(|p| p.id.as_str().to_owned()))
            .unwrap_or_else(|| "pack".to_owned());
        ModError::new(mod_id, rel_file, error.to_string())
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

/// Validates pack references inside a [`DataSceneProgram`] directly in `psiv-data`
/// during overlay validation, returning a spanned [`ValidationReport`].
pub(crate) fn validate_scene_program_refs(
    program: &DataSceneProgram,
    op_spans: Option<&[Option<SourceSpan>]>,
    game_data: &GameData,
    battle_files: Option<&BattleFiles>,
) -> ValidationReport {
    let mut report = ValidationReport::new();
    let span_for =
        |idx: usize| -> Option<SourceSpan> { op_spans.and_then(|s| s.get(idx)).cloned().flatten() };

    let dialogue = game_data.dialogue();
    let sound = game_data.sound();
    let has_sound = !sound.is_empty();
    let has_music = sound.music_records().next().is_some();
    let has_panels = game_data.scene_palettes().has_panels();

    let mut active_tree = None;
    if let Some(map_id) = program.target_map {
        if let Some(record) = game_data.map(MapId(map_id)) {
            active_tree = Some(record.dialogue_tree);
        } else {
            let needle = format!("0x{map_id:03X}");
            let cands: Vec<String> = game_data
                .maps()
                .map(|(id, _)| format!("0x{:03X}", id.0))
                .collect();
            let hint = suggest_closest(&needle, cands.iter().map(String::as_str))
                .map(|s| format!("did you mean `{s}`?"));
            report.push(
                Diagnostic::error(
                    "scene.unknown_map",
                    format!("target_map 0x{map_id:03X} is not packed in GameData"),
                )
                .with_optional_hint(hint),
            );
        }
    }

    for (idx, op) in program.ops.iter().enumerate() {
        let span = span_for(idx);
        match op {
            DataSceneOp::LoadMap { map, .. } => {
                if let Some(record) = game_data.map(MapId(*map)) {
                    active_tree = Some(record.dialogue_tree);
                } else {
                    report.push(
                        Diagnostic::error(
                            "scene.unknown_map",
                            format!("LoadMap target 0x{map:03X} is not packed in GameData"),
                        )
                        .with_optional_span(span),
                    );
                }
            }
            DataSceneOp::SetDialogueTree { rom_addr } => {
                if let Some(pack) = dialogue.as_deref() {
                    if let Some(tree) = pack
                        .trees
                        .trees
                        .iter()
                        .find(|t| t.rom_address() == Some(*rom_addr))
                    {
                        active_tree = Some(tree.tree);
                    } else {
                        report.push(
                            Diagnostic::error(
                                "scene.unknown_dialogue_tree",
                                format!(
                                    "SetDialogueTree ROM address 0x{rom_addr:06X} matches no dialogue tree in pack"
                                ),
                            )
                            .with_optional_span(span),
                        );
                    }
                }
            }
            DataSceneOp::SetDialogueTreeById { tree } => {
                if let Some(pack) = dialogue.as_deref() {
                    if pack.tree(*tree).is_some() {
                        active_tree = Some(*tree);
                    } else {
                        let needle = tree.to_string();
                        let cands: Vec<String> = pack
                            .trees
                            .trees
                            .iter()
                            .map(|t| t.tree.to_string())
                            .collect();
                        let hint = suggest_closest(&needle, cands.iter().map(String::as_str))
                            .map(|s| format!("did you mean `{s}`?"));
                        report.push(
                            Diagnostic::error(
                                "scene.unknown_dialogue_tree",
                                format!(
                                    "SetDialogueTreeById tree {tree} does not exist in dialogue/trees.json"
                                ),
                            )
                            .with_optional_span(span)
                            .with_optional_hint(hint),
                        );
                    }
                }
            }
            DataSceneOp::RunDialogue {
                source: DataDialogueSource::Entry { id },
                ..
            } => {
                if let (Some(pack), Some(tree)) = (dialogue.as_deref(), active_tree)
                    && pack.entry(tree, *id).is_none()
                {
                    report.push(
                        Diagnostic::error(
                            "scene.unknown_dialogue_entry",
                            format!(
                                "RunDialogue entry 0x{id:02X} does not exist in dialogue tree {tree}"
                            ),
                        )
                        .with_optional_span(span),
                    );
                }
            }
            DataSceneOp::PlaySound { id } if has_sound => {
                let is_driver_cmd = (0xFB..=0xFE).contains(id);
                if !is_driver_cmd && sound.music(*id).is_none() && sound.sfx(*id).is_none() {
                    report.push(
                        Diagnostic::error(
                            "scene.unknown_sound",
                            format!(
                                "PlaySound id 0x{id:02X} ({id}) does not exist in sound/music.json or sound/sfx.json"
                            ),
                        )
                        .with_optional_span(span),
                    );
                }
            }
            DataSceneOp::SetSavedMusic { id } if has_music => {
                if *id != 0 && sound.music(*id).is_none() {
                    report.push(
                        Diagnostic::error(
                            "scene.unknown_sound",
                            format!(
                                "SetSavedMusic id 0x{id:02X} ({id}) does not exist in sound/music.json"
                            ),
                        )
                        .with_optional_span(span),
                    );
                }
            }
            DataSceneOp::PanelCreate { id } if has_panels => {
                if game_data.scene_palettes().panel(*id).is_none() {
                    report.push(
                        Diagnostic::error(
                            "scene.unknown_panel",
                            format!(
                                "PanelCreate id 0x{id:03X} ({id}) does not exist in presentation/panels.json"
                            ),
                        )
                        .with_optional_span(span),
                    );
                }
            }
            DataSceneOp::StartBattle { index } => {
                if let Some(bf) = battle_files {
                    let exists = bf
                        .formations
                        .boss_formations
                        .iter()
                        .any(|f| f.event_battle_index == Some(*index))
                        || bf
                            .formations
                            .formations
                            .iter()
                            .any(|f| f.id == Some(*index));
                    if !exists {
                        report.push(
                            Diagnostic::error(
                                "scene.unknown_battle",
                                format!(
                                    "StartBattle index {index} matches no formation or boss formation in battle/formations.json"
                                ),
                            )
                            .with_optional_span(span),
                        );
                    }
                }
            }
            DataSceneOp::AddItem { item } | DataSceneOp::RemoveItem { item } => {
                if let Some(bf) = battle_files
                    && bf.equipment.item(*item).is_none()
                {
                    report.push(
                        Diagnostic::error(
                            "scene.unknown_item",
                            format!("item id {item} does not exist in battle/equipment.json"),
                        )
                        .with_optional_span(span),
                    );
                }
            }
            DataSceneOp::SetModFlag { key, .. }
            | DataSceneOp::BranchModFlag { key, .. }
            | DataSceneOp::SetModVar { key, .. }
            | DataSceneOp::AddModVar { key, .. }
            | DataSceneOp::BranchModVar { key, .. } => {
                if let Err(msg) = super::mod_state::validate_mod_state_key(key) {
                    report.push(
                        Diagnostic::error("scene.invalid_mod_key", msg).with_optional_span(span),
                    );
                }
            }
            _ => {}
        }
    }

    report
}

fn parse_map_id_from_who(who: &str) -> Option<MapId> {
    let rest = who.strip_prefix("map ")?;
    let token = rest.split_whitespace().next()?;
    crate::hex::parse_prefixed_u16(token).map(MapId)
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

/// `(scenes/<file>, text)` of `layer`, sorted, read through `BoundedPackSource`.
pub(super) fn scene_files(
    content: &kit_pack::Content,
    layer: usize,
    layer_dir: &std::path::Path,
) -> Result<Vec<(String, String)>, ModError> {
    use kit_pack::PackSource as _;

    let Some(pack) = content.packs.get(layer) else {
        return Ok(Vec::new());
    };
    let source = super::BoundedPackSource::new(layer_dir);
    let mut out = Vec::new();
    for file in &pack.files {
        let is_scene_role = if layer == 0 {
            file.role == kit_pack::FileRole::Asset
        } else {
            file.role == kit_pack::FileRole::Extra
        };
        if !is_scene_role || file.path.strip_dir(super::MOD_SCENES_DIR).is_none() {
            continue;
        }
        let path = file.path.as_str();
        let bytes = source.read(&file.path).map_err(|error| {
            ModError::new(
                pack.id.as_str(),
                path,
                format!("could not read scene: {error}"),
            )
        })?;
        let raw = String::from_utf8(bytes).map_err(|error| {
            ModError::new(
                pack.id.as_str(),
                path,
                format!("scene is not valid UTF-8: {error}"),
            )
        })?;
        out.push((path.to_owned(), raw));
    }
    out.sort();
    Ok(out)
}

fn writer(content: &kit_pack::Content, position: u32) -> String {
    content
        .writer(position)
        .map_or_else(|| "mods".to_owned(), |id| id.as_str().to_owned())
}

/// The rows overlays deleted or wrote that PSIV's cross-table checks need,
/// reading base files through `BoundedPackSource`.
pub(super) fn touched(
    content: &kit_pack::Content,
    overlay: &PackOverlay,
) -> Result<super::overlay::Touched, ModError> {
    use kit_pack::PackSource as _;
    use kit_pack::error::Seg;
    use kit_pack::key::Key;
    use serde_json::Value;

    let mut out = super::overlay::Touched::default();
    let root_source = super::BoundedPackSource::new(overlay.base_pack());
    let base = |target: &str| -> Option<Value> {
        let rel = kit_pack::RelPath::parse(target).ok()?;
        let bytes = root_source.read(&rel).ok()?;
        serde_json::from_slice(&bytes).ok()
    };
    let history = content.history();
    let doc = |name: &str| Seg::Doc(name.to_owned());
    let field = |name: &str| Seg::Field(name.to_owned());
    if overlay
        .patched_files
        .iter()
        .any(|t| t == "battle/formations.json")
        && let Some(root) = base("battle/formations.json")
    {
        let table = [doc("battle/formations.json"), field("formations")];
        for f in root["formations"].as_array().into_iter().flatten() {
            if let Some(id) = f.get("id").and_then(Value::as_u64)
                && let Ok(id) = u16::try_from(id)
                && let Some(by) = history.deleted_by(&table, &Key::int(i64::from(id)))
            {
                out.deleted_formations.insert(id, writer(content, by));
            }
        }
    }
    if overlay
        .patched_files
        .iter()
        .any(|t| t == "dialogue/trees.json")
        && let Some(root) = base("dialogue/trees.json")
    {
        let composed: Value = overlay
            .rendered
            .get("dialogue/trees.json")
            .and_then(|text| serde_json::from_str(text).ok())
            .unwrap_or_default();
        let survives = |tree_id: u64, id: u64| {
            composed["trees"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|t| t.get("tree").and_then(Value::as_u64) == Some(tree_id))
                .flat_map(|t| t["entries"].as_array().into_iter().flatten())
                .any(|e| e.get("id").and_then(Value::as_u64) == Some(id))
        };
        for tree in root["trees"].as_array().into_iter().flatten() {
            let Some(tree_id) = tree.get("tree").and_then(Value::as_u64) else {
                continue;
            };
            let Ok(tree_id) = u8::try_from(tree_id) else {
                continue;
            };
            let table = [
                doc("dialogue/trees.json"),
                field("trees"),
                Seg::Key(Key::int(i64::from(tree_id))),
                field("entries"),
            ];
            for entry in tree["entries"].as_array().into_iter().flatten() {
                if let Some(id) = entry.get("id").and_then(Value::as_u64)
                    && !survives(u64::from(tree_id), id)
                    && let Ok(id) = u16::try_from(id)
                    && let Some(by) = history.deleted_by(&table, &Key::int(i64::from(id)))
                {
                    out.deleted_entries
                        .insert((tree_id, id), writer(content, by));
                }
            }
        }
    }
    if let Some(ledger) = content.ledger() {
        for target in overlay
            .patched_files
            .iter()
            .filter(|t| t.starts_with("maps/"))
        {
            let Some(text) = overlay.rendered.get(target) else {
                continue;
            };
            let map: Value = serde_json::from_str(text)
                .map_err(|e| ModError::new("mods", target, e.to_string()))?;
            for npc in map["npcs"].as_array().into_iter().flatten() {
                if let Some(index) = npc.get("index").and_then(Value::as_u64)
                    && let Ok(index) = u32::try_from(index)
                {
                    let row = [
                        doc(target),
                        field("npcs"),
                        Seg::Key(Key::int(i64::from(index))),
                    ];
                    if ledger.last_writer_within(&row).is_some() {
                        out.npcs.insert((target.clone(), index));
                    }
                }
            }
        }
    }
    Ok(out)
}
