//! Every pack a run can load: the root at the pack directory, and what the
//! mods folder (or an explicit list) holds, resolved into a load order from
//! the player's entries in `settings.json`.
//!
//! Discovery, catalog management, and resolution are the kit's
//! ([`kit_pack::PackCatalog::open_with_fixed_root`], [`kit_pack::resolve`],
//! minimal displacement). A pack whose `mod.json` fails never loads and never
//! blocks the others; it is reported with its typed error (and the migration
//! hint for a pre-kit `mod.json`).
//!
//! While discovery is incomplete, the kit keeps unmatched entries and
//! their flags for the next scan. The Mods screen also keeps the exact
//! saved draft ([`effective_entries`]) and refuses list changes
//! ([`entries_to_save`]) until it can show every available choice.

use super::bounded_source::{BoundedPackSource, check_manifest_bounded};
use super::ext::PsivExt;
use super::{ModError, PsivManifest};
use kit_diag::SourceMap;
use kit_pack::resolver::ResolvedPlan;
use kit_pack::{
    FoundPack, KitPackErrorKind, ModInfo, OpenPack, PackCatalog, PackId, ScanPath, open_pack,
};
pub use kit_settings::MigrationScan;
use kit_settings::ModSettings;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

/// The resolver reserves every shipped root id, including the other
/// installation's save profile. Derive them from the builder's descriptors.
static SHIPPED_ROOTS: LazyLock<[ModInfo; 2]> = LazyLock::new(|| {
    [super::PackKind::Base, super::PackKind::Sandbox].map(|kind| {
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
    inner: PackCatalog<PsivExt>,
    unreadable: Vec<Unreadable>,
    explicit_root_aliases: Vec<String>,
    selection: Selection,
}

impl ModCatalog {
    /// Opens the root at `root_dir` and scans `selection`.
    ///
    /// # Errors
    ///
    /// The root's `mod.json` is missing or invalid.
    pub fn scan(root_dir: &Path, selection: &Selection) -> Result<Self, ModError> {
        // Enforce bounded regular-file manifest reading on the root pack before
        // `PackCatalog::open_with_fixed_root` touches the filesystem.
        open_root(root_dir, &mut SourceMap::new())?;

        let mut pre_unreadable = Vec::new();
        let places: Vec<ScanPath> = match selection {
            Selection::Folder(dir) => {
                let mut oversized_dirs = std::collections::BTreeSet::new();
                if let Ok(entries) = std::fs::read_dir(dir) {
                    for entry in entries.flatten() {
                        let name = entry.file_name();
                        let name_str = name.to_string_lossy();
                        if name_str.starts_with('.') || name_str.starts_with('_') {
                            continue;
                        }
                        if entry.file_type().is_ok_and(|ft| ft.is_dir()) {
                            let child = entry.path();
                            if let Err(err) = check_manifest_bounded(&child)
                                && matches!(
                                    err.kind,
                                    kit_pack::source::SourceErrorKind::Container(_)
                                )
                            {
                                let source = child.display().to_string();
                                pre_unreadable.push(Unreadable {
                                    source: source.clone(),
                                    id: None,
                                    error: ModError::new(
                                        &source,
                                        super::MOD_MANIFEST_FILE,
                                        err.to_string(),
                                    ),
                                });
                                oversized_dirs.insert(child);
                            }
                        }
                    }
                }
                if oversized_dirs.is_empty() {
                    vec![ScanPath::Folder(dir.clone())]
                } else {
                    let mut safe_places = Vec::new();
                    if let Ok(entries) = std::fs::read_dir(dir) {
                        let mut children: Vec<PathBuf> = entries
                            .flatten()
                            .filter_map(|entry| {
                                let name = entry.file_name();
                                let name_str = name.to_string_lossy();
                                if name_str.starts_with('.') || name_str.starts_with('_') {
                                    return None;
                                }
                                let child = entry.path();
                                if oversized_dirs.contains(&child) {
                                    return None;
                                }
                                let has_desc = entry.file_type().is_ok_and(|ft| ft.is_dir())
                                    && (std::fs::symlink_metadata(
                                        child.join(super::MOD_MANIFEST_FILE),
                                    )
                                    .is_ok()
                                        || std::fs::symlink_metadata(child.join("pack.json"))
                                            .is_ok());
                                has_desc.then_some(child)
                            })
                            .collect();
                        children.sort();
                        safe_places.extend(children.into_iter().map(ScanPath::Pack));
                    }
                    safe_places
                }
            }
            Selection::Paths(paths) => {
                let mut filtered = Vec::with_capacity(paths.len());
                for path in paths {
                    if let Err(err) = check_manifest_bounded(path)
                        && matches!(err.kind, kit_pack::source::SourceErrorKind::Container(_))
                    {
                        let source = path.display().to_string();
                        pre_unreadable.push(Unreadable {
                            source: source.clone(),
                            id: None,
                            error: ModError::new(
                                &source,
                                super::MOD_MANIFEST_FILE,
                                err.to_string(),
                            ),
                        });
                        continue;
                    }
                    filtered.push(ScanPath::Pack(path.clone()));
                }
                filtered
            }
        };
        let inner = match PackCatalog::<PsivExt>::open_with_fixed_root(root_dir, &places, &[]) {
            Ok(catalog) => catalog,
            Err(error) => {
                // Cold error path: re-open the root with a dedicated SourceMap
                // so syntax/decode failures keep exact line/column spans and
                // overlay roots report PSIV's actionable message.
                open_root(root_dir, &mut SourceMap::new())?;
                let label = root_dir.display().to_string();
                return Err(ModError::from_kit(&error, &label, &SourceMap::new()));
            }
        };

        let mut unreadable = pre_unreadable;
        for inv in inner.invalid() {
            let owner = inv.id.as_ref().map_or(inv.source.as_str(), PackId::as_str);
            let reported = if inv.is_unreadable() {
                ModError::new(
                    owner,
                    super::MOD_MANIFEST_FILE,
                    format!("could not be read and was skipped: {}", inv.error),
                )
            } else {
                ModError::from_kit(&inv.error, owner, inner.sources())
            };
            unreadable.push(Unreadable {
                source: inv.source.clone(),
                id: inv.id.clone(),
                error: reported,
            });
        }
        let mut explicit_root_aliases = Vec::new();
        // A folder in `mods/` that is no pack is not a candidate;
        // a path the player named must be one and must not alias the installed root.
        if let Selection::Paths(paths) = selection {
            let root_canon =
                std::fs::canonicalize(root_dir).unwrap_or_else(|_| root_dir.to_path_buf());
            let root_id = inner.default_root(None).map(|r| r.pack.manifest.id.clone());
            for path in paths {
                let canon = std::fs::canonicalize(path).unwrap_or_else(|_| path.clone());
                if canon == root_canon {
                    let source = path.display().to_string();
                    let owner = root_id.as_ref().map_or(source.as_str(), PackId::as_str);
                    explicit_root_aliases.push(source.clone());
                    unreadable.push(Unreadable {
                        source: source.clone(),
                        id: root_id.clone(),
                        error: ModError::new(
                            owner,
                            super::MOD_MANIFEST_FILE,
                            format!(
                                "explicit mod path `{source}` duplicates the installed root pack"
                            ),
                        ),
                    });
                }
            }
            for ign in inner.ignored() {
                unreadable.push(Unreadable {
                    source: ign.label.clone(),
                    id: None,
                    error: ModError::new(
                        &ign.label,
                        super::MOD_MANIFEST_FILE,
                        "not a pack: no `mod.json` here",
                    ),
                });
            }
        }
        Ok(Self {
            inner,
            unreadable,
            explicit_root_aliases,
            selection: selection.clone(),
        })
    }

    fn fixed_root(&self) -> &FoundPack<PsivExt> {
        self.inner
            .default_root(None)
            .expect("PackCatalog::open_with_fixed_root always keeps its fixed root")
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
    pub fn mods(&self) -> impl Iterator<Item = &FoundPack<PsivExt>> {
        self.inner.found().iter().filter(|f| !f.is_trusted_root())
    }

    /// Candidates whose `mod.json` failed (never loaded).
    #[must_use]
    pub fn unreadable(&self) -> &[Unreadable] {
        &self.unreadable
    }

    /// What a `settings.json` migration may consult: every pack found here,
    /// and whether the scan missed one it could not read at all. A malformed
    /// descriptor is a pack the player sees and fixes, so it leaves the scan
    /// complete.
    #[must_use]
    pub fn migration_scan(&self) -> MigrationScan {
        MigrationScan::from_catalog(&self.inner)
    }

    /// The load order for the player's `entries` (or, for an explicit
    /// list, that list in order, all enabled).
    #[must_use]
    pub fn plan(&self, mods: &ModSettings) -> ResolvedPlan {
        match &self.selection {
            Selection::Folder(_) => self.inner.plan(&*SHIPPED_ROOTS, None, &mods.entries),
            Selection::Paths(_) => {
                let mut plan = self.inner.plan_in_order(&*SHIPPED_ROOTS);
                if !self.explicit_root_aliases.is_empty() {
                    let root = self.fixed_root();
                    let mut sources = vec![root.label.clone()];
                    sources.extend(self.explicit_root_aliases.iter().cloned());
                    plan.errors
                        .push(kit_pack::resolver::PlanError::DuplicateId {
                            id: root.pack.manifest.id.clone(),
                            sources,
                        });
                    plan.status = kit_pack::resolver::PlanStatus::Blocked;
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
        mut self,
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
        if self.inner.packs_for_plan(plan).is_none() {
            return Err(ModError::new(
                "mods",
                super::MOD_MANIFEST_FILE,
                KitPackErrorKind::BadLoadOrder {
                    index: 0,
                    kind: super::PackKind::Overlay,
                }
                .to_string(),
            ));
        }
        super::PackOverlay::load_from_catalog(&mut self.inner, plan)
    }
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
    use kit_pack::resolver::PlanStatus;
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
