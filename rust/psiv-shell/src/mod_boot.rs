//! Which packs a run loads, and the overlay it boots.
//!
//! The source is `PSIV_MODS`, the session bypass, or the install's mods
//! folder ([`ModSourceMode`]). The folder is always scanned: its packs are
//! what a `settings.json` migration consults ([`ModCatalog::migration_scan`]),
//! even when this run loads none of them. The kit resolves the player's
//! saved entries against what was found ([`ModCatalog::plan`]); a plan that
//! cannot load names its first problem ([`plan_problem`]) and, where the
//! player can fix it from the error screen, the entries that would.
//!
//! A pack the game cannot read at all (a root `mod.json` missing or broken,
//! or a pack an older release built) is not a mod problem: every source
//! falls back to the unmodified pack so `StartupPack` and `PackSetup`
//! explain it.

use std::path::Path;

use kit_pack::resolver::{ResolvedPlan, RowState};
use kit_pack::{PackId, PackKind};
use psiv_data::mods::{
    MigrationScan, ModCatalog, ModError, Selection, effective_entries, entries_to_save,
    plan_problem,
};
use psiv_data::{ModSettings, PackOverlay, ValidatedPack};

use crate::install::{Install, ModSourceMode, StartupPack};

/// A run that boots: its source, the composed overlay, and what validation
/// already loaded.
#[derive(Debug)]
pub struct ModBoot {
    pub source: ModSourceMode,
    pub overlay: PackOverlay,
    pub validated: Option<ValidatedPack>,
    /// Packs in the mods folder whose `mod.json` failed: never loaded,
    /// never blocking the others.
    pub skipped: Vec<ModError>,
}

/// A run whose mods cannot load, with the fixes the error screen offers.
#[derive(Debug)]
pub struct ModBootFailure {
    pub source: ModSourceMode,
    pub error: ModError,
    /// The resolver's one-click order, when the order alone is the problem.
    pub suggestion: Option<ModSettings>,
    /// The mod the error names and the entries with it switched off, when
    /// it is an enabled mod of the folder.
    pub disable: Option<(PackId, ModSettings)>,
}

/// Every pack the install's mods folder holds, over the root at `base_pack`.
///
/// # Errors
///
/// The root's `mod.json` is missing or invalid (the pack is absent, or an
/// older release built it).
pub fn folder_catalog(install: &Install, base_pack: &Path) -> Result<ModCatalog, ModError> {
    ModCatalog::scan(base_pack, &Selection::Folder(install.mods_dir()))
}

/// What a `settings.json` migration may consult: the folder's packs, or,
/// when the game's own pack cannot be read, no scan at all, so an older
/// file waits for one rather than migrating blind.
pub fn migration_scan(folder: &Result<ModCatalog, ModError>) -> MigrationScan {
    match folder {
        Ok(catalog) => catalog.migration_scan(),
        Err(error) => {
            MigrationScan::unscanned(format!("the game's pack could not be read: {error}"))
        }
    }
}

/// Boots `source` over `base_pack` with the player's `saved` entries;
/// `folder` is [`folder_catalog`]'s scan, reused for the folder source.
///
/// # Errors
///
/// The mods cannot load; the failure names the first problem and the fixes
/// the error screen may offer.
pub fn boot(
    source: ModSourceMode,
    folder: Result<ModCatalog, ModError>,
    base_pack: &Path,
    saved: &ModSettings,
) -> Result<ModBoot, Box<ModBootFailure>> {
    let catalog = match &source {
        ModSourceMode::Unconfigured
        | ModSourceMode::DisabledByEnv { .. }
        | ModSourceMode::IgnoredForSession { .. }
        | ModSourceMode::Directory { .. } => folder,
        ModSourceMode::ExplicitPaths { paths } => {
            ModCatalog::scan(base_pack, &Selection::Paths(paths.clone()))
        }
    };
    let Ok(catalog) = catalog else {
        // The root itself: `StartupPack` reports it and `PackSetup` rebuilds.
        return Ok(unmodified(source, PackOverlay::base(base_pack)));
    };
    let root = catalog.unmodified();
    let fail = |source, error, plan: Option<&ResolvedPlan>| {
        if StartupPack::load(&root, None).is_err() {
            return Ok(unmodified(source, root.clone()));
        }
        Err(Box::new(failure(source, error, plan, saved)))
    };
    if matches!(
        source,
        ModSourceMode::Unconfigured
            | ModSourceMode::DisabledByEnv { .. }
            | ModSourceMode::IgnoredForSession { .. }
    ) {
        // An installed total-conversion root may ship its own `scenes/` or
        // `rules/`, and any standalone root shipping `rules/` must also go
        // through catalog/rule validation so `Base` roots declaring executable
        // rules fail closed and `Sandbox` roots compile their rules cleanly.
        if catalog.root().kind == PackKind::TotalConversion
            || std::fs::symlink_metadata(base_pack.join("rules")).is_ok()
        {
            let root_only_cat = match ModCatalog::scan(base_pack, &Selection::Paths(Vec::new())) {
                Ok(cat) => cat,
                Err(error) => return fail(source, error, None),
            };
            let tc_plan = root_only_cat.plan(&ModSettings::default());
            if let Some(problem) = plan_problem(&tc_plan) {
                return fail(source, problem, Some(&tc_plan));
            }
            let (overlay, validated) = match root_only_cat.load_validated(&tc_plan) {
                Ok(loaded) => loaded,
                Err(error) => return fail(source, error, Some(&tc_plan)),
            };
            if validated.command_ui_art.is_none() && StartupPack::load(&root, None).is_err() {
                return Ok(unmodified(source, root));
            }
            if let Err(error) = compile_scenes(&overlay, &validated) {
                return fail(source, error, Some(&tc_plan));
            }
            return Ok(ModBoot {
                source,
                overlay,
                validated: Some(validated),
                skipped: Vec::new(),
            });
        }
        return Ok(unmodified(source, root));
    }
    if matches!(source, ModSourceMode::ExplicitPaths { .. })
        && let Some(bad) = catalog.unreadable().first()
    {
        let error = bad.error.clone();
        return fail(source, error, None);
    }
    let plan = catalog.plan(saved);
    if let Some(problem) = plan_problem(&plan) {
        return fail(source, problem, Some(&plan));
    }
    let skipped = catalog
        .unreadable()
        .iter()
        .map(|u| u.error.clone())
        .collect();
    let loaded = catalog.load_validated(&plan);
    let (overlay, validated) = match loaded {
        Ok(loaded) => loaded,
        Err(error) => return fail(source, error, Some(&plan)),
    };
    if validated.command_ui_art.is_none() && StartupPack::load(&root, None).is_err() {
        return Ok(unmodified(source, root));
    }
    if let Err(error) = compile_scenes(&overlay, &validated) {
        return fail(source, error, Some(&plan));
    }
    Ok(ModBoot {
        source,
        overlay,
        validated: Some(validated),
        skipped,
    })
}

/// The unmodified pack, read directly.
fn unmodified(source: ModSourceMode, overlay: PackOverlay) -> ModBoot {
    ModBoot {
        source,
        overlay,
        validated: None,
        skipped: Vec::new(),
    }
}

/// Compiles every mod scene against the composed data and validates the mod
/// runtime rules (`kit-expr` / `kit-runtime` / `kit-script`), as the session will.
fn compile_scenes(overlay: &PackOverlay, validated: &ValidatedPack) -> Result<(), ModError> {
    if !overlay.compiled_rules().is_empty()
        && let Err(err) =
            psiv_runtime::PsivModRuntime::from_compiled_rules(overlay.compiled_rules())
    {
        let mod_id = overlay
            .active_packs()
            .last()
            .or_else(|| overlay.root())
            .map_or("mods", |p| p.id.as_str());
        return Err(ModError::new(mod_id, "rules", err));
    }
    for (&event_id, program) in overlay.mod_scenes() {
        if let Err(err) = psiv_runtime::compile_data_scene(program, &validated.game_data) {
            let (mod_id, file) = overlay
                .mod_scene_source(event_id)
                .unwrap_or(("unknown", "scenes"));
            return Err(ModError::new(
                mod_id,
                file,
                format!("scene 0x{event_id:04X} ({}): {err}", program.name),
            ));
        }
    }
    Ok(())
}

fn failure(
    source: ModSourceMode,
    error: ModError,
    plan: Option<&ResolvedPlan>,
    saved: &ModSettings,
) -> ModBootFailure {
    // Only the folder's entries are the player's to change, and only while
    // every pack can be read (otherwise saving would drop an entry).
    let fixable = plan.filter(|plan| {
        matches!(source, ModSourceMode::Directory { .. })
            && entries_to_save(plan, &effective_entries(saved, plan)).is_ok()
    });
    let suggestion = fixable.and_then(|plan| {
        plan.suggestion.as_ref().map(|s| ModSettings {
            root: saved.root.clone(),
            entries: s.entries.clone(),
        })
    });
    let disable = fixable.and_then(|plan| disable_entries(plan, saved, &error.mod_id));
    ModBootFailure {
        source,
        error,
        suggestion,
        disable,
    }
}

/// The entries with `mod_id` switched off, when it names an enabled mod
/// row of `plan` (never the game's own root, nor an unnamed problem).
pub fn disable_entries(
    plan: &ResolvedPlan,
    saved: &ModSettings,
    mod_id: &str,
) -> Option<(PackId, ModSettings)> {
    let id = PackId::new(mod_id).ok()?;
    let is_mod = plan.rows.iter().any(|row| {
        row.id.as_ref() == Some(&id)
            && row.enabled
            && row.kind.is_some_and(|k| {
                !matches!(k, kit_pack::PackKind::Base | kit_pack::PackKind::Sandbox)
            })
            && !matches!(
                row.state,
                RowState::Duplicate | RowState::Misplaced | RowState::Invalid
            )
    });
    if !is_mod {
        return None;
    }
    let mut entries = effective_entries(saved, plan);
    match entries.entries.iter_mut().find(|e| e.id == id) {
        Some(entry) => entry.enabled = false,
        None => entries.entries.push(kit_pack::ModEntry {
            id: id.clone(),
            enabled: false,
        }),
    }
    Some((id, entries))
}

#[cfg(test)]
#[path = "mod_boot_tests.rs"]
mod tests;
