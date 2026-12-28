//! The composed pack every `psiv-data` loader reads (#791, #885).
//!
//! [`PackOverlay`] is a read-only view of a root pack plus the overlays the
//! resolver activated, in load order. The kit composes it
//! ([`kit_pack::load`]): every patch is checked against PSIV's type model,
//! documents compose lazily, and assets resolve by layer. The overlay keeps
//! only what the game reads differently from the root's files:
//!
//! - each document an overlay patched or added, composed once, with the
//!   counts the builder derives kept in step ([`super::derived`]);
//! - `manifest.json` with an entry for each map an overlay added;
//! - each replaced asset's file in its pack, and the pack's layer;
//! - mod scenes, and the save plan.
//!
//! Nothing is ever written: neither the root nor any pack directory.

use super::bounded_source::BoundedPackSource;
use super::derived::{manifest_with_added_maps, reconcile_counts};
use super::ext::PsivExt;
use super::presentation::{CompiledPresentation, compile_mounted_presentation};
use super::rules::{CompiledRules, compile_mounted_rules, host_capabilities_set};
use super::saves::PRESENTATION;
use super::scenes::ModScenes;
use super::spec::content_spec;
use super::{MOD_SCENES_DIR, ModError};
use crate::error::DataError;
use crate::{BattleFiles, DataSceneProgram, GameData};
use kit_diag::SourceMap;
use kit_pack::compose::{DocWire, Provenance};
use kit_pack::error::Seg;
use kit_pack::key::Key;
use kit_pack::resolver::ResolvedPlan;
use kit_pack::saves::{SavePlan, SaveScope, save_plan};
use kit_pack::source::SourceError;
use kit_pack::{
    AssetFile, Content, FileRole, FoundPack, LoadOptions, PackCatalog, PackId, PackKind, RelPath,
    StackFingerprint,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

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

/// One loaded pack, as the game and its menus see it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivePack {
    /// Pack id.
    pub id: PackId,
    /// Display name.
    pub name: String,
    /// Pack version.
    pub version: String,
    /// Role.
    pub kind: PackKind,
    /// Folder it was read from.
    pub dir: PathBuf,
    /// PSIV's `mod.json` block.
    pub ext: PsivExt,
}

impl ActivePack {
    fn of(found: &FoundPack<PsivExt>) -> Self {
        let m = &found.pack.manifest;
        let dir = found
            .path
            .clone()
            .unwrap_or_else(|| PathBuf::from(&found.label));
        Self {
            id: m.id.clone(),
            name: m.name.clone(),
            version: m.version.to_string(),
            kind: m.kind,
            dir,
            ext: m.game.clone(),
        }
    }
}

/// What overlay edits PSIV's cross-table checks must look at.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Touched {
    /// Formation ids an overlay deleted, with the pack.
    pub(super) deleted_formations: BTreeMap<u16, String>,
    /// `(tree, entry)` dialogue entries an overlay deleted and none added
    /// back, with the deleting pack.
    pub(super) deleted_entries: BTreeMap<(u8, u16), String>,
    /// `(map pack path, npc index)` rows an overlay wrote.
    pub(super) npcs: BTreeSet<(String, u32)>,
}

/// Read-only composed view of a root pack plus zero or more overlays.
#[derive(Debug, Clone)]
pub struct PackOverlay {
    base_pack: PathBuf,
    root: Option<ActivePack>,
    active: Vec<ActivePack>,
    content: Option<Arc<Content>>,
    rendered: BTreeMap<String, String>,
    files: BTreeMap<String, (PathBuf, usize)>,
    patched_files: Vec<String>,
    pub(super) writers: BTreeMap<String, String>,
    pub(super) added_maps: BTreeMap<String, String>,
    pub(super) scenes: ModScenes,
    compiled_rules: CompiledRules,
    compiled_presentation: CompiledPresentation,
    pub(super) touched: Touched,
    save_plan: SavePlan,
}

impl PartialEq for PackOverlay {
    fn eq(&self, other: &Self) -> bool {
        self.base_pack == other.base_pack
            && self.root == other.root
            && self.active == other.active
            && self.rendered == other.rendered
            && self.files == other.files
            && self.patched_files == other.patched_files
            && self.writers == other.writers
            && self.added_maps == other.added_maps
            && self.scenes == other.scenes
            && self.compiled_rules == other.compiled_rules
            && self.compiled_presentation == other.compiled_presentation
            && self.touched == other.touched
            && self.save_plan == other.save_plan
    }
}

impl Eq for PackOverlay {}

impl PackOverlay {
    /// An unmodified view backed directly by the game's own pack at
    /// `base_pack`.
    #[must_use]
    pub fn base(base_pack: impl Into<PathBuf>) -> Self {
        Self {
            base_pack: base_pack.into(),
            root: None,
            active: Vec::new(),
            content: None,
            rendered: BTreeMap::new(),
            files: BTreeMap::new(),
            patched_files: Vec::new(),
            writers: BTreeMap::new(),
            added_maps: BTreeMap::new(),
            scenes: ModScenes::default(),
            compiled_rules: CompiledRules::default(),
            compiled_presentation: CompiledPresentation::default(),
            touched: Touched::default(),
            save_plan: SavePlan {
                scope: SaveScope::Vanilla,
                art_only: Vec::new(),
                affecting: Vec::new(),
            },
        }
    }

    /// Mounts `plan` from `catalog`, runs every PSIV rule over the result, and
    /// returns the composed overlay alongside the loaded records.
    ///
    /// The game's own roots (`base`, `sandbox`) alone are read directly;
    /// anything else is composed and checked by the kit first.
    ///
    /// # Errors
    ///
    /// The first problem, naming the pack, the file and the place.
    pub(super) fn load_from_catalog(
        catalog: &mut PackCatalog<PsivExt>,
        plan: &ResolvedPlan,
    ) -> Result<(Self, ValidatedPack), ModError> {
        let mut ordered = Vec::with_capacity(plan.load_order.len());
        let mut layer_caps = Vec::with_capacity(plan.load_order.len());
        for id in &plan.load_order {
            let found = catalog
                .get(id)
                .ok_or_else(|| ModError::new("mods", "mod.json", "no root pack to load"))?;
            layer_caps.push(found.pack.manifest.capabilities.clone());
            ordered.push(ActivePack::of(found));
        }
        let mut iter = ordered.into_iter();
        let Some(root) = iter.next() else {
            return Err(ModError::new("mods", "mod.json", "no root pack to load"));
        };
        let overlays: Vec<ActivePack> = iter.collect();
        let root_has_extra = ["rules", "themes", "audio_cues", "shaders"]
            .iter()
            .any(|dir| fs::symlink_metadata(root.dir.join(dir)).is_ok());
        if overlays.is_empty()
            && matches!(root.kind, PackKind::Base | PackKind::Sandbox)
            && !root_has_extra
        {
            let overlay = Self::root_only_pack(root);
            let validated = overlay.validate()?;
            return Ok((overlay, validated));
        }

        let options = LoadOptions {
            host_caps: host_capabilities_set(),
            provenance: Provenance::On,
            ..LoadOptions::default()
        };
        // Re-open every active pack through `BoundedPackSource` so mount,
        // `AssetConflict`, WASM/shader reads, and `stack_fingerprint()` all
        // enforce single-FD regular-file symlink confinement and byte caps.
        let mut bounded_sources = SourceMap::new();
        let mut bounded_packs = Vec::with_capacity(overlays.len() + 1);
        for pack in std::iter::once(&root).chain(&overlays) {
            let opened = kit_pack::open_pack::<PsivExt>(
                Arc::new(BoundedPackSource::new(&pack.dir)),
                &mut bounded_sources,
            )
            .map_err(|err| ModError::from_kit(&err, pack.id.as_str(), &bounded_sources))?;
            bounded_packs.push(opened);
        }
        let bounded_refs: Vec<&kit_pack::OpenPack<PsivExt>> = bounded_packs.iter().collect();
        let mut content = kit_pack::load(
            content_spec(),
            &bounded_refs,
            &options,
            &mut bounded_sources,
        )
        .map_err(|report| ModError::from_report(&report, root.id.as_str(), &bounded_sources))?;
        let mut overlay = Self::compose_content(
            root,
            overlays,
            layer_caps,
            &mut content,
            &mut bounded_sources,
        )?;
        overlay.content = Some(Arc::new(content));
        let validated = overlay.validate()?;
        if overlay.scenes.has_pending() {
            overlay
                .scenes
                .compile_pending(&validated.game_data, validated.battle_files.as_ref())?;
            let mounted = overlay
                .content
                .as_deref()
                .expect("pending scenes only come from mounted content");
            overlay.scenes.resolve(mounted, &bounded_sources)?;
            overlay.validate_mod_scenes(&validated.game_data, validated.battle_files.as_ref())?;
        }
        Ok((overlay, validated))
    }

    /// Direct reads still need the root's identity and save policy.
    pub(super) fn root_only(root: &FoundPack<PsivExt>) -> Self {
        Self::root_only_pack(ActivePack::of(root))
    }

    fn root_only_pack(info: ActivePack) -> Self {
        let dir = info.dir.clone();
        Self {
            save_plan: root_only_plan(&info),
            root: Some(info),
            ..Self::base(dir)
        }
    }

    fn compose_content(
        root: ActivePack,
        overlays: Vec<ActivePack>,
        layer_caps: Vec<BTreeSet<String>>,
        content: &mut Content,
        sources: &mut SourceMap,
    ) -> Result<Self, ModError> {
        let mut overlay = Self::base(&root.dir);
        overlay.active = overlays;
        overlay.root = Some(root);
        overlay.save_plan = save_plan(content, &PRESENTATION);
        overlay.take_files(content);
        overlay.render(content, sources)?;
        overlay.compiled_rules = compile_mounted_rules(content, sources, layer_caps)?;
        overlay.compiled_presentation = compile_mounted_presentation(content, sources)?;
        overlay.touched = touched(content, &overlay)?;
        let layers: Vec<(String, PathBuf, PackKind)> = overlay
            .all_packs()
            .map(|p| (p.id.as_str().to_owned(), p.dir.clone(), p.kind))
            .collect();
        for (layer, (pack_id, dir, kind)) in layers.into_iter().enumerate() {
            // Only total-conversion roots and overlays supply `scenes/`;
            // base and sandbox roots keep their native scene handling
            // regardless of whether unrelated overlays are enabled.
            if layer == 0 && kind != PackKind::TotalConversion {
                continue;
            }
            let files = scene_files(content, layer, &dir)?;
            overlay.scenes.add_pack(layer, &pack_id, files)?;
        }
        // Defer classification until pending symbolic scripts compile so all
        // layers (immediate + deferred) are classified together in one pass.
        if !overlay.scenes.has_pending() {
            overlay.scenes.resolve(content, sources)?;
        }
        Ok(overlay)
    }

    /// Records every file an overlay supplied, and who wrote each target.
    fn take_files(&mut self, content: &Content) {
        let mut docs = BTreeSet::new();
        for (layer_idx, pack) in content.packs.iter().enumerate().skip(1) {
            let id = pack.id.as_str().to_owned();
            let overlay_idx = layer_idx - 1;
            let Some(active) = self.active.get(overlay_idx) else {
                continue;
            };
            let dir = &active.dir;
            for file in &pack.files {
                let target = file.target.as_str().to_owned();
                match file.role {
                    FileRole::Asset => {
                        self.files
                            .insert(target.clone(), (dir.join(file.path.as_str()), overlay_idx));
                    }
                    FileRole::Patch | FileRole::Doc => {
                        docs.insert(target.clone());
                    }
                    FileRole::Added => {
                        docs.insert(target.clone());
                        if target.starts_with("maps/") {
                            self.added_maps.insert(target.clone(), id.clone());
                        }
                    }
                    _ => continue,
                }
                self.writers.insert(target, id.clone());
            }
        }
        self.patched_files = docs.into_iter().collect();
    }

    /// Composes and renders every document an overlay touched.
    fn render(&mut self, content: &mut Content, sources: &mut SourceMap) -> Result<(), ModError> {
        let mut added = Vec::new();
        for target in self.patched_files.clone() {
            let owner = self.writers.get(&target).cloned().unwrap_or_default();
            let Some(name) = kit_pack::RelPath::parse(&target)
                .ok()
                .and_then(|p| content_spec().owner(&p))
                .map(|o| o.doc)
            else {
                continue;
            };
            content
                .doc(&name, sources)
                .map_err(|report| ModError::from_report(&report, &owner, sources))?;
            let Some(DocWire::File(mut value)) = content.value(&name) else {
                continue;
            };
            reconcile_counts(&target, &mut value);
            if self.added_maps.contains_key(&target) {
                added.push((target.clone(), value.clone(), owner.clone()));
            }
            self.rendered.insert(target, value.to_string());
        }
        if !added.is_empty() {
            let mut manifest = match content.value("manifest.json") {
                Some(DocWire::File(value)) => value,
                _ => {
                    return Err(ModError::new(
                        "mods",
                        "manifest.json",
                        "the root has no manifest",
                    ));
                }
            };
            manifest_with_added_maps(&mut manifest, &added)?;
            self.rendered
                .insert("manifest.json".to_owned(), manifest.to_string());
        }
        Ok(())
    }

    /// The unmodified root pack directory.
    #[must_use]
    pub fn base_pack(&self) -> &Path {
        &self.base_pack
    }

    /// The root pack, when this overlay was composed from packs (`None` for
    /// [`PackOverlay::base`]).
    #[must_use]
    pub fn root(&self) -> Option<&ActivePack> {
        self.root.as_ref()
    }

    /// A playable session needs a known root before it can choose save slots.
    ///
    /// # Errors
    ///
    /// A raw pack opened for setup diagnostics has no valid descriptor.
    pub fn require_root(&self) -> Result<&ActivePack, DataError> {
        self.root().ok_or_else(|| {
            DataError::invalid_table(
                self.base_pack.join(super::MOD_MANIFEST_FILE),
                "missing or invalid root pack descriptor",
            )
        })
    }

    /// Active overlays in exact load order (empty for an unmodified pack).
    #[must_use]
    pub fn active_packs(&self) -> &[ActivePack] {
        &self.active
    }

    /// The root, then every overlay.
    pub fn all_packs(&self) -> impl DoubleEndedIterator<Item = &ActivePack> {
        self.root.iter().chain(&self.active)
    }

    /// Whether one or more overlays are active.
    #[must_use]
    pub fn is_modded(&self) -> bool {
        !self.active.is_empty()
    }

    /// Whether the root is a total conversion.
    #[must_use]
    pub fn has_total_conversion(&self) -> bool {
        self.root
            .as_ref()
            .is_some_and(|r| r.kind == PackKind::TotalConversion)
    }

    /// Where saves go and why (the kit's plan from the files each pack supplied).
    #[must_use]
    pub fn save_plan(&self) -> &SavePlan {
        &self.save_plan
    }

    /// Pack paths of documents overlays patched or added.
    #[must_use]
    pub fn patched_files(&self) -> &[String] {
        &self.patched_files
    }

    /// Pack paths of assets overlays supply.
    #[must_use]
    pub fn replaced_assets(&self) -> Vec<String> {
        self.files.keys().cloned().collect()
    }

    /// Load-order index (0-based, among [`Self::active_packs`]) of the
    /// overlay that supplies `rel_path`, or `None` when the root does.
    #[must_use]
    pub fn asset_layer(&self, rel_path: &str) -> Option<usize> {
        let norm = normalize_pack_rel_path(rel_path)?;
        self.files.get(&norm).map(|(_, layer)| *layer)
    }

    /// Whether a live-palette `map_update_images` redirect `image_rel ->
    /// index_rel` is stale: an overlay replaced `image_rel` at a layer
    /// newer than any `index_rel` (or without replacing `index_rel`), so the
    /// index image no longer matches the art.
    #[must_use]
    pub fn map_redirect_is_stale(&self, image_rel: &str, index_rel: &str) -> bool {
        let Some(image) = self.asset_layer(image_rel) else {
            return false;
        };
        self.asset_layer(index_rel)
            .is_none_or(|index| index < image)
    }

    /// Mod-authored [`DataSceneProgram`]s by `event_id` (latest pack wins).
    #[must_use]
    pub fn mod_scenes(&self) -> &BTreeMap<u16, DataSceneProgram> {
        &self.scenes.programs
    }

    /// Compiled declarative mod rules (`rules/*.json`): `kit-expr` formula &
    /// rule-table overrides, hooks, subsystem providers, WASM providers, and
    /// cooperative scripts.
    #[must_use]
    pub fn compiled_rules(&self) -> &CompiledRules {
        &self.compiled_rules
    }

    /// Compiled presentation-only overrides (`themes/*.json`,
    /// `audio_cues/*.json`, and `shaders/*.wgsl`).
    #[must_use]
    pub fn compiled_presentation(&self) -> &CompiledPresentation {
        &self.compiled_presentation
    }

    /// Resolves a logical audio cue id against `audio_cues/*.json` and the
    /// mounted pack stack using layer-first `.ogg`/`.wav` precedence and
    /// `fallback_stem`.
    #[must_use]
    pub fn resolve_audio_cue(&self, cue_id: &str) -> Option<(kit_ui::ResolvedAudioCue, PathBuf)> {
        let content = self.content.as_deref()?;
        let resolved =
            self.compiled_presentation
                .audio_cues
                .resolve(cue_id, content, &["ogg", "wav"])?;
        let disk_path = self
            .layer_dir(resolved.layer)?
            .join(resolved.pack_file.as_str());
        Some((resolved, disk_path))
    }

    /// Underlying mounted `kit-pack` [`Content`], when this overlay was
    /// composed through the kit.
    #[must_use]
    pub fn content(&self) -> Option<&Arc<Content>> {
        self.content.as_ref()
    }

    /// `(pack id, file)` of a mod-authored scene.
    #[must_use]
    pub fn mod_scene_source(&self, event_id: u16) -> Option<(&str, &str)> {
        self.scenes
            .sources
            .get(&event_id)
            .map(|(id, file)| (id.as_str(), file.as_str()))
    }

    /// `(map, spawn)` a new game starts at: the latest active pack that sets
    /// `game.psiv.entry_map`, the root included.
    #[must_use]
    pub fn entry_override(&self) -> Option<(u16, u16)> {
        self.all_packs().rev().find_map(|p| p.ext.entry())
    }

    /// Whether any active pack enables campaign-mode retail trigger suppression
    /// (`game.psiv.suppress_retail_triggers`).
    #[must_use]
    pub fn suppress_retail_triggers(&self) -> bool {
        self.all_packs().any(|p| p.ext.suppress_retail_triggers())
    }

    fn resolve(&self, rel_path: &str) -> Option<Resolved<'_>> {
        let norm = normalize_pack_rel_path(rel_path)?;
        if let Some(text) = self.rendered.get(&norm) {
            return Some(Resolved::Memory(text));
        }
        if let Some((path, _)) = self.files.get(&norm) {
            return Some(Resolved::Disk(path.clone()));
        }
        Some(Resolved::Disk(self.base_pack.join(norm)))
    }

    fn resolve_io(&self, rel_path: &str) -> io::Result<Resolved<'_>> {
        self.resolve(rel_path).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("invalid pack-relative path: {rel_path:?}"),
            )
        })
    }

    /// The file on disk `rel_path` resolves to (the latest overlay's asset,
    /// else the root's), or `None` for a composed document.
    #[must_use]
    pub fn resolve_asset(&self, rel_path: &str) -> Option<PathBuf> {
        match self.resolve(rel_path)? {
            Resolved::Disk(path) => Some(path),
            Resolved::Memory(_) => None,
        }
    }

    fn layer_dir(&self, layer: usize) -> Option<&Path> {
        if layer == 0 {
            Some(&self.base_pack)
        } else {
            self.active.get(layer - 1).map(|p| p.dir.as_path())
        }
    }

    fn asset_disk_path(&self, asset: &AssetFile<'_>) -> Option<PathBuf> {
        self.layer_dir(asset.layer)
            .map(|dir| dir.join(asset.file.as_str()))
    }

    fn parse_candidate_rel_paths<S: AsRef<str>>(rel_candidates: &[S]) -> Vec<RelPath> {
        let mut out = Vec::with_capacity(rel_candidates.len());
        let mut seen = BTreeSet::new();
        for rel in rel_candidates {
            if let Some(norm) = normalize_pack_rel_path(rel.as_ref())
                && let Ok(parsed) = RelPath::parse(&norm)
                && seen.insert(parsed.clone())
            {
                out.push(parsed);
            }
        }
        out
    }

    /// Resolves the winning existing asset file among `rel_candidates` with
    /// layer-first precedence: highest load-order layer that supplies any
    /// candidate wins, then candidate order within that layer.
    ///
    /// Delegates to [`Content::resolve_candidates`] for composed stacks.
    #[must_use]
    pub fn resolve_candidates<S: AsRef<str>>(&self, rel_candidates: &[S]) -> Option<PathBuf> {
        let rels = Self::parse_candidate_rel_paths(rel_candidates);
        if let Some(content) = &self.content {
            let refs: Vec<&RelPath> = rels.iter().collect();
            return content
                .resolve_candidates(&refs)
                .and_then(|asset| self.asset_disk_path(&asset));
        }
        rels.iter()
            .map(|rel| self.base_pack.join(rel.as_str()))
            .find(|path| path.is_file())
    }

    /// Resolves every existing `(layer, candidate)` asset file across
    /// `rel_candidates`, ordered highest load-order layer first and then
    /// candidate preference order within each layer.
    ///
    /// Delegates to [`Content::resolve_all_candidates`] for composed stacks.
    #[must_use]
    pub fn resolve_all_candidates<S: AsRef<str>>(&self, rel_candidates: &[S]) -> Vec<PathBuf> {
        let rels = Self::parse_candidate_rel_paths(rel_candidates);
        if let Some(content) = &self.content {
            let refs: Vec<&RelPath> = rels.iter().collect();
            return content
                .resolve_all_candidates(&refs)
                .into_iter()
                .filter_map(|asset| self.asset_disk_path(&asset))
                .collect();
        }
        rels.iter()
            .map(|rel| self.base_pack.join(rel.as_str()))
            .filter(|path| path.is_file())
            .collect()
    }

    /// Deterministic SHA-256 fingerprint of the mounted pack stack, when this
    /// overlay was composed through `kit-pack`.
    ///
    /// Note that uncached pack files (including `scenes/` scripts and assets)
    /// are read from their [`PackSource`](kit_pack::PackSource) when this
    /// method is called, so modifying a script on disk after mount can change
    /// the returned digest relative to already-compiled in-memory scenes.
    ///
    /// # Errors
    ///
    /// A pack source read failure while hashing uncached files.
    pub fn stack_fingerprint(&self) -> Option<Result<StackFingerprint, SourceError>> {
        self.content.as_deref().map(Content::stack_fingerprint)
    }

    /// Whether `rel_path` exists in the composed pack.
    #[must_use]
    pub fn is_file(&self, rel_path: &str) -> bool {
        match self.resolve(rel_path) {
            Some(Resolved::Memory(_)) => true,
            Some(Resolved::Disk(path)) => path.is_file(),
            None => false,
        }
    }

    /// Serves `text` at `rel_path` as though a composition rendered it
    /// (unit tests of loaders that read through the overlay).
    #[cfg(test)]
    pub(crate) fn insert_memory_override(&mut self, rel_path: String, text: String) {
        self.rendered.insert(rel_path, text);
    }

    /// Whether the composed pack has a file under `rel_dir`.
    pub(crate) fn has_dir(&self, rel_dir: &str) -> bool {
        let prefix = format!("{rel_dir}/");
        self.base_pack.join(rel_dir).is_dir()
            || self
                .files
                .keys()
                .chain(self.rendered.keys())
                .any(|target| target.starts_with(&prefix))
    }

    /// Raw bytes of `rel_path` in the composed pack.
    ///
    /// # Errors
    ///
    /// An invalid path, or the file could not be read.
    pub fn read_asset_bytes(&self, rel_path: &str) -> io::Result<Vec<u8>> {
        match self.resolve_io(rel_path)? {
            Resolved::Memory(text) => Ok(text.as_bytes().to_vec()),
            Resolved::Disk(path) => fs::read(path),
        }
    }

    /// UTF-8 text of `rel_path` in the composed pack.
    ///
    /// # Errors
    ///
    /// An invalid path, or the file could not be read.
    pub fn read_text(&self, rel_path: &str) -> io::Result<String> {
        match self.resolve_io(rel_path)? {
            Resolved::Memory(text) => Ok(text.to_owned()),
            Resolved::Disk(path) => fs::read_to_string(path),
        }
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

    /// Read a typed JSON record through the mounted assets and patches.
    /// Errors carry the logical pack path even for an in-memory patch.
    pub fn read_json_data<T: serde::de::DeserializeOwned>(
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

enum Resolved<'a> {
    Memory(&'a str),
    Disk(PathBuf),
}

/// The save plan of a trusted root loaded alone.
fn root_only_plan(root: &ActivePack) -> SavePlan {
    let affecting = if root.kind == PackKind::Base {
        Vec::new()
    } else {
        vec![(
            root.id.clone(),
            vec![kit_pack::saves::SaveCause::Root { kind: root.kind }],
        )]
    };
    let scope = if affecting.is_empty() {
        SaveScope::Vanilla
    } else {
        SaveScope::Profile {
            slug: root.id.as_str().to_owned(),
        }
    };
    SavePlan {
        scope,
        art_only: Vec::new(),
        affecting,
    }
}

/// `(scenes/<file>, text)` of `layer`, sorted.
///
/// In an overlay (`layer > 0`), `scenes/` files are mounted as
/// [`FileRole::Extra`]. In a root pack (`layer == 0`, such as a total
/// conversion), non-document files under `scenes/` are mounted as
/// [`FileRole::Asset`] and still participate at layer `0`.
fn scene_files(
    content: &Content,
    layer: usize,
    dir: &Path,
) -> Result<Vec<(String, String)>, ModError> {
    let Some(pack) = content.packs.get(layer) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for file in &pack.files {
        let is_scene_role = if layer == 0 {
            file.role == FileRole::Asset
        } else {
            file.role == FileRole::Extra
        };
        if !is_scene_role || file.path.strip_dir(MOD_SCENES_DIR).is_none() {
            continue;
        }
        let path = file.path.as_str();
        let raw = fs::read_to_string(dir.join(path)).map_err(|error| {
            ModError::new(
                pack.id.as_str(),
                path,
                format!("could not read scene: {error}"),
            )
        })?;
        out.push((path.to_owned(), raw));
    }
    out.sort();
    Ok(out)
}

/// The writer of a ledger position, as text.
fn writer(content: &Content, position: u32) -> String {
    content
        .writer(position)
        .map_or_else(|| "mods".to_owned(), |id| id.as_str().to_owned())
}

/// The rows overlays deleted or wrote that PSIV's cross-table checks need.
fn touched(content: &Content, overlay: &PackOverlay) -> Result<Touched, ModError> {
    let mut out = Touched::default();
    let base = |target: &str| -> Option<Value> {
        let text = fs::read_to_string(overlay.base_pack.join(target)).ok()?;
        serde_json::from_str(&text).ok()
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
