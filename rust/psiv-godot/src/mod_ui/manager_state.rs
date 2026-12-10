//! Pure Mod Manager draft-order, advisory, auto-sort, save-profile, and
//! pre-validation helpers extracted from `mod_ui` so every UI file stays well
//! under the repository's 1,000-line limit.

use std::path::Path;

use kit_pack::{
    ModAdvisory, ModAdvisoryKind, ModError, auto_sort_mod_order,
    discover_enabled_mods_with_overrides, inspect_mods_dir, load_mod, mod_save_profile_slug,
    validate_mod_dependencies,
};
use psiv_data::mods::{DiscoveredMod, ModInventoryEntry, ModManifest};
use psiv_data::{ModUserSettings, PackOverlay, PlayerSettings};

use crate::install::{IgnoredModSource, ModSourceMode};

/// Resolves a mod's effective enabled flag after applying `user_mods` overrides.
pub(crate) fn effective_mod_enabled(manifest: &ModManifest, user_mods: &ModUserSettings) -> bool {
    if user_mods.disabled.iter().any(|id| id == &manifest.id) {
        false
    } else if user_mods.enabled.iter().any(|id| id == &manifest.id) {
        true
    } else {
        manifest.enabled
    }
}

/// Sorts discovered valid mods by `user_mods.load_order` first, then `(order, id, root)`.
pub(crate) fn sort_discovered_for_draft(
    entries: &mut [DiscoveredMod],
    user_mods: &ModUserSettings,
) {
    entries.sort_by(|a, b| {
        let rank_a = user_mods
            .load_order
            .iter()
            .position(|id| id == &a.manifest.id);
        let rank_b = user_mods
            .load_order
            .iter()
            .position(|id| id == &b.manifest.id);
        match (rank_a, rank_b) {
            (Some(ia), Some(ib)) => ia.cmp(&ib),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => a
                .manifest
                .order
                .cmp(&b.manifest.order)
                .then_with(|| a.manifest.id.cmp(&b.manifest.id))
                .then_with(|| a.root.cmp(&b.root)),
        }
    });
}

/// Inspects `source` and materializes a draft-ordered [`ModInventoryEntry`]
/// list with each valid mod's `manifest.enabled` reflecting `user_mods`.
pub(crate) fn build_draft_inventory_entries(
    source: &ModSourceMode,
    user_mods: &ModUserSettings,
) -> Result<Vec<ModInventoryEntry>, ModError> {
    let sanitized = user_mods.sanitized();
    match source {
        ModSourceMode::Directory { mods_dir }
        | ModSourceMode::IgnoredForSession {
            underlying: IgnoredModSource::Directory { mods_dir },
        } => {
            let entries = inspect_mods_dir(mods_dir)?;
            let mut valid = Vec::new();
            let mut invalid = Vec::new();
            for entry in entries {
                match entry {
                    ModInventoryEntry::Valid(mut discovered) => {
                        discovered.manifest.enabled =
                            effective_mod_enabled(&discovered.manifest, &sanitized);
                        valid.push(discovered);
                    }
                    inv @ ModInventoryEntry::Invalid { .. } => invalid.push(inv),
                }
            }
            sort_discovered_for_draft(&mut valid, &sanitized);
            let mut out: Vec<ModInventoryEntry> =
                valid.into_iter().map(ModInventoryEntry::Valid).collect();
            out.extend(invalid);
            Ok(out)
        }
        ModSourceMode::ExplicitPaths { paths }
        | ModSourceMode::IgnoredForSession {
            underlying: IgnoredModSource::ExplicitPaths { paths },
        } => {
            let mut out = Vec::with_capacity(paths.len());
            for path in paths {
                match load_mod::<ModManifest>(path) {
                    Ok(mut discovered) => {
                        discovered.manifest.enabled = true;
                        out.push(ModInventoryEntry::Valid(discovered));
                    }
                    Err(error) => out.push(ModInventoryEntry::Invalid {
                        root: path.clone(),
                        error,
                    }),
                }
            }
            Ok(out)
        }
        ModSourceMode::DisabledByEnv { .. } => Ok(Vec::new()),
    }
}

/// Computes a dependency-respecting topological load order for `source` and
/// updates `user_mods.load_order` in memory.
pub(crate) fn auto_sort_draft_settings(
    source: &ModSourceMode,
    user_mods: &mut ModUserSettings,
) -> Result<Vec<String>, String> {
    let entries = build_draft_inventory_entries(source, user_mods).map_err(|e| e.to_string())?;
    let sorted = auto_sort_mod_order(&entries)?;
    user_mods.load_order = sorted.clone();
    Ok(sorted)
}

/// Short tag prefix for one advisory rendered inside a mod row card.
pub(crate) const fn format_advisory_badge(kind: ModAdvisoryKind) -> &'static str {
    match kind {
        ModAdvisoryKind::MissingDependency => "[MISSING DEP]",
        ModAdvisoryKind::OutOfOrderDependency => "[ORDER]",
        ModAdvisoryKind::FileOverwrite => "[OVERWRITE]",
        ModAdvisoryKind::DuplicateId => "[DUPLICATE ID]",
        ModAdvisoryKind::LoadError => "[ERROR]",
    }
}

/// Concise summary line aggregating live blocking errors and file overwrite warnings.
pub(crate) fn format_advisory_summary(advisories: &[ModAdvisory]) -> Option<String> {
    if advisories.is_empty() {
        return None;
    }
    let blocking = advisories.iter().filter(|a| a.kind.is_blocking()).count();
    let overwrites = advisories
        .iter()
        .filter(|a| a.kind == ModAdvisoryKind::FileOverwrite)
        .count();
    let summary = match (blocking, overwrites) {
        (b, o) if b > 0 && o > 0 => format!(
            "{b} blocking issue(s), {o} file overwrite warning(s) — fix or Auto-Sort before applying"
        ),
        (b, _) if b > 0 => {
            format!("{b} blocking issue(s) — fix or Auto-Sort before applying")
        }
        (_, o) => {
            format!("{o} file overwrite warning(s) — later mod in load order wins")
        }
    };
    Some(summary)
}

/// Formats the active (and pending-reload, if changed) save profile slug and path.
pub(crate) fn format_save_profile_label(
    active_mods: &[ModManifest],
    draft_enabled_mods: &[ModManifest],
    save_dir: Option<&Path>,
) -> String {
    let active_slug = mod_save_profile_slug(active_mods).unwrap_or_else(|| "vanilla".to_owned());
    let draft_slug =
        mod_save_profile_slug(draft_enabled_mods).unwrap_or_else(|| "vanilla".to_owned());
    let mut out = match save_dir {
        Some(path) => format!("Save Profile: {active_slug}  ({})", path.display()),
        None => format!("Save Profile: {active_slug}"),
    };
    if draft_slug != active_slug {
        out.push_str(&format!("  ->  {draft_slug} (on reload)"));
    }
    out
}

/// Pre-validates `draft` in memory against `base_pack` using full
/// [`PackOverlay::load_validated`] and data-scene compilation before touching
/// `settings.json` or replacing the active session.
pub(crate) fn prevalidate_mod_draft(
    base_pack: &Path,
    source: &ModSourceMode,
    draft: &ModUserSettings,
) -> Result<Vec<DiscoveredMod>, ModError> {
    let sanitized = draft.sanitized();
    let mods = match source {
        ModSourceMode::Directory { mods_dir }
        | ModSourceMode::IgnoredForSession {
            underlying: IgnoredModSource::Directory { mods_dir },
        } => discover_enabled_mods_with_overrides(mods_dir, &sanitized.load_order_overrides())?,
        ModSourceMode::ExplicitPaths { paths }
        | ModSourceMode::IgnoredForSession {
            underlying: IgnoredModSource::ExplicitPaths { paths },
        } => {
            let mut loaded = Vec::with_capacity(paths.len());
            for dir in paths {
                loaded.push(load_mod(dir)?);
            }
            validate_mod_dependencies(&loaded)?;
            loaded
        }
        ModSourceMode::DisabledByEnv { .. } => Vec::new(),
    };
    if mods.is_empty() {
        return Ok(mods);
    }
    let (overlay, validated) = PackOverlay::load_validated(base_pack, &mods)?;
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
    Ok(mods)
}

/// Pre-validates `draft` in memory and persists it to `settings_path` ONLY if
/// validation passes.
///
/// Returns `Ok(true)` when persisted to `settings_path`, `Ok(false)` when no
/// writable `settings.json` path is active, and `Err` (leaving disk untouched)
/// if validation or saving fails.
pub(crate) fn prevalidate_and_persist_draft(
    base_pack: &Path,
    source: &ModSourceMode,
    draft: &ModUserSettings,
    settings_path: Option<&Path>,
) -> Result<bool, String> {
    prevalidate_mod_draft(base_pack, source, draft).map_err(|err| err.to_string())?;
    let Some(path) = settings_path else {
        return Ok(false);
    };
    let mut settings = PlayerSettings::load_or_default(path).unwrap_or_default();
    settings.mods = draft.sanitized();
    settings.save_to_path(path).map_err(|err| err.to_string())?;
    Ok(true)
}
