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

use super::catalog::Found;
use super::derived::{manifest_with_added_maps, reconcile_counts};
use super::ext::PsivExt;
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
use kit_pack::saves::{SavePlan, SaveScope, save_plan};
use kit_pack::{Content, FileRole, LoadOptions, PackId, PackKind, load};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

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
    fn of(found: &Found) -> Self {
        let m = &found.pack.manifest;
        Self {
            id: m.id.clone(),
            name: m.name.clone(),
            version: m.version.to_string(),
            kind: m.kind,
            dir: found.dir.clone(),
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackOverlay {
    base_pack: PathBuf,
    root: Option<ActivePack>,
    active: Vec<ActivePack>,
    rendered: BTreeMap<String, String>,
    files: BTreeMap<String, (PathBuf, usize)>,
    patched_files: Vec<String>,
    pub(super) writers: BTreeMap<String, String>,
    pub(super) added_maps: BTreeMap<String, String>,
    pub(super) scenes: ModScenes,
    pub(super) touched: Touched,
    save_plan: SavePlan,
}

impl PackOverlay {
    /// An unmodified view backed directly by the game's own pack at
    /// `base_pack`.
    #[must_use]
    pub fn base(base_pack: impl Into<PathBuf>) -> Self {
        Self {
            base_pack: base_pack.into(),
            root: None,
            active: Vec::new(),
            rendered: BTreeMap::new(),
            files: BTreeMap::new(),
            patched_files: Vec::new(),
            writers: BTreeMap::new(),
            added_maps: BTreeMap::new(),
            scenes: ModScenes::default(),
            touched: Touched::default(),
            save_plan: SavePlan {
                scope: SaveScope::Vanilla,
                art_only: Vec::new(),
                affecting: Vec::new(),
            },
        }
    }

    /// Composes `packs` (root first, then overlays in load order, as
    /// [`super::ModCatalog::activate`] returns them), runs every PSIV rule
    /// over the result and returns it with the loaded records.
    ///
    /// The game's own roots (`base`, `sandbox`) alone are read directly;
    /// anything else is composed and checked by the kit first.
    ///
    /// # Errors
    ///
    /// The first problem, naming the pack, the file and the place.
    pub fn load_validated(
        packs: Vec<Found>,
        mut sources: SourceMap,
    ) -> Result<(Self, ValidatedPack), ModError> {
        let mut overlay = Self::compose(&packs, &mut sources)?;
        let validated = overlay.validate()?;
        if overlay.scenes.has_pending() {
            overlay
                .scenes
                .compile_pending(&validated.game_data, validated.battle_files.as_ref())?;
            overlay.validate_mod_scenes(&validated.game_data, validated.battle_files.as_ref())?;
        }
        Ok((overlay, validated))
    }

    /// Direct reads still need the root's identity and save policy.
    pub(super) fn root_only(root: &Found) -> Self {
        let info = ActivePack::of(root);
        Self {
            save_plan: root_only_plan(&info),
            root: Some(info),
            ..Self::base(&root.dir)
        }
    }

    fn compose(packs: &[Found], sources: &mut SourceMap) -> Result<Self, ModError> {
        let Some((root, overlays)) = packs.split_first() else {
            return Err(ModError::new("mods", "mod.json", "no root pack to load"));
        };
        let root_info = &root.pack.manifest;
        if overlays.is_empty() && matches!(root_info.kind, PackKind::Base | PackKind::Sandbox) {
            return Ok(Self::root_only(root));
        }
        let mut overlay = Self::base(&root.dir);
        overlay.active = overlays.iter().map(ActivePack::of).collect();
        overlay.root = Some(ActivePack::of(root));
        let opened: Vec<&kit_pack::OpenPack<PsivExt>> = packs.iter().map(|f| &f.pack).collect();
        let options = LoadOptions {
            provenance: Provenance::On,
            ..LoadOptions::default()
        };
        let mut content = load(content_spec(), &opened, &options, sources)
            .map_err(|report| ModError::from_report(&report, root_info.id.as_str(), sources))?;
        overlay.save_plan = save_plan(&content, &PRESENTATION);
        overlay.take_files(&content, packs);
        overlay.render(&mut content, sources)?;
        overlay.touched = touched(&content, &overlay)?;
        for found in overlays {
            let files = scene_files(&content, found)?;
            overlay
                .scenes
                .add_pack(found.pack.manifest.id.as_str(), files)?;
        }
        Ok(overlay)
    }

    /// Records every file an overlay supplied, and who wrote each target.
    fn take_files(&mut self, content: &Content, packs: &[Found]) {
        let mut docs = BTreeSet::new();
        for pack in content.packs.iter().filter(|p| !p.kind.is_root()) {
            let id = pack.id.as_str().to_owned();
            let Some(layer) = self.active.iter().position(|a| a.id == pack.id) else {
                continue;
            };
            let Some(dir) = packs
                .iter()
                .find(|f| f.pack.manifest.id == pack.id)
                .map(|f| &f.dir)
            else {
                continue;
            };
            for file in &pack.files {
                let target = file.target.as_str().to_owned();
                match file.role {
                    FileRole::Asset => {
                        self.files
                            .insert(target.clone(), (dir.join(file.path.as_str()), layer));
                    }
                    FileRole::Patch | FileRole::Doc => {
                        docs.insert(target.clone());
                    }
                    FileRole::Added => {
                        docs.insert(target.clone());
                        self.added_maps.insert(target.clone(), id.clone());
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

    /// The first existing file among `rel_candidates`, by pack priority
    /// before candidate order: every candidate in the latest overlay, then
    /// earlier ones, then the root.
    #[must_use]
    pub fn resolve_first_by_mod_priority(&self, rel_candidates: &[String]) -> Option<PathBuf> {
        let norms: Vec<String> = rel_candidates
            .iter()
            .filter_map(|rel| normalize_pack_rel_path(rel))
            .collect();
        for layer in (0..self.active.len()).rev() {
            for norm in &norms {
                if let Some((path, l)) = self.files.get(norm)
                    && *l == layer
                {
                    return Some(path.clone());
                }
            }
        }
        norms
            .iter()
            .map(|norm| self.base_pack.join(norm))
            .find(|path| path.is_file())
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

/// `(scenes/<file>, text)` of `found`, sorted.
fn scene_files(content: &Content, found: &Found) -> Result<Vec<(String, String)>, ModError> {
    let Some(pack) = content
        .packs
        .iter()
        .find(|p| p.id == found.pack.manifest.id)
    else {
        return Ok(Vec::new());
    };
    let dir = &found.dir;
    let mut out = Vec::new();
    for file in pack.files.iter().filter(|f| f.role == FileRole::Extra) {
        let path = file.path.as_str();
        if !path.starts_with(MOD_SCENES_DIR) {
            continue;
        }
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
