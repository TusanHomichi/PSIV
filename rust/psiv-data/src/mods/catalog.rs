//! Every pack a run can load: the root at the pack directory, and what the
//! mods folder (or an explicit list) holds, resolved into a load order from
//! the player's entries in `settings.json`.
//!
//! Discovery and resolution are the kit's ([`kit_pack::discover`],
//! [`kit_pack::resolve`], minimal displacement). A pack whose `mod.json`
//! fails never loads and never blocks the others; it is reported with its
//! typed error (and the migration hint for a pre-kit `mod.json`).
//!
//! A pack the system could not read at all (the mods folder, or a
//! `mod.json`, unreadable) has no known id, so the resolver cannot keep its
//! entry: [`has_unreadable_packs`] then keeps the saved entries as they are
//! ([`effective_entries`]) and refuses to save a new list
//! ([`entries_to_save`]) until it can be read.

use super::ext::PsivExt;
use super::{ModError, PsivManifest};
use kit_diag::SourceMap;
use kit_pack::discovery::DiscoveryEntry;
use kit_pack::resolver::{Candidate, ResolvedPlan};
use kit_pack::source::SourceErrorKind;
use kit_pack::{
    DirectorySource, KitPackErrorKind, ModInfo, OpenPack, PackId, ResolveInput, ScanPath, Strategy,
    discover, open_pack, resolve,
};
use kit_settings::{KnownPack, MigrationContext, MigrationInput, ModSettings};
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

/// One opened pack and the folder it was read from.
#[derive(Debug)]
pub struct Found {
    /// The pack.
    pub pack: OpenPack<PsivExt>,
    /// Its folder.
    pub dir: PathBuf,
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
    /// The kit's own error, for the resolver.
    cause: kit_pack::KitPackError,
}

/// The packs a `settings.json` migration may consult, and why the scan
/// behind them may be missing some. A migration on an incomplete scan keeps
/// the old file as it is ([`kit_settings::LockReason::IncompleteContext`]),
/// so a pack the scan could not read never loses its saved place or flag.
#[derive(Debug, Clone, Default)]
pub struct MigrationScan {
    context: MigrationContext,
    gap: Option<String>,
}

impl MigrationScan {
    /// No scan: the game's own pack could not be read, for `reason`.
    #[must_use]
    pub fn unscanned(reason: impl Into<String>) -> Self {
        Self {
            context: MigrationContext::default(),
            gap: Some(reason.into()),
        }
    }

    /// Why the scan is incomplete, if it is.
    #[must_use]
    pub fn gap(&self) -> Option<&str> {
        self.gap.as_deref()
    }

    /// What [`kit_settings::Store::open`] takes.
    #[must_use]
    pub fn input(&self) -> MigrationInput<'_> {
        match &self.gap {
            Some(reason) => self.context.incomplete(reason.clone()),
            None => (&self.context).into(),
        }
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
    let pack = open_pack::<PsivExt>(Arc::new(DirectorySource::new(dir)), sources)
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
    /// Parsed files, for locating errors.
    pub sources: SourceMap,
    root: Found,
    mods: Vec<Found>,
    unreadable: Vec<Unreadable>,
    selection: Selection,
}

impl ModCatalog {
    /// Opens the root at `root_dir` and scans `selection`.
    ///
    /// # Errors
    ///
    /// The root's `mod.json` is missing or invalid.
    pub fn scan(root_dir: &Path, selection: &Selection) -> Result<Self, ModError> {
        let mut sources = SourceMap::new();
        let pack = open_root(root_dir, &mut sources)?;
        let root = Found {
            pack,
            dir: root_dir.to_path_buf(),
        };
        let places: Vec<ScanPath> = match selection {
            Selection::Folder(dir) => vec![ScanPath::Folder(dir.clone())],
            Selection::Paths(paths) => paths.iter().cloned().map(ScanPath::Pack).collect(),
        };
        let entries = discover::<PsivExt>(&places, &[], &mut sources);
        let named = matches!(selection, Selection::Paths(_));
        let mut mods = Vec::new();
        let mut unreadable = Vec::new();
        for entry in entries {
            match entry {
                DiscoveryEntry::Pack(pack) => {
                    let dir = PathBuf::from(pack.source.label());
                    mods.push(Found { pack, dir });
                }
                DiscoveryEntry::Invalid { label, id, error } => {
                    let owner = id.as_ref().map_or(label.as_str(), PackId::as_str);
                    let reported = if is_unreadable(id.as_ref(), &error) {
                        ModError::new(
                            owner,
                            super::MOD_MANIFEST_FILE,
                            format!("could not be read and was skipped: {error}"),
                        )
                    } else {
                        ModError::from_kit(&error, owner, &sources)
                    };
                    unreadable.push(Unreadable {
                        source: label.clone(),
                        id: id.clone(),
                        error: reported,
                        cause: error,
                    });
                }
                // A folder in `mods/` that is no pack is not a candidate;
                // a path the player named must be one.
                DiscoveryEntry::Ignored { label, .. } if named => {
                    let cause = kit_pack::KitPackError::from(KitPackErrorKind::MissingManifest);
                    unreadable.push(Unreadable {
                        source: label.clone(),
                        id: None,
                        error: ModError::new(
                            &label,
                            super::MOD_MANIFEST_FILE,
                            "not a pack: no `mod.json` here",
                        ),
                        cause,
                    });
                }
                DiscoveryEntry::Ignored { .. } => {}
            }
        }
        Ok(Self {
            sources,
            root,
            mods,
            unreadable,
            selection: selection.clone(),
        })
    }

    /// The root's descriptor.
    #[must_use]
    pub fn root(&self) -> &PsivManifest {
        &self.root.pack.manifest
    }

    /// Launch without overlays, retaining the installed root's save profile.
    #[must_use]
    pub fn unmodified(&self) -> super::PackOverlay {
        super::PackOverlay::root_only(&self.root)
    }

    /// Every mod that opened, in discovery order.
    pub fn mods(&self) -> impl Iterator<Item = &Found> {
        self.mods.iter()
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
        let known = |f: &Found| KnownPack {
            id: f.pack.manifest.id.clone(),
            kind: f.pack.manifest.kind,
            path: f.dir.clone(),
            enabled_by_default: f.pack.manifest.kind != kit_pack::PackKind::TotalConversion,
        };
        MigrationScan {
            context: MigrationContext {
                packs: std::iter::once(&self.root)
                    .chain(&self.mods)
                    .map(known)
                    .collect(),
            },
            gap: self
                .unreadable
                .iter()
                .find(|u| is_unreadable(u.id.as_ref(), &u.cause))
                .map(|u| format!("`{}` could not be read", u.source)),
        }
    }

    /// The load order for the player's `entries` (or, for an explicit
    /// list, that list in order, all enabled).
    #[must_use]
    pub fn plan(&self, mods: &ModSettings) -> ResolvedPlan {
        let explicit: Vec<kit_pack::ModEntry>;
        let entries = match &self.selection {
            Selection::Folder(_) => mods.entries.as_slice(),
            Selection::Paths(_) => {
                explicit = self
                    .mods
                    .iter()
                    .map(|f| kit_pack::ModEntry {
                        id: f.pack.manifest.id.clone(),
                        enabled: true,
                    })
                    .collect();
                explicit.as_slice()
            }
        };
        let installed = self.root();
        let mut roots = vec![ModInfo::of(&self.root.pack)];
        roots.extend(
            SHIPPED_ROOTS
                .iter()
                .filter(|r| r.id != installed.id)
                .cloned(),
        );
        let mut candidates: Vec<Candidate> = self
            .mods
            .iter()
            .map(|f| Candidate::Valid(ModInfo::of(&f.pack)))
            .collect();
        candidates.extend(self.unreadable.iter().map(|u| Candidate::Invalid {
            source: u.source.clone(),
            id: u.id.clone(),
            error: u.cause.clone(),
        }));
        resolve(
            &ResolveInput {
                roots: &roots,
                default_root: Some(&self.root.pack.manifest.id),
                candidates: &candidates,
                entries,
            },
            Strategy::MinimalDisplacement,
        )
    }

    /// The packs `plan` loads, root first, with their folders.
    ///
    /// # Errors
    ///
    /// The plan is not ready (a broken order, conflicts, missing
    /// requirements or errors); the error names the first problem.
    pub fn activate(self, plan: &ResolvedPlan) -> Result<(Vec<Found>, SourceMap), ModError> {
        if let Some(problem) = plan_problem(plan) {
            return Err(problem);
        }
        let mut all: Vec<Option<Found>> = std::iter::once(self.root)
            .chain(self.mods)
            .map(Some)
            .collect();
        let mut out = Vec::new();
        for id in &plan.load_order {
            let slot = all
                .iter_mut()
                .find(|f| f.as_ref().is_some_and(|f| &f.pack.manifest.id == id));
            if let Some(found) = slot.and_then(Option::take) {
                out.push(found);
            }
        }
        Ok((out, self.sources))
    }
}

/// Whether a candidate could not be read at all: no id, and an I/O error
/// stopped the read (an unreadable mods folder, pack folder or `mod.json`,
/// or a link whose target is gone: a pack in the mods folder, the mods
/// folder itself, or a folder on its path). A mods folder that does not
/// exist is empty, not unreadable. A malformed
/// `mod.json`, or a `mod.json` that is a symlink, dangling or not, is an
/// invalid pack, not an unreadable one.
fn is_unreadable(id: Option<&PackId>, error: &kit_pack::KitPackError) -> bool {
    id.is_none()
        && matches!(
            &*error.kind,
            KitPackErrorKind::Source(source) if matches!(source.kind, SourceErrorKind::Io(_))
        )
}

/// Whether `plan` was resolved without some pack it could not read, whose
/// saved entry the resolver therefore could not recognise.
#[must_use]
pub fn has_unreadable_packs(plan: &ResolvedPlan) -> bool {
    first_unreadable(plan).is_some()
}

fn first_unreadable(plan: &ResolvedPlan) -> Option<&kit_pack::resolver::InvalidPack> {
    plan.invalid
        .iter()
        .find(|pack| is_unreadable(pack.id.as_ref(), &pack.error))
}

/// The entries a Mods screen starts from: the resolver's (new packs added,
/// stale ones dropped), or, while a pack cannot be read, the saved entries
/// exactly as they are, so no flag or place is lost.
#[must_use]
pub fn effective_entries(saved: &ModSettings, plan: &ResolvedPlan) -> ModSettings {
    if has_unreadable_packs(plan) {
        return saved.clone();
    }
    ModSettings {
        root: saved.root.clone(),
        entries: plan.entries.clone(),
    }
}

/// `draft` as the entries to write to `settings.json`.
///
/// # Errors
///
/// A pack could not be read: its entry is unknown, so saving would drop it.
pub fn entries_to_save(plan: &ResolvedPlan, draft: &ModSettings) -> Result<ModSettings, ModError> {
    if let Some(pack) = first_unreadable(plan) {
        return Err(ModError::new(
            pack.source.clone(),
            super::MOD_MANIFEST_FILE,
            format!(
                "could not be read, so the mod list stays as saved until it can be: {}",
                pack.error
            ),
        ));
    }
    Ok(draft.clone())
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
    let (packs, sources) = catalog.activate(&plan)?;
    super::PackOverlay::load_validated(packs, sources)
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
        MissingProblem::Disabled => "is installed but not enabled".to_owned(),
        MissingProblem::Incompatible { found } => format!("is installed at version {found}"),
        MissingProblem::RootCannotRequire => "a root pack cannot require".to_owned(),
        MissingProblem::Invalid => "only a pack whose mod.json failed claims".to_owned(),
        _ => "is unavailable".to_owned(),
    }
}
