//! PSIV's in-memory pack overlay: the [`kit_pack::Overlay`] of patched JSON
//! tables and mod assets (#791), plus PSIV's mod scenes, live-palette map art
//! reconciliation and full schema validation.
//!
//! [`PackOverlay`] owns the read-only view over a base runtime pack plus zero
//! or more active mods in load order:
//!
//! - Patched JSON tables (and reconciled live-palette map metadata) live in
//!   memory and are consumed directly by [`GameData::load_overlay`],
//!   [`BattleFiles::load_overlay`], and the rest of `psiv-data`'s loaders.
//! - Replacement assets resolve directly from active mods' `assets/` folders in
//!   reverse load order (latest mod wins) before falling back to `base_pack`.
//! - When an active mod sets `replaces_base: true`, the overlay runs in
//!   isolated total-conversion mode and never reads or inherits `base_pack`.
//! - Neither `base_pack` nor any staging directory under `mods/` is ever
//!   written or mutated.
//!
//! The engine's overlay methods (`is_file`, `read_text`, `resolve_asset`,
//! `active_mods`, ...) are reached through `Deref`.

use super::{DiscoveredMod, MOD_SCENES_DIR, ModError, ModManifest, map_art, mod_engine};
use crate::diagnostics::SourceSpan;
use crate::error::DataError;
use crate::scene_script::{
    SceneSymbolTable, parse_scene_script_spanned, parse_scene_script_spanned_with_symbols,
};
use crate::{BattleFiles, DataSceneProgram, GameData};
use kit_pack::{Overlay, OverlayBuilder, collect_mod_files, normalize_rel};
use std::collections::BTreeMap;
use std::fs;
use std::ops::Deref;
use std::path::{Path, PathBuf};

/// A deferred `.script` scene file containing symbolic IDs resolved once
/// `GameData` and `BattleFiles` have been loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PendingSymbolScript {
    mod_id: String,
    scene_label: String,
    raw: String,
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

/// Read-only overlaid view of a base runtime pack plus zero or more active
/// mods, with the mods' scene programs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackOverlay {
    pub(super) pack: Overlay<ModManifest>,
    pub(super) mod_scenes: BTreeMap<u16, DataSceneProgram>,
    pub(super) mod_scene_spans: BTreeMap<u16, Vec<Option<SourceSpan>>>,
    pub(super) mod_scene_sources: BTreeMap<u16, (String, String)>,
    pub(super) mod_scene_raw: BTreeMap<u16, String>,
    pending_symbol_scripts: Vec<PendingSymbolScript>,
}

impl Deref for PackOverlay {
    type Target = Overlay<ModManifest>;

    fn deref(&self) -> &Self::Target {
        &self.pack
    }
}

impl PackOverlay {
    /// Constructs an unmodified view backed directly by `base_pack`.
    #[must_use]
    pub fn base(base_pack: impl Into<PathBuf>) -> Self {
        Self::from_pack(Overlay::base(base_pack))
    }

    fn from_pack(pack: Overlay<ModManifest>) -> Self {
        Self {
            pack,
            mod_scenes: BTreeMap::new(),
            mod_scene_spans: BTreeMap::new(),
            mod_scene_sources: BTreeMap::new(),
            mod_scene_raw: BTreeMap::new(),
            pending_symbol_scripts: Vec::new(),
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
    /// schema validation, resolves any symbolic `.script` scenes against the
    /// loaded pack, and returns both the overlay and the loaded records.
    pub fn load_validated(
        base_pack: &Path,
        mods: &[DiscoveredMod],
    ) -> Result<(Self, ValidatedPack), ModError> {
        let mut overlay = Self::build_in_memory(base_pack, mods)?;
        let validated = overlay.validate()?;
        if !overlay.pending_symbol_scripts.is_empty() {
            overlay.compile_pending_symbol_scripts(
                &validated.game_data,
                validated.battle_files.as_ref(),
            )?;
            overlay.validate_mod_scenes(&validated.game_data, validated.battle_files.as_ref())?;
        }
        Ok((overlay, validated))
    }

    /// Builds the in-memory overlay (patches, asset lookup map, mod scenes and
    /// live-palette map art reconciliation) without running the full
    /// `GameData` loader.
    pub(crate) fn build_in_memory(
        base_pack: &Path,
        mods: &[DiscoveredMod],
    ) -> Result<Self, ModError> {
        if mods.is_empty() {
            return Ok(Self::base(base_pack));
        }
        let mut builder = OverlayBuilder::new(mod_engine(), base_pack, mods)?;
        let mut scenes = Self::base(base_pack);
        for (mod_idx, m) in mods.iter().enumerate() {
            builder.apply_layer(mod_idx)?;
            load_mod_scenes(&mut scenes, m)?;
        }
        let mut overlay = Self {
            pack: builder.finish()?,
            ..scenes
        };
        map_art::reconcile_replaced_map_update_images(&mut overlay.pack)?;
        Ok(overlay)
    }

    fn compile_pending_symbol_scripts(
        &mut self,
        game_data: &GameData,
        battle_files: Option<&BattleFiles>,
    ) -> Result<(), ModError> {
        let symbols = SceneSymbolTable::from_pack(game_data, battle_files);
        let pending = std::mem::take(&mut self.pending_symbol_scripts);
        let mut per_mod_seen: BTreeMap<String, BTreeMap<u16, String>> = BTreeMap::new();
        for (&event_id, (mod_id, file)) in &self.mod_scene_sources {
            per_mod_seen
                .entry(mod_id.clone())
                .or_default()
                .insert(event_id, file.clone());
        }
        for script in pending {
            let (spanned, report) = parse_scene_script_spanned_with_symbols(
                &script.raw,
                &script.scene_label,
                Some(&symbols),
            );
            if report.has_errors() {
                return Err(ModError::new(
                    &script.mod_id,
                    &script.scene_label,
                    report.format_with_source(Some(&script.raw)),
                ));
            }
            let spanned = spanned.expect("error-free spanned parse yields program");
            let event_id = spanned.program.event_id;
            if let Some(prev_file) = per_mod_seen
                .entry(script.mod_id.clone())
                .or_default()
                .insert(event_id, script.scene_label.clone())
            {
                return Err(ModError::new(
                    &script.mod_id,
                    &script.scene_label,
                    format!(
                        "duplicate scene event_id 0x{event_id:04X} inside the same mod (already defined by `{prev_file}`)"
                    ),
                ));
            }
            self.mod_scenes.insert(event_id, spanned.program);
            self.mod_scene_spans.insert(event_id, spanned.op_spans);
            self.mod_scene_sources
                .insert(event_id, (script.mod_id, script.scene_label));
            self.mod_scene_raw.insert(event_id, script.raw);
        }
        Ok(())
    }

    /// Replaces `rel_path` with `text` in memory.
    #[cfg(test)]
    pub(crate) fn insert_memory_override(&mut self, rel_path: String, text: String) {
        self.pack.insert_memory_override(rel_path, text);
    }

    /// Whether a live-palette `map_update_images` redirect `image_rel -> index_rel`
    /// is stale because a mod replaced `image_rel` at a strictly newer layer than
    /// `index_rel` (or without replacing `index_rel` at all).
    #[must_use]
    pub fn map_redirect_is_stale(&self, image_rel: &str, index_rel: &str) -> bool {
        map_art::redirect_is_stale(self.asset_layers(), image_rel, index_rel)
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
        self.pack
            .active_mods()
            .iter()
            .rev()
            .find_map(|m| m.entry_map.map(|map| (map, m.entry_spawn.unwrap_or(0))))
    }

    /// Logical path reported in [`DataError`]s (`base_pack.join(rel_path)`).
    pub(crate) fn logical_path(&self, rel_path: &str) -> PathBuf {
        self.pack.base_pack().join(rel_path)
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
}

fn load_mod_scenes(overlay: &mut PackOverlay, m: &DiscoveredMod) -> Result<(), ModError> {
    let mod_id = &m.manifest.id;
    let scenes_root = m.root.join(MOD_SCENES_DIR);
    if !scenes_root.is_dir() {
        return Ok(());
    }
    let mut files = collect_mod_files(&scenes_root, mod_id, MOD_SCENES_DIR)?;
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
        let (program, spans) = if rel_str.ends_with(".script") {
            let (spanned, report) = parse_scene_script_spanned(&raw, &scene_label);
            if report.has_errors() {
                let only_possible_symbols =
                    report.errors().all(|d| d.code == "scene.invalid_integer");
                if only_possible_symbols {
                    overlay.pending_symbol_scripts.push(PendingSymbolScript {
                        mod_id: mod_id.clone(),
                        scene_label,
                        raw,
                    });
                    continue;
                }
                return Err(ModError::new(
                    mod_id,
                    &scene_label,
                    report.format_with_source(Some(&raw)),
                ));
            }
            let spanned = spanned.expect("error-free spanned parse yields program");
            (spanned.program, Some(spanned.op_spans))
        } else if rel_str.ends_with(".json") {
            let prog = DataSceneProgram::from_json(&raw)
                .map_err(|err| ModError::new(mod_id, &scene_label, err.to_string()))?;
            (prog, None)
        } else {
            return Err(ModError::new(
                mod_id,
                scene_label,
                "scene files must have a `.script` or `.json` extension",
            ));
        };
        if let Some(prev_file) = mod_seen_scenes.insert(program.event_id, scene_label.clone()) {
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
        if let Some(op_spans) = spans {
            overlay.mod_scene_spans.insert(event_id, op_spans);
        } else {
            overlay.mod_scene_spans.remove(&event_id);
        }
        overlay
            .mod_scene_sources
            .insert(event_id, (mod_id.clone(), scene_label));
        overlay.mod_scene_raw.insert(event_id, raw);
    }
    Ok(())
}
