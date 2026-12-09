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
//! - When an active mod sets `replaces_base: true`, the overlay runs in
//!   isolated total-conversion mode and never reads or inherits `base_pack`.
//! - Neither `base_pack` nor any staging directory under `mods/` is ever
//!   written or mutated.

use super::overlay_tc::{
    apply_tc_mod_layer, detect_total_conversion_mode, register_additive_mod_map,
};
use super::{
    DiscoveredMod, MOD_ASSETS_DIR, MOD_PATCHES_DIR, MOD_SCENES_DIR, ModError, ModManifest,
    collect_relative_files, map_art, normalize_rel,
    patch::{self, AddedRecordOwners, DeletedRecords, TouchedRecords},
    tables::MAPS_JSON,
    validate_mod_dependencies,
};
use crate::diagnostics::SourceSpan;
use crate::error::DataError;
use crate::scene_script::{
    SceneSymbolTable, parse_scene_script_spanned, parse_scene_script_spanned_with_symbols,
};
use crate::{BattleFiles, DataSceneProgram, GameData};
use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// How one pack-relative file is supplied by an active mod layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum FileOverride {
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

/// Read-only overlaid view of a base runtime pack plus zero or more active mods.
///
/// Patched JSON tables are merged in memory and replacement assets resolve
/// directly from active mods' `assets/` directories (latest mod in load order
/// wins) before falling back to `base_pack` (unless `replaces_base: true`
/// isolates the overlay from `base_pack`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackOverlay {
    pub(super) base_pack: PathBuf,
    pub(super) isolated_from_base: bool,
    pub(super) active: Vec<ModManifest>,
    mod_roots: Vec<PathBuf>,
    pub(super) patched_files: Vec<String>,
    replaced_assets: Vec<String>,
    pub(super) overrides: BTreeMap<String, FileOverride>,
    pub(super) provenance: BTreeMap<String, String>,
    pub(super) asset_layers: BTreeMap<String, usize>,
    pub(super) added_record_owners: AddedRecordOwners,
    pub(super) touched_records: TouchedRecords,
    pub(super) deleted_records: DeletedRecords,
    pub(super) added_maps: BTreeMap<String, String>,
    pub(super) mod_scenes: BTreeMap<u16, DataSceneProgram>,
    pub(super) mod_scene_spans: BTreeMap<u16, Vec<Option<SourceSpan>>>,
    pub(super) mod_scene_sources: BTreeMap<u16, (String, String)>,
    pub(super) mod_scene_raw: BTreeMap<u16, String>,
    pending_symbol_scripts: Vec<PendingSymbolScript>,
}

impl PackOverlay {
    /// Constructs an unmodified view backed directly by `base_pack`.
    #[must_use]
    pub fn base(base_pack: impl Into<PathBuf>) -> Self {
        Self {
            base_pack: base_pack.into(),
            isolated_from_base: false,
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
            added_maps: BTreeMap::new(),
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
        let isolated_from_base = detect_total_conversion_mode(mods)?;

        let mut overlay = Self {
            base_pack: base_pack.to_path_buf(),
            isolated_from_base,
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
            added_maps: BTreeMap::new(),
            mod_scenes: BTreeMap::new(),
            mod_scene_spans: BTreeMap::new(),
            mod_scene_sources: BTreeMap::new(),
            mod_scene_raw: BTreeMap::new(),
            pending_symbol_scripts: Vec::new(),
        };
        // One parsed tree per patched file, carried across mods so each later
        // patch applies to the tree the earlier ones left, then rendered once.
        let mut patched: BTreeMap<String, serde_json::Value> = BTreeMap::new();

        for (mod_idx, m) in mods.iter().enumerate() {
            if m.manifest.replaces_base {
                apply_tc_mod_layer(&mut overlay, &mut patched, mod_idx, m)?;
            } else {
                apply_standard_mod_layer(&mut overlay, &mut patched, base_pack, mods, mod_idx, m)?;
            }
            load_mod_scenes(&mut overlay, m)?;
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

    /// The unmodified base pack directory.
    #[must_use]
    pub fn base_pack(&self) -> &Path {
        &self.base_pack
    }

    /// Whether this overlay is completely isolated from `base_pack` (total conversion).
    #[must_use]
    pub fn is_isolated_from_base(&self) -> bool {
        self.isolated_from_base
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
    /// `index_rel` (or without replacing `index_rel` at all).
    #[must_use]
    pub fn map_redirect_is_stale(&self, image_rel: &str, index_rel: &str) -> bool {
        map_art::redirect_is_stale(&self.asset_layers, image_rel, index_rel)
    }

    fn resolve(&self, rel_path: &str) -> Option<ResolvedFile<'_>> {
        let norm = normalize_pack_rel_path(rel_path)?;
        match self.overrides.get(&norm) {
            Some(FileOverride::Memory(text)) => Some(ResolvedFile::Memory(text.as_str())),
            Some(FileOverride::ModAsset(path)) => Some(ResolvedFile::Disk(path.clone())),
            None if self.isolated_from_base => None,
            None => Some(ResolvedFile::Disk(self.base_pack.join(&norm))),
        }
    }

    fn resolve_io(&self, rel_path: &str) -> io::Result<ResolvedFile<'_>> {
        if normalize_pack_rel_path(rel_path).is_none() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("invalid pack-relative path: {rel_path:?}"),
            ));
        }
        self.resolve(rel_path).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("file not present in isolated overlay: {rel_path:?}"),
            )
        })
    }

    /// Resolves a pack-relative disk asset path, checking active mods' `assets/`
    /// in reverse load order (latest mod wins) before falling back to `base_pack`
    /// (unless isolated by `replaces_base: true`).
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
    /// mod's `assets/`, then earlier mods, then falls back to `base_pack`
    /// (unless isolated by `replaces_base: true`).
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
        if self.isolated_from_base {
            return None;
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
    /// patched file, a mod asset, or a base pack file when not isolated).
    #[must_use]
    pub fn is_file(&self, rel_path: &str) -> bool {
        match self.resolve(rel_path) {
            Some(ResolvedFile::Memory(_)) => true,
            Some(ResolvedFile::Disk(path)) => path.is_file(),
            None => false,
        }
    }

    /// Whether `rel_dir` exists as a directory in `base_pack` (always `false`
    /// when isolated by `replaces_base: true`).
    pub(crate) fn has_base_dir(&self, rel_dir: &str) -> bool {
        !self.isolated_from_base && self.base_pack.join(rel_dir).is_dir()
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
}

fn apply_standard_mod_layer(
    overlay: &mut PackOverlay,
    patched: &mut BTreeMap<String, serde_json::Value>,
    base_pack: &Path,
    mods: &[DiscoveredMod],
    mod_idx: usize,
    m: &DiscoveredMod,
) -> Result<(), ModError> {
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
            let patch_text = fs::read_to_string(patches_root.join(&rel)).map_err(|error| {
                ModError::new(
                    mod_id,
                    &patch_label,
                    format!("could not read patch: {error}"),
                )
            })?;
            let patch_json: serde_json::Value =
                serde_json::from_str(&patch_text).map_err(|error| {
                    ModError::new(mod_id, &patch_label, format!("invalid patch JSON: {error}"))
                })?;

            // If this is a brand-new map JSON absent from base (and not yet in `patched`),
            // register it as an additive mod map into overlaid `manifest.json`.
            let base_exists = !overlay.isolated_from_base && base_pack.join(&rel_str).is_file();
            if !patched.contains_key(&rel_str) && !base_exists && MAPS_JSON.matches(&rel_str) {
                let base_opt = (!overlay.isolated_from_base).then_some(base_pack);
                register_additive_mod_map(
                    overlay,
                    patched,
                    base_opt,
                    mod_id,
                    &rel_str,
                    &patch_label,
                    patch_json,
                )?;
                continue;
            }

            let tree = match patched.entry(rel_str.clone()) {
                Entry::Occupied(entry) => entry.into_mut(),
                Entry::Vacant(entry) => {
                    if overlay.isolated_from_base {
                        return Err(ModError::new(
                            mod_id,
                            patch_label,
                            format!("total conversion pack has no `{rel_str}` to patch"),
                        ));
                    }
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
                        ModError::new(mod_id, &rel_str, format!("base JSON invalid: {error}"))
                    })?;
                    entry.insert(base_json)
                }
            };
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
            let conflict = if overlay.isolated_from_base {
                json_asset_conflict_tc(patched, &rel_str)
            } else {
                json_asset_conflict(base_pack, &rel_str)
            };
            if let Some(detail) = conflict {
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
    Ok(())
}

fn load_mod_scenes(overlay: &mut PackOverlay, m: &DiscoveredMod) -> Result<(), ModError> {
    let mod_id = &m.manifest.id;
    let scenes_root = m.root.join(MOD_SCENES_DIR);
    if !scenes_root.is_dir() {
        return Ok(());
    }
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

/// Why a mod may not supply `rel` through `assets/`, when it is JSON the pack
/// reads as a table.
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

fn json_asset_conflict_tc(
    patched: &BTreeMap<String, serde_json::Value>,
    rel: &str,
) -> Option<String> {
    if !rel.ends_with(".json") {
        return None;
    }
    if patched.contains_key(rel) {
        return Some(format!(
            "the total conversion pack's `{rel}` changes through `{MOD_PATCHES_DIR}/{rel}`, \
             which checks the edit; a replacement under `{MOD_ASSETS_DIR}/` would skip that check"
        ));
    }
    super::schema_check::is_patchable_table(rel).then(|| {
        format!(
            "`{rel}` is a pack table path, and the total conversion pack has no such table \
             to check an asset against"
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
