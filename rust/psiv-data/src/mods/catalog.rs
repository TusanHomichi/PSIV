//! Every pack a run can load: the root at the pack directory, and what the
//! mods folder (or an explicit list) holds, resolved into a load order from
//! the player's entries in `settings.json`.
//!
//! Discovery runs in a single pass backed directly by [`BoundedPackSource`] so
//! every root and mod manifest read obeys strict byte caps and regular-file
//! symlink confinement, while preserving every unreadable/enumeration error for
//! incomplete-scan protection. Resolution uses the kit's [`kit_pack::resolve`]
//! (minimal displacement).

use super::bounded_source::{BoundedPackSource, CapturingBoundedSource};
use super::ext::PsivExt;
use super::{ModError, PsivManifest};
use kit_diag::SourceMap;
use kit_pack::manifest::LEGACY_MANIFEST_FILES;
use kit_pack::resolver::{
    Candidate, InvalidPack, ModEntry, PlanStatus, ResolveInput, ResolvedPlan, RowState, Strategy,
    resolve,
};
use kit_pack::source::{SourceError, SourceErrorKind};
use kit_pack::{KitPackError, KitPackErrorKind, ModInfo, OpenPack, PackId, PackKind, open_pack};
use kit_settings::{KnownPack, MigrationContext, MigrationInput, ModSettings};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

/// The resolver reserves every shipped root id, including the other
/// installation's save profile. Derive them from the builder's descriptors.
static SHIPPED_ROOTS: LazyLock<[ModInfo; 2]> = LazyLock::new(|| {
    [PackKind::Base, PackKind::Sandbox].map(|kind| {
        let m = super::parse_manifest(&super::root_manifest(kind)).expect("built-in descriptor");
        ModInfo {
            id: m.id,
            version: m.version,
            kind,
            relations: m.relations,
            source: m.name,
        }
    })
});

/// Where a run's mods come from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Selection {
    /// Every pack in the mods folder, in the player's saved order.
    Folder(PathBuf),
    /// Exactly these packs, all enabled, in this order (`PSIV_MODS`).
    Paths(Vec<PathBuf>),
}

/// A candidate whose `mod.json` failed.
#[derive(Debug, Clone)]
pub struct Unreadable {
    /// The folder or archive.
    pub source: String,
    /// The id its `mod.json` claims, when readable.
    pub id: Option<PackId>,
    /// The error, located, with the legacy hint when there is one.
    pub error: ModError,
}

/// One discovered pack opened through [`BoundedPackSource`], retaining its
/// exact raw `mod.json` bytes (including any BOM) for TOCTOU verification on
/// mount.
#[derive(Debug)]
pub struct CatalogPack {
    /// Lossless filesystem path when backed by disk.
    pub path: Option<PathBuf>,
    /// Human-readable source label.
    pub label: String,
    /// Validated manifest and bounded file source.
    pub pack: OpenPack<PsivExt>,
    trusted_root: bool,
    pub(super) raw_manifest: Vec<u8>,
}

/// Discovered pack context paired with any incomplete-scan reason, ready to
/// pass to `kit_settings::Store::open` or `kit_settings::load`.
#[derive(Debug, Clone, Default)]
pub struct MigrationScan {
    context: MigrationContext,
    gap: Option<String>,
}

impl MigrationScan {
    /// Marks the entire scan as unavailable for `reason` (for example when the
    /// game's root pack could not be opened).
    #[must_use]
    pub fn unscanned(reason: impl Into<String>) -> Self {
        Self {
            context: MigrationContext::default(),
            gap: Some(reason.into()),
        }
    }

    /// Discovered packs (read-only inspection).
    #[must_use]
    pub fn packs(&self) -> &[KnownPack] {
        &self.context.packs
    }

    /// Reason the scan is incomplete, if any.
    #[must_use]
    pub fn gap(&self) -> Option<&str> {
        self.gap.as_deref()
    }

    /// Borrows this scan as a [`MigrationInput`], always preserving any
    /// incomplete-scan gap.
    #[must_use]
    pub fn input(&self) -> MigrationInput<'_> {
        match &self.gap {
            Some(reason) => self.context.incomplete(reason.clone()),
            None => (&self.context).into(),
        }
    }
}

impl<'a> From<&'a MigrationScan> for MigrationInput<'a> {
    fn from(scan: &'a MigrationScan) -> Self {
        scan.input()
    }
}

/// Opens the pack at `dir` as a run's root (`base`, `sandbox`, or a
/// total conversion).
///
/// # Errors
///
/// Its `mod.json` is missing or invalid, or it is an overlay.
pub fn open_root(dir: &Path, sources: &mut SourceMap) -> Result<OpenPack<PsivExt>, ModError> {
    let label = dir.display().to_string();
    let pack = open_pack::<PsivExt>(Arc::new(BoundedPackSource::new(dir)), sources)
        .map_err(|e| ModError::from_kit(&e, &label, sources))?;
    if !pack.manifest.kind.is_root() {
        return Err(ModError::new(
            pack.manifest.id.as_str(),
            super::MOD_MANIFEST_FILE,
            format!(
                "`{label}` is an overlay; a run starts from a root pack (`base`, `sandbox`, or `total_conversion`)"
            ),
        ));
    }
    Ok(pack)
}

/// The `mod.json` of the root pack at `dir` (`psiv-pack verify`).
///
/// # Errors
///
/// As [`open_root`].
pub fn root_manifest_at(dir: &Path) -> Result<PsivManifest, ModError> {
    open_root(dir, &mut SourceMap::new()).map(|pack| pack.manifest)
}

/// The root and every mod candidate of one run.
#[derive(Debug)]
pub struct ModCatalog {
    found: Vec<CatalogPack>,
    invalid: Vec<InvalidPack>,
    unreadable: Vec<Unreadable>,
    explicit_root_aliases: Vec<String>,
    selection: Selection,
    fixed_root_id: PackId,
}

fn canonical_or_owned(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn listing_error(dir: &Path, e: &std::io::Error) -> KitPackError {
    KitPackErrorKind::Source(SourceError {
        source_label: dir.display().to_string(),
        path: None,
        kind: SourceErrorKind::Io(e.kind()),
    })
    .into()
}

fn absent(path: &Path) -> bool {
    let path: PathBuf = path.components().collect();
    for prefix in path.ancestors() {
        match fs::symlink_metadata(prefix) {
            Ok(meta) => {
                return prefix != path
                    && (meta.is_dir()
                        || (meta.is_symlink() && fs::metadata(prefix).is_ok_and(|m| m.is_dir())));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return false,
        }
    }
    true
}

fn listing(dir: &Path) -> Result<Vec<PathBuf>, KitPackError> {
    let read = match fs::read_dir(dir) {
        Ok(read) => read,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && absent(dir) => return Ok(Vec::new()),
        Err(e) => return Err(listing_error(dir, &e)),
    };
    let mut paths = read
        .map(|entry| entry.map(|e| e.path()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| listing_error(dir, &e))?;
    paths.retain(|path| {
        let name = path
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        !name.starts_with('.') && !name.starts_with('_')
    });
    paths.sort();
    Ok(paths)
}

fn has_descriptor(path: &Path) -> std::io::Result<bool> {
    for name in
        std::iter::once(super::MOD_MANIFEST_FILE).chain(LEGACY_MANIFEST_FILES.iter().copied())
    {
        match fs::symlink_metadata(path.join(name)) {
            Ok(meta) if !meta.is_dir() => return Ok(true),
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    fs::metadata(path)?;
    Ok(false)
}

fn claimed_id_from_bytes(raw: &[u8]) -> Option<PackId> {
    let trimmed = raw.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(raw);
    let value: serde_json::Value = serde_json::from_slice(trimmed).ok()?;
    let id_str = value.get("id")?.as_str()?;
    PackId::new(id_str).ok()
}

type OpenBoundedResult = Result<(OpenPack<PsivExt>, Vec<u8>), (KitPackError, Option<PackId>)>;

fn open_bounded_pack(dir: &Path, sources: &mut SourceMap) -> OpenBoundedResult {
    let src = Arc::new(CapturingBoundedSource::new(dir));
    match open_pack::<PsivExt>(Arc::clone(&src) as Arc<dyn kit_pack::PackSource>, sources) {
        Ok(pack) => {
            let raw = src.captured_manifest_bytes().unwrap_or_default();
            Ok((pack, raw))
        }
        Err(err) => {
            let claimed = src
                .captured_manifest_bytes()
                .as_deref()
                .and_then(claimed_id_from_bytes);
            Err((err, claimed))
        }
    }
}

fn to_unreadable(inv: &InvalidPack, sources: &SourceMap) -> Unreadable {
    let owner = inv.id.as_ref().map_or(inv.source.as_str(), PackId::as_str);
    let reported = if inv.is_unreadable() {
        ModError::new(
            owner,
            super::MOD_MANIFEST_FILE,
            format!("could not be read and was skipped: {}", inv.error),
        )
    } else {
        ModError::from_kit(&inv.error, owner, sources)
    };
    Unreadable {
        source: inv.source.clone(),
        id: inv.id.clone(),
        error: reported,
    }
}

impl ModCatalog {
    /// Opens the root at `root_dir` and scans `selection` in a single pass
    /// backed directly by [`BoundedPackSource`].
    ///
    /// # Errors
    ///
    /// The root's `mod.json` is missing, invalid, oversized, or an overlay.
    pub fn scan(root_dir: &Path, selection: &Selection) -> Result<Self, ModError> {
        let mut sources = SourceMap::new();
        let root_label = root_dir.display().to_string();
        let (root_pack, root_raw) = open_bounded_pack(root_dir, &mut sources)
            .map_err(|(err, _)| ModError::from_kit(&err, &root_label, &sources))?;
        if !root_pack.manifest.kind.is_root() {
            return Err(ModError::new(
                root_pack.manifest.id.as_str(),
                super::MOD_MANIFEST_FILE,
                format!(
                    "`{root_label}` is an overlay; a run starts from a root pack (`base`, `sandbox`, or `total_conversion`)"
                ),
            ));
        }
        let fixed_root_id = root_pack.manifest.id.clone();
        let root_canon = canonical_or_owned(root_dir);
        let mut seen_paths = BTreeSet::new();
        seen_paths.insert(root_canon.clone());

        let mut found = vec![CatalogPack {
            path: Some(root_dir.to_path_buf()),
            label: root_label,
            pack: root_pack,
            trusted_root: true,
            raw_manifest: root_raw,
        }];
        let mut invalid = Vec::new();
        let mut explicit_root_aliases = Vec::new();
        let mut extra_unreadable = Vec::new();

        match selection {
            Selection::Folder(dir) => match listing(dir) {
                Err(error) => {
                    invalid.push(InvalidPack {
                        source: dir.display().to_string(),
                        id: None,
                        error,
                    });
                }
                Ok(entries) => {
                    for path in entries {
                        let label = path.display().to_string();
                        let meta = match fs::metadata(&path) {
                            Ok(m) => m,
                            Err(e) => {
                                invalid.push(InvalidPack {
                                    source: label,
                                    id: None,
                                    error: listing_error(&path, &e),
                                });
                                continue;
                            }
                        };
                        if meta.is_dir() {
                            match has_descriptor(&path) {
                                Err(e) => {
                                    invalid.push(InvalidPack {
                                        source: label,
                                        id: None,
                                        error: listing_error(&path, &e),
                                    });
                                    continue;
                                }
                                Ok(false) => continue,
                                Ok(true) => {}
                            }
                            if !seen_paths.insert(canonical_or_owned(&path)) {
                                continue;
                            }
                            match open_bounded_pack(&path, &mut sources) {
                                Ok((pack, raw_manifest)) => {
                                    found.push(CatalogPack {
                                        path: Some(path),
                                        label,
                                        pack,
                                        trusted_root: false,
                                        raw_manifest,
                                    });
                                }
                                Err((err, id)) => {
                                    let error =
                                        if matches!(*err.kind, KitPackErrorKind::MissingManifest) {
                                            listing_error(
                                                &path,
                                                &std::io::ErrorKind::NotFound.into(),
                                            )
                                        } else {
                                            err
                                        };
                                    invalid.push(InvalidPack {
                                        source: label,
                                        id,
                                        error,
                                    });
                                }
                            }
                        } else if !meta.is_file() {
                            invalid.push(InvalidPack {
                                source: label.clone(),
                                id: None,
                                error: KitPackErrorKind::Source(SourceError {
                                    source_label: label,
                                    path: None,
                                    kind: SourceErrorKind::NotRegularFile,
                                })
                                .into(),
                            });
                        }
                    }
                }
            },
            Selection::Paths(paths) => {
                for path in paths {
                    let label = path.display().to_string();
                    let canon = canonical_or_owned(path);
                    if canon == root_canon {
                        explicit_root_aliases.push(label.clone());
                        extra_unreadable.push(Unreadable {
                            source: label.clone(),
                            id: Some(fixed_root_id.clone()),
                            error: ModError::new(
                                fixed_root_id.as_str(),
                                super::MOD_MANIFEST_FILE,
                                format!(
                                    "explicit mod path `{label}` duplicates the installed root pack"
                                ),
                            ),
                        });
                        continue;
                    }
                    let meta = match fs::metadata(path) {
                        Ok(m) => m,
                        Err(e) => {
                            invalid.push(InvalidPack {
                                source: label,
                                id: None,
                                error: listing_error(path, &e),
                            });
                            continue;
                        }
                    };
                    if meta.is_file() {
                        extra_unreadable.push(Unreadable {
                            source: label.clone(),
                            id: None,
                            error: ModError::new(
                                &label,
                                super::MOD_MANIFEST_FILE,
                                "not a pack: no `mod.json` here",
                            ),
                        });
                        continue;
                    }
                    if !meta.is_dir() {
                        invalid.push(InvalidPack {
                            source: label.clone(),
                            id: None,
                            error: KitPackErrorKind::Source(SourceError {
                                source_label: label,
                                path: None,
                                kind: SourceErrorKind::NotRegularFile,
                            })
                            .into(),
                        });
                        continue;
                    }
                    if !seen_paths.insert(canon) {
                        continue;
                    }
                    match open_bounded_pack(path, &mut sources) {
                        Ok((pack, raw_manifest)) => {
                            found.push(CatalogPack {
                                path: Some(path.clone()),
                                label,
                                pack,
                                trusted_root: false,
                                raw_manifest,
                            });
                        }
                        Err((error, id)) => {
                            invalid.push(InvalidPack {
                                source: label,
                                id,
                                error,
                            });
                        }
                    }
                }
            }
        }

        let mut unreadable: Vec<Unreadable> = invalid
            .iter()
            .map(|inv| to_unreadable(inv, &sources))
            .collect();
        unreadable.extend(extra_unreadable);

        Ok(Self {
            found,
            invalid,
            unreadable,
            explicit_root_aliases,
            selection: selection.clone(),
            fixed_root_id,
        })
    }

    fn fixed_root(&self) -> &CatalogPack {
        self.found
            .iter()
            .find(|f| f.trusted_root && f.pack.manifest.id == self.fixed_root_id)
            .expect("ModCatalog always keeps its fixed root")
    }

    /// The root's descriptor.
    #[must_use]
    pub fn root(&self) -> &PsivManifest {
        &self.fixed_root().pack.manifest
    }

    /// Launch without overlays, retaining the installed root's save profile.
    #[must_use]
    pub fn unmodified(&self) -> super::PackOverlay {
        super::PackOverlay::root_only(self.fixed_root())
    }

    /// Every mod that opened, in discovery order.
    pub fn mods(&self) -> impl Iterator<Item = &CatalogPack> {
        self.found.iter().filter(|f| !f.trusted_root)
    }

    /// Candidates whose `mod.json` failed (never loaded).
    #[must_use]
    pub fn unreadable(&self) -> &[Unreadable] {
        &self.unreadable
    }

    fn incomplete_reason(&self) -> Option<String> {
        let missing: Vec<&str> = self
            .invalid
            .iter()
            .filter(|pack| pack.is_unreadable())
            .map(|pack| pack.source.as_str())
            .collect();
        (!missing.is_empty()).then(|| format!("could not read {}", missing.join(", ")))
    }

    /// What a `settings.json` migration may consult: every pack found here,
    /// and whether the scan missed one it could not read at all.
    #[must_use]
    pub fn migration_scan(&self) -> MigrationScan {
        let packs = self
            .found
            .iter()
            .map(|found| KnownPack {
                id: found.pack.manifest.id.clone(),
                kind: found.pack.manifest.kind,
                path: found
                    .path
                    .clone()
                    .unwrap_or_else(|| PathBuf::from(&found.label)),
                enabled_by_default: found.pack.manifest.kind != PackKind::TotalConversion,
            })
            .collect();
        MigrationScan {
            context: MigrationContext { packs },
            gap: self.incomplete_reason(),
        }
    }

    fn resolve_entries(&self, entries: &[ModEntry]) -> ResolvedPlan {
        let root = self.fixed_root();
        let mut roots = vec![ModInfo::of(&root.pack)];
        for reserved in &*SHIPPED_ROOTS {
            if reserved.id != root.pack.manifest.id {
                roots.push(reserved.clone());
            }
        }
        let mut candidates: Vec<Candidate> = self
            .mods()
            .map(|f| Candidate::Valid(ModInfo::of(&f.pack)))
            .collect();
        candidates.extend(self.invalid.iter().map(|i| Candidate::Invalid {
            source: i.source.clone(),
            id: i.id.clone(),
            error: i.error.clone(),
        }));
        resolve(
            &ResolveInput {
                roots: &roots,
                default_root: Some(&root.pack.manifest.id),
                candidates: &candidates,
                entries,
            },
            Strategy::MinimalDisplacement,
        )
    }

    /// The load order for the player's `entries` (or, for an explicit
    /// list, that list in order, all enabled).
    #[must_use]
    pub fn plan(&self, mods: &ModSettings) -> ResolvedPlan {
        match &self.selection {
            Selection::Folder(_) => self.resolve_entries(&mods.entries),
            Selection::Paths(_) => {
                let entries: Vec<ModEntry> = self
                    .mods()
                    .map(|f| ModEntry {
                        id: f.pack.manifest.id.clone(),
                        enabled: true,
                    })
                    .collect();
                let mut plan = self.resolve_entries(&entries);
                if !self.explicit_root_aliases.is_empty() {
                    let root = self.fixed_root();
                    let mut sources = vec![root.label.clone()];
                    sources.extend(self.explicit_root_aliases.iter().cloned());
                    plan.errors
                        .push(kit_pack::resolver::PlanError::DuplicateId {
                            id: root.pack.manifest.id.clone(),
                            sources,
                        });
                    plan.status = PlanStatus::Blocked;
                    plan.load_order.clear();
                }
                plan
            }
        }
    }

    /// Mounts and validates `plan` into a composed [`super::PackOverlay`] and
    /// [`super::ValidatedPack`].
    ///
    /// # Errors
    ///
    /// The plan is not ready (a broken order, conflicts, missing
    /// requirements or errors), an explicit path failed to open or aliased
    /// the installed root, or pack composition/validation failed; the error
    /// names the first problem.
    pub fn load_validated(
        self,
        plan: &ResolvedPlan,
    ) -> Result<(super::PackOverlay, super::ValidatedPack), ModError> {
        if matches!(self.selection, Selection::Paths(_)) {
            if let Some(bad) = self.unreadable.first() {
                return Err(bad.error.clone());
            }
            let current = self.plan(&ModSettings::default());
            if let Some(problem) = plan_problem(&current) {
                return Err(problem);
            }
            if plan.root != current.root || plan.load_order != current.load_order {
                return Err(ModError::new(
                    "mods",
                    super::MOD_MANIFEST_FILE,
                    "stale load plan does not match the explicit mod selection",
                ));
            }
        }
        if let Some(problem) = plan_problem(plan) {
            return Err(problem);
        }
        let Some(ordered) = resolve_packs_for_plan(&self.found, &self.fixed_root_id, plan) else {
            return Err(ModError::new(
                "mods",
                super::MOD_MANIFEST_FILE,
                KitPackErrorKind::BadLoadOrder {
                    index: 0,
                    kind: PackKind::Overlay,
                }
                .to_string(),
            ));
        };
        super::PackOverlay::load_from_catalog(&ordered)
    }
}

fn resolve_packs_for_plan<'a>(
    found: &'a [CatalogPack],
    fixed_root_id: &PackId,
    plan: &ResolvedPlan,
) -> Option<Vec<&'a CatalogPack>> {
    if plan.status != PlanStatus::Ready || plan.load_order.is_empty() {
        return None;
    }
    if plan.root.as_ref() != Some(&plan.load_order[0]) {
        return None;
    }
    let mut seen_order = BTreeSet::new();
    let mut packs = Vec::with_capacity(plan.load_order.len());
    for (idx, id) in plan.load_order.iter().enumerate() {
        if !seen_order.insert(id) {
            return None;
        }
        let mut matches = found.iter().filter(|f| f.pack.manifest.id == *id);
        let entry = matches.next()?;
        if matches.next().is_some() {
            return None;
        }
        let kind = entry.pack.manifest.kind;
        if idx == 0 {
            if !kind.is_root() {
                return None;
            }
            if matches!(kind, PackKind::Base | PackKind::Sandbox) {
                if !entry.trusted_root || id != fixed_root_id {
                    return None;
                }
            } else if kind == PackKind::TotalConversion && !entry.trusted_root {
                let enabled_tc_root = plan.rows.iter().any(|row| {
                    row.id.as_ref() == Some(id)
                        && row.kind == Some(PackKind::TotalConversion)
                        && row.enabled
                        && row.state == RowState::Root
                });
                if !enabled_tc_root {
                    return None;
                }
            }
        } else if kind.is_root() {
            return None;
        }
        packs.push(entry);
    }

    // Revalidate every manifest relation across the resolved load order so a
    // stale ready plan cannot bypass newly introduced dependencies, versions,
    // ordering constraints, or conflicts.
    let positions: BTreeMap<&PackId, (usize, &OpenPack<PsivExt>)> = packs
        .iter()
        .enumerate()
        .map(|(idx, entry)| (&entry.pack.manifest.id, (idx, &entry.pack)))
        .collect();
    for (idx, entry) in packs.iter().enumerate() {
        let rel = &entry.pack.manifest.relations;
        for (dep_id, req) in &rel.requires {
            let &(dep_idx, dep_pack) = positions.get(dep_id)?;
            if dep_idx >= idx || !req.matches(&dep_pack.manifest.version) {
                return None;
            }
        }
        for other_id in &rel.load_after {
            if let Some(&(other_idx, _)) = positions.get(other_id)
                && other_idx >= idx
            {
                return None;
            }
        }
        for other_id in &rel.load_before {
            if let Some(&(other_idx, _)) = positions.get(other_id)
                && idx >= other_idx
            {
                return None;
            }
        }
        for (other_id, req) in &rel.conflicts {
            if let Some(&(_, other_pack)) = positions.get(other_id)
                && other_id != &entry.pack.manifest.id
                && req.matches(&other_pack.manifest.version)
            {
                return None;
            }
        }
    }

    Some(packs)
}

/// Whether discovery failed before it could identify every candidate.
#[must_use]
pub fn has_unreadable_packs(plan: &ResolvedPlan) -> bool {
    plan.has_unreadable()
}

/// The entries a Mods screen starts from: the resolver's (new packs added,
/// stale ones dropped), or, while a pack cannot be read, the saved entries
/// exactly as they are, so no flag or place is lost.
#[must_use]
pub fn effective_entries(saved: &ModSettings, plan: &ResolvedPlan) -> ModSettings {
    ModSettings {
        root: saved.root.clone(),
        entries: plan.effective_entries(&saved.entries),
    }
}

/// `draft` as the entries to write to `settings.json`.
///
/// # Errors
///
/// Discovery is incomplete. Keep the saved list until the next complete scan.
pub fn entries_to_save(plan: &ResolvedPlan, draft: &ModSettings) -> Result<ModSettings, ModError> {
    match plan.entries_to_save(&draft.entries) {
        Ok(entries) => Ok(ModSettings {
            root: draft.root.clone(),
            entries,
        }),
        Err(pack) => Err(ModError::new(
            pack.source.clone(),
            super::MOD_MANIFEST_FILE,
            format!(
                "could not be read, so the mod list stays as saved until it can be: {}",
                pack.error
            ),
        )),
    }
}

/// Loads the root at `root_dir` with exactly the packs at `mods`, all
/// enabled, in that order (`psiv-pack mod check`, `PSIV_MODS`): any pack
/// that does not open, a broken order, or a failed check is an error.
///
/// # Errors
///
/// The first problem, naming the pack, the file and the place.
pub fn load_paths(
    root_dir: &Path,
    mods: &[PathBuf],
) -> Result<(super::PackOverlay, super::ValidatedPack), ModError> {
    let catalog = ModCatalog::scan(root_dir, &Selection::Paths(mods.to_vec()))?;
    if let Some(bad) = catalog.unreadable().first() {
        return Err(bad.error.clone());
    }
    let plan = catalog.plan(&ModSettings::default());
    catalog.load_validated(&plan)
}

/// Why `plan` cannot load, as the error the player sees.
#[must_use]
pub fn plan_problem(plan: &ResolvedPlan) -> Option<ModError> {
    let owner = |id: &PackId| id.as_str().to_owned();
    match plan.status {
        PlanStatus::Ready => None,
        PlanStatus::NeedsReorder => {
            let cycle = plan.violations.first().map_or_else(String::new, |edges| {
                edges
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            });
            let who = plan
                .violations
                .first()
                .and_then(|e| e.first())
                .map_or_else(|| "mods".to_owned(), |e| owner(&e.to));
            Some(ModError::new(
                who,
                super::MOD_MANIFEST_FILE,
                format!(
                    "the load order breaks a rule ({cycle}); apply the suggested order on the Mods screen"
                ),
            ))
        }
        PlanStatus::Blocked => {
            if let Some(error) = plan.errors.first() {
                return Some(ModError::new(
                    "mods",
                    super::MOD_MANIFEST_FILE,
                    error.to_string(),
                ));
            }
            if let Some(missing) = plan.missing.first() {
                return Some(ModError::new(
                    owner(&missing.dependent),
                    super::MOD_MANIFEST_FILE,
                    format!(
                        "requires `{}` {}, which {}",
                        missing.dependency,
                        missing.range,
                        missing_text(&missing.problem)
                    ),
                ));
            }
            plan.conflicts.first().map(|c| {
                ModError::new(
                    owner(&c.declared_by),
                    super::MOD_MANIFEST_FILE,
                    format!("conflicts with `{}` {}", c.other, c.range),
                )
            })
        }
    }
}

fn missing_text(problem: &kit_pack::resolver::MissingProblem) -> String {
    use kit_pack::resolver::MissingProblem;
    match problem {
        MissingProblem::Absent => "is not installed".to_owned(),
        MissingProblem::Disabled => "is not enabled for this run".to_owned(),
        MissingProblem::Incompatible { found } => format!("is installed at version {found}"),
        MissingProblem::RootCannotRequire => "a root pack cannot require".to_owned(),
        MissingProblem::Invalid => "only a pack whose mod.json failed claims".to_owned(),
        _ => "is unavailable".to_owned(),
    }
}
