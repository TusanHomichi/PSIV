//! In-memory pack overlay layer: resolves patched JSON tables and mod assets
//! without mirroring the base pack into a staging folder.
//!
//! [`Overlay`] owns the read-only view over a base pack plus zero or more
//! active mods in load order:
//!
//! - Patched JSON tables live in memory.
//! - Replacement assets resolve directly from active mods' `assets/` folders in
//!   reverse load order (latest mod wins) before falling back to `base_pack`.
//! - When an active mod sets `replaces_base: true`, the overlay runs in
//!   isolated total-conversion mode and never reads or inherits `base_pack`.
//! - Neither `base_pack` nor any staging directory under `mods/` is ever
//!   written or mutated.
//!
//! [`OverlayBuilder`] applies one mod layer at a time, so a game can load its
//! own per-mod content (scripts, scenes) between layers in the same order.

use crate::engine::{ModEngine, RecordLedger};
use crate::error::ModError;
use crate::hooks::{NewFile, NewFileLayer};
use crate::inventory::validate_mod_dependencies;
use crate::layout::{
    DiscoveredMod, MOD_ASSETS_DIR, MOD_PATCHES_DIR, collect_mod_files, normalize_pack_rel_path,
    normalize_rel,
};
use crate::manifest::Manifest;
use crate::overlay_tc::{apply_tc_mod_layer, detect_total_conversion_mode};
use serde_json::Value;
use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// How one pack-relative file is supplied by an active mod layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FileOverride {
    /// JSON table patched in memory.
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

/// Read-only overlaid view of a base pack plus zero or more active mods.
///
/// Patched JSON tables are merged in memory and replacement assets resolve
/// directly from active mods' `assets/` directories (latest mod in load order
/// wins) before falling back to `base_pack` (unless `replaces_base: true`
/// isolates the overlay from `base_pack`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Overlay<M> {
    pub(crate) base_pack: PathBuf,
    pub(crate) isolated_from_base: bool,
    pub(crate) active: Vec<M>,
    mod_roots: Vec<PathBuf>,
    patched_files: Vec<String>,
    replaced_assets: Vec<String>,
    pub(crate) overrides: BTreeMap<String, FileOverride>,
    pub(crate) provenance: BTreeMap<String, String>,
    pub(crate) asset_layers: BTreeMap<String, usize>,
    pub(crate) records: RecordLedger,
    pub(crate) added_files: BTreeMap<String, String>,
}

impl<M: Manifest> Overlay<M> {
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
            records: RecordLedger::default(),
            added_files: BTreeMap::new(),
        }
    }

    /// Layers every mod in `mods` over `base_pack` in memory. Use
    /// [`OverlayBuilder`] to interleave per-mod game content.
    pub fn build(
        engine: ModEngine<'_>,
        base_pack: &Path,
        mods: &[DiscoveredMod<M>],
    ) -> Result<Self, ModError> {
        let mut builder = OverlayBuilder::new(engine, base_pack, mods)?;
        for mod_idx in 0..mods.len() {
            builder.apply_layer(mod_idx)?;
        }
        builder.finish()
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
    pub fn active_mods(&self) -> &[M] {
        &self.active
    }

    /// Whether one or more mods are active on this overlay.
    #[must_use]
    pub fn is_modded(&self) -> bool {
        !self.active.is_empty()
    }

    /// Whether any active mod declares `replaces_base: true`.
    #[must_use]
    pub fn has_total_conversion(&self) -> bool {
        self.active.iter().any(Manifest::replaces_base)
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

    /// The mod that last supplied each patched or replaced pack-relative path.
    #[must_use]
    pub fn provenance(&self) -> &BTreeMap<String, String> {
        &self.provenance
    }

    /// Which mods added, edited and deleted which keyed records.
    #[must_use]
    pub fn records(&self) -> &RecordLedger {
        &self.records
    }

    /// New files mods created through `patches/` (see
    /// [`crate::PackHooks::register_new_file`]), with the creating mod.
    #[must_use]
    pub fn added_files(&self) -> &BTreeMap<String, String> {
        &self.added_files
    }

    /// Winning mod load-order index (0-based) that supplied `rel_path` via
    /// `assets/`, or `None` when `rel_path` comes from the base pack.
    #[must_use]
    pub fn asset_layer(&self, rel_path: &str) -> Option<usize> {
        let norm = normalize_pack_rel_path(rel_path)?;
        self.asset_layers.get(&norm).copied()
    }

    /// Winning load-order index of every asset a mod supplied, by normalized path.
    #[must_use]
    pub fn asset_layers(&self) -> &BTreeMap<String, usize> {
        &self.asset_layers
    }

    /// Pack-relative paths an active mod supplies (patched or replaced).
    pub fn override_keys(&self) -> impl Iterator<Item = &str> {
        self.overrides.keys().map(String::as_str)
    }

    /// Replaces `rel_path`'s content with `text` held in memory, for a game's
    /// post-build reconciliation.
    pub fn insert_memory_override(&mut self, rel_path: String, text: String) {
        self.overrides.insert(rel_path, FileOverride::Memory(text));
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
    #[must_use]
    pub fn has_base_dir(&self, rel_dir: &str) -> bool {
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
}

/// Builds an [`Overlay`] one mod layer at a time.
///
/// [`Self::new`] checks dependencies and total-conversion ordering,
/// [`Self::apply_layer`] applies each mod's `patches/` and `assets/` in load
/// order, and [`Self::finish`] renders the patched tables.
pub struct OverlayBuilder<'a, M> {
    engine: ModEngine<'a>,
    mods: &'a [DiscoveredMod<M>],
    pub(crate) overlay: Overlay<M>,
    /// One parsed tree per patched file, carried across mods so each later
    /// patch applies to the tree the earlier ones left, then rendered once.
    pub(crate) patched: BTreeMap<String, Value>,
}

impl<'a, M: Manifest> OverlayBuilder<'a, M> {
    /// Starts an overlay of `mods` over `base_pack`, checking dependencies and
    /// total-conversion rules.
    pub fn new(
        engine: ModEngine<'a>,
        base_pack: &Path,
        mods: &'a [DiscoveredMod<M>],
    ) -> Result<Self, ModError> {
        validate_mod_dependencies(mods)?;
        let isolated_from_base = detect_total_conversion_mode(mods)?;
        let mut overlay = Overlay::base(base_pack);
        overlay.isolated_from_base = isolated_from_base;
        overlay.active = mods.iter().map(|m| m.manifest.clone()).collect();
        overlay.mod_roots = mods.iter().map(|m| m.root.clone()).collect();
        Ok(Self {
            engine,
            mods,
            overlay,
            patched: BTreeMap::new(),
        })
    }

    /// Applies the `patches/` and `assets/` of the mod at `mod_idx`.
    pub fn apply_layer(&mut self, mod_idx: usize) -> Result<(), ModError> {
        let m = &self.mods[mod_idx];
        if m.manifest.replaces_base() {
            apply_tc_mod_layer(self, mod_idx)
        } else {
            self.apply_standard_layer(mod_idx)
        }
    }

    /// Renders every patched table into the overlay and returns it.
    pub fn finish(mut self) -> Result<Overlay<M>, ModError> {
        for (rel_str, tree) in std::mem::take(&mut self.patched) {
            let rendered = serde_json::to_string(&tree).map_err(|error| {
                let owner = self
                    .overlay
                    .provenance
                    .get(&rel_str)
                    .map_or("overlay", String::as_str);
                ModError::new(
                    owner,
                    &rel_str,
                    format!("could not serialize JSON: {error}"),
                )
            })?;
            self.overlay
                .overrides
                .insert(rel_str.clone(), FileOverride::Memory(rendered));
            self.overlay.patched_files.push(rel_str);
        }
        self.overlay.replaced_assets = self.overlay.asset_layers.keys().cloned().collect();
        Ok(self.overlay)
    }

    pub(crate) fn engine(&self) -> ModEngine<'a> {
        self.engine
    }

    pub(crate) fn mods(&self) -> &'a [DiscoveredMod<M>] {
        self.mods
    }

    /// Hands a claimed new file to the game's hook, then stores it.
    pub(crate) fn register_new_file(
        &mut self,
        base_pack: Option<&Path>,
        mod_id: &str,
        rel_str: &str,
        patch_label: &str,
        json: Value,
    ) -> Result<(), ModError> {
        self.engine.hooks().register_new_file(NewFile {
            rel_file: rel_str,
            label: patch_label,
            mod_id,
            json: &json,
            base_pack,
            patched: &mut self.patched,
        })?;
        self.patched.insert(rel_str.to_owned(), json);
        self.overlay
            .added_files
            .insert(rel_str.to_owned(), mod_id.to_owned());
        self.overlay
            .provenance
            .insert(rel_str.to_owned(), mod_id.to_owned());
        Ok(())
    }

    fn apply_standard_layer(&mut self, mod_idx: usize) -> Result<(), ModError> {
        let m = &self.mods[mod_idx];
        let engine = self.engine;
        let pack_manifest = engine.spec().pack_manifest;
        let base_pack = self.overlay.base_pack.clone();
        let mod_id = m.manifest.id();
        let patches_root = m.root.join(MOD_PATCHES_DIR);
        if patches_root.is_dir() {
            let files = collect_mod_files(&patches_root, mod_id, MOD_PATCHES_DIR)?;
            for rel in files {
                let rel_str = normalize_rel(&rel, mod_id, MOD_PATCHES_DIR)?;
                let patch_label = format!("{MOD_PATCHES_DIR}/{rel_str}");
                if rel_str == pack_manifest {
                    return Err(ModError::new(
                        mod_id,
                        patch_label,
                        format!("pack {pack_manifest} cannot be patched by a mod"),
                    ));
                }
                if !rel_str.ends_with(".json") {
                    return Err(ModError::new(
                        mod_id,
                        patch_label,
                        "patch files must have a .json extension",
                    ));
                }
                if let Some(&layer) = self.overlay.asset_layers.get(&rel_str) {
                    return Err(ModError::new(
                        mod_id,
                        patch_label,
                        format!(
                            "`{rel_str}` is an asset mod `{}` supplies, not a base pack \
                             table; patches apply only over the base pack",
                            self.mods[layer].manifest.id()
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
                let patch_json: Value = serde_json::from_str(&patch_text).map_err(|error| {
                    ModError::new(mod_id, &patch_label, format!("invalid patch JSON: {error}"))
                })?;

                // A brand-new file absent from base (and not yet patched) that the
                // game claims is registered by its hook instead of patched.
                let isolated = self.overlay.isolated_from_base;
                let base_exists = !isolated && base_pack.join(&rel_str).is_file();
                if !self.patched.contains_key(&rel_str)
                    && !base_exists
                    && engine.hooks().claims_new_file(
                        &rel_str,
                        NewFileLayer::Standard,
                        &self.patched,
                    )
                {
                    let base_opt = (!isolated).then_some(base_pack.as_path());
                    self.register_new_file(base_opt, mod_id, &rel_str, &patch_label, patch_json)?;
                    continue;
                }

                let tree = match self.patched.entry(rel_str.clone()) {
                    Entry::Occupied(entry) => entry.into_mut(),
                    Entry::Vacant(entry) => {
                        if isolated {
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
                engine
                    .apply_json_patch_tracked(
                        tree,
                        &patch_json,
                        &rel_str,
                        mod_id,
                        &mut self.overlay.records,
                    )
                    .map_err(|detail| ModError::new(mod_id, &patch_label, detail))?;
                self.overlay.provenance.insert(rel_str, mod_id.to_owned());
            }
        }

        let assets_root = m.root.join(MOD_ASSETS_DIR);
        if assets_root.is_dir() {
            let files = collect_mod_files(&assets_root, mod_id, MOD_ASSETS_DIR)?;
            for rel in files {
                let rel_str = normalize_rel(&rel, mod_id, MOD_ASSETS_DIR)?;
                if rel_str == pack_manifest {
                    return Err(ModError::new(
                        mod_id,
                        format!("{MOD_ASSETS_DIR}/{rel_str}"),
                        format!(
                            "{pack_manifest} cannot be replaced as a raw asset; patch individual tables instead"
                        ),
                    ));
                }
                let conflict = if self.overlay.isolated_from_base {
                    engine.json_asset_conflict(
                        &rel_str,
                        "the total conversion pack",
                        self.patched.contains_key(&rel_str),
                    )
                } else {
                    engine.json_asset_conflict(
                        &rel_str,
                        "the base pack",
                        base_pack.join(&rel_str).is_file(),
                    )
                };
                if let Some(detail) = conflict {
                    return Err(ModError::new(
                        mod_id,
                        format!("{MOD_ASSETS_DIR}/{rel_str}"),
                        detail,
                    ));
                }
                let src = assets_root.join(&rel);
                self.overlay
                    .overrides
                    .insert(rel_str.clone(), FileOverride::ModAsset(src));
                self.overlay
                    .provenance
                    .insert(rel_str.clone(), mod_id.to_owned());
                self.overlay.asset_layers.insert(rel_str, mod_idx);
            }
        }
        Ok(())
    }
}
