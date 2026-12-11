//! The one loader. Runtime loading, the in-game mod manager's pre-check and
//! the CLI validator all call [`load`]; [`check`] is literally `load` with
//! the content dropped, so a loader and a validator cannot drift apart.
//!
//! Each pack file is listed once and parsed once. Root packs (base, sandbox,
//! total conversion) supply complete tables at their pack paths; overlays
//! supply `patches/`, `assets/` and the game's declared extra directories.
//! Every error is collected (never just the first) and located by file,
//! token span and JSON pointer.

mod checks;
mod tables;

use crate::discovery::{Pack, file_error};
use crate::error::{ErrorKind, KitError, Report};
use crate::json::Node;
use crate::manifest::{GameExt, MANIFEST_FILE, PackId, PackKind};
use crate::schema::{ContentSchema, ErasedTable, Table, TableHandle};
use crate::source::{RelPath, SourceMap};
use crate::spec::RecordKey;
use std::collections::BTreeMap;
use tables::TableState;

/// Directory of record patches inside an overlay.
pub const PATCHES_DIR: &str = "patches";
/// Directory of replacement and new assets inside an overlay.
pub const ASSETS_DIR: &str = "assets";

/// What a pack file was used for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileRole {
    /// A complete table in a root pack.
    Table,
    /// A record patch (overlay `patches/`).
    Patch,
    /// An asset (root file outside tables, or overlay `assets/`).
    Asset,
    /// A file in one of the game's extra directories (overlay only).
    Extra,
}

/// One file a pack contributed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackFile {
    /// Path inside the pack.
    pub path: RelPath,
    /// Pack path it applies to (below `patches/` or `assets/`, else `path`).
    pub target: RelPath,
    /// What it was used for.
    pub role: FileRole,
}

/// The files one active pack contributed, as the loader actually used them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackFiles {
    /// Pack id.
    pub id: PackId,
    /// Pack kind.
    pub kind: PackKind,
    /// Whether the pack's game extension changes what a save means.
    pub ext_affects_saves: bool,
    /// Files in pack order.
    pub files: Vec<PackFile>,
}

/// Which pack supplies an asset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetSource {
    /// Load-order layer (0 is the root).
    pub layer: usize,
    /// Pack id.
    pub pack: PackId,
}

/// Loaded, validated content.
pub struct Content {
    schema_id: u64,
    typed: Vec<ErasedTable>,
    /// Merged record trees by table name (origins intact), for game code
    /// that reads tables the kit does not decode further.
    pub records: BTreeMap<&'static str, BTreeMap<RecordKey, Node>>,
    /// Every asset and the pack that supplies it (latest layer wins).
    pub assets: BTreeMap<RelPath, AssetSource>,
    /// Files each active pack contributed, in load order.
    pub packs: Vec<PackFiles>,
}

impl Content {
    /// The decoded table behind `handle` (`None` for a handle from another
    /// schema).
    #[must_use]
    pub fn table<T: 'static>(&self, handle: &TableHandle<T>) -> Option<&Table<T>> {
        if handle.schema != self.schema_id {
            return None;
        }
        self.typed.get(handle.index)?.downcast_ref::<Table<T>>()
    }
}

/// Loads `packs` (root first, then overlays in load order).
pub fn load<Ext: GameExt>(
    schema: &ContentSchema,
    packs: &[&Pack<Ext>],
    sources: &mut SourceMap,
) -> Result<Content, Report> {
    let mut state = State {
        schema,
        tables: schema
            .tables
            .iter()
            .map(|_| TableState::default())
            .collect(),
        assets: BTreeMap::new(),
        asset_layers: BTreeMap::new(),
        errors: Vec::new(),
        label_to_pack: BTreeMap::new(),
        pack_files: Vec::new(),
    };
    for (layer, pack) in packs.iter().enumerate() {
        let kind = pack.manifest.kind;
        if (layer == 0) != kind.is_root() {
            state.errors.push(
                KitError::new(ErrorKind::BadLoadOrder { index: layer, kind }, None)
                    .in_pack(&pack.manifest.id),
            );
            continue;
        }
        state
            .label_to_pack
            .insert(pack.source.label().to_owned(), pack.manifest.id.clone());
        state.load_pack(layer, pack, sources);
    }
    if packs.is_empty() {
        state.errors.push(KitError::new(
            ErrorKind::BadLoadOrder {
                index: 0,
                kind: PackKind::Overlay,
            },
            None,
        ));
    }
    state.finish(sources)
}

/// Validates `packs` exactly as [`load`] would, returning every error.
pub fn check<Ext: GameExt>(
    schema: &ContentSchema,
    packs: &[&Pack<Ext>],
    sources: &mut SourceMap,
) -> Report {
    load(schema, packs, sources).err().unwrap_or_default()
}

struct State<'s> {
    schema: &'s ContentSchema,
    tables: Vec<TableState>,
    assets: BTreeMap<RelPath, AssetSource>,
    asset_layers: BTreeMap<RelPath, usize>,
    errors: Vec<KitError>,
    label_to_pack: BTreeMap<String, PackId>,
    pack_files: Vec<PackFiles>,
}

impl State<'_> {
    fn load_pack<Ext: GameExt>(&mut self, layer: usize, pack: &Pack<Ext>, sources: &mut SourceMap) {
        let id = &pack.manifest.id;
        let kind = pack.manifest.kind;
        let files = match pack.source.list() {
            Ok(files) => files,
            Err(e) => {
                self.errors
                    .push(KitError::new(ErrorKind::Source(e), None).in_pack(id));
                return;
            }
        };
        let mut used = Vec::new();
        let mut table_files = Vec::new();
        for path in files {
            if path.as_str() == MANIFEST_FILE {
                continue;
            }
            match self.classify(kind, &path) {
                Ok(file) => {
                    if matches!(file.role, FileRole::Table | FileRole::Patch) {
                        table_files.push(file.clone());
                    }
                    if file.role == FileRole::Asset {
                        self.assets.insert(
                            file.target.clone(),
                            AssetSource {
                                layer,
                                pack: id.clone(),
                            },
                        );
                        self.asset_layers.insert(file.target.clone(), layer);
                    }
                    used.push(file);
                }
                Err(kind) => self.errors.push(KitError::new(kind, None).in_pack(id)),
            }
        }
        if kind.is_root() {
            for spec in self.schema.tables.iter().map(|t| t.spec) {
                if spec.required && !table_files.iter().any(|f| spec.owns(&f.target)) {
                    self.errors.push(
                        KitError::new(ErrorKind::MissingRequiredTable { table: spec.name }, None)
                            .in_pack(id),
                    );
                }
            }
        }
        let mut touched = BTreeMap::new();
        for file in &table_files {
            let Some(index) = self
                .schema
                .tables
                .iter()
                .position(|t| t.spec.owns(&file.target))
            else {
                continue;
            };
            let (file_id, node) = match sources.parse(pack.source.as_ref(), &file.path) {
                Ok(parsed) => parsed,
                Err(e) => {
                    self.errors.push(file_error(e).in_pack(id));
                    continue;
                }
            };
            let spec = self.schema.tables[index].spec;
            let errors = if file.role == FileRole::Table {
                self.tables[index].add_root_file(spec, file_id, &node)
            } else {
                let cx = tables::PatchCx {
                    spec,
                    layer,
                    file: file_id,
                    asset_layers: &self.asset_layers,
                };
                self.tables[index].apply_patch_file(&cx, &node, &mut touched)
            };
            self.errors
                .extend(errors.into_iter().map(|e| e.in_pack(id)));
        }
        self.pack_files.push(PackFiles {
            id: id.clone(),
            kind,
            ext_affects_saves: pack.manifest.game.affects_saves(),
            files: used,
        });
    }

    fn classify(&self, kind: PackKind, path: &RelPath) -> Result<PackFile, ErrorKind> {
        let file = |target: RelPath, role| PackFile {
            path: path.clone(),
            target,
            role,
        };
        if kind.is_root() {
            let role = if self.schema.owner(path).is_some() {
                FileRole::Table
            } else {
                FileRole::Asset
            };
            return Ok(file(path.clone(), role));
        }
        if let Some(target) = path.strip_dir(PATCHES_DIR) {
            return if self.schema.owner(&target).is_some() {
                Ok(file(target, FileRole::Patch))
            } else {
                Err(ErrorKind::UnknownPatchTarget { path: target })
            };
        }
        if let Some(target) = path.strip_dir(ASSETS_DIR) {
            return match self.schema.owner(&target) {
                Some(spec) => Err(ErrorKind::TableAsAsset {
                    path: target,
                    table: spec.name,
                }),
                None => Ok(file(target, FileRole::Asset)),
            };
        }
        if self
            .schema
            .extra_dirs
            .iter()
            .any(|d| path.strip_dir(d).is_some())
        {
            return Ok(file(path.clone(), FileRole::Extra));
        }
        Err(ErrorKind::UnexpectedFile {
            path: path.clone(),
            kind,
        })
    }

    fn finish(mut self, sources: &SourceMap) -> Result<Content, Report> {
        let records: BTreeMap<&'static str, BTreeMap<RecordKey, Node>> = self
            .schema
            .tables
            .iter()
            .zip(&self.tables)
            .map(|(reg, state)| (reg.spec.name, state.nodes()))
            .collect();
        let attribute = |e: KitError| -> KitError {
            let pack =
                e.at.as_ref()
                    .and_then(|at| sources.file(at.file))
                    .and_then(|f| self.label_to_pack.get(&f.source_label));
            match pack {
                Some(p) => e.in_pack(p),
                None => e,
            }
        };
        let root_label: Option<&String> = self
            .pack_files
            .first()
            .and_then(|p| self.label_to_pack.iter().find(|(_, id)| **id == p.id))
            .map(|(label, _)| label);
        let is_root_file = |file: crate::json::FileId| {
            sources
                .file(file)
                .is_some_and(|f| Some(&f.source_label) == root_label)
        };
        let mut post = checks::cross_refs(self.schema, &records);
        post.extend(checks::budgets(self.schema, &records, &is_root_file));
        let mut typed = Vec::new();
        for reg in &self.schema.tables {
            match reg.validator.decode_all(&records[reg.spec.name]) {
                Ok(table) => typed.push(table),
                Err(errors) => post.extend(checks::decode_errors(reg.spec.name, errors)),
            }
        }
        self.errors.extend(post.into_iter().map(attribute));
        if !self.errors.is_empty() {
            return Err(Report {
                errors: self.errors,
            });
        }
        Ok(Content {
            schema_id: self.schema.id,
            typed,
            records,
            assets: self.assets,
            packs: self.pack_files,
        })
    }
}
