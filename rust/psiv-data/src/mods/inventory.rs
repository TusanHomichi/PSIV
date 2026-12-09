//! Mod directory inventory inspection and `mod.json` enable/disable toggling (#785).
//!
//! Shares candidate directory scanning and manifest reading with [`super::discover_mods`]
//! so runtime discovery and in-game UI always agree on which folders exist under `mods/`.

use crate::mods::fs_util::{atomic_write_json, read_dir_entries};
use crate::mods::{
    DiscoveredMod, MOD_ASSETS_DIR, MOD_MANIFEST_FILE, MOD_PATCHES_DIR, MOD_SCENES_DIR, ModError,
    ModManifest, collect_relative_files, normalize_rel, reject_duplicate_mod_ids,
};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};
use std::fs;
use std::path::{Path, PathBuf};

/// One candidate mod directory discovered under `mods/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModInventoryEntry {
    /// A mod whose `mod.json` parsed and passed validation (enabled or disabled).
    Valid(DiscoveredMod),
    /// A folder carrying a `mod.json` that failed to read, parse, or validate.
    Invalid {
        /// Folder path under `mods/`.
        root: PathBuf,
        /// Structured reason the manifest could not be used.
        error: ModError,
    },
}

/// Lists direct subdirectories of `mods_dir` that contain a `mod.json`, ignoring
/// hidden (`.`-prefixed) and internal (`_`-prefixed) folders.
pub(crate) fn candidate_mod_dirs(mods_dir: &Path) -> Result<Vec<PathBuf>, ModError> {
    if !mods_dir.exists() {
        return Ok(Vec::new());
    }
    let owner = mods_dir.display().to_string();
    let mut dirs = Vec::new();
    for entry in read_dir_entries(mods_dir, &owner, ".", "mods directory")? {
        let name = entry.file_name();
        let name_lossy = name.to_string_lossy();
        if name_lossy.starts_with('.') || name_lossy.starts_with('_') {
            continue;
        }
        let path = entry.path();
        if !path.is_dir() || !path.join(MOD_MANIFEST_FILE).is_file() {
            continue;
        }
        dirs.push(path);
    }
    dirs.sort();
    Ok(dirs)
}

/// Modeled keys of [`ModManifest`], used when leniently parsing an invalid
/// `mod.json` strictly for disabling it during in-game error recovery.
const KNOWN_MANIFEST_KEYS: &[&str] = &[
    "format_version",
    "id",
    "name",
    "version",
    "author",
    "description",
    "pack_format_version",
    "order",
    "enabled",
    "dependencies",
    "replaces_base",
    "entry_map",
    "entry_spawn",
];

fn read_manifest_json(mod_dir: &Path) -> Result<serde_json::Value, ModError> {
    let manifest_path = mod_dir.join(MOD_MANIFEST_FILE);
    let text = fs::read_to_string(&manifest_path).map_err(|error| {
        ModError::new(
            mod_dir.display().to_string(),
            MOD_MANIFEST_FILE,
            format!("could not read manifest: {error}"),
        )
    })?;
    serde_json::from_str(&text).map_err(|error| {
        ModError::new(
            mod_dir.display().to_string(),
            MOD_MANIFEST_FILE,
            format!("invalid JSON: {error}"),
        )
    })
}

fn parse_manifest_lenient(
    mod_dir: &Path,
    raw: &serde_json::Value,
) -> Result<ModManifest, ModError> {
    let Some(obj) = raw.as_object() else {
        return Err(ModError::new(
            mod_dir.display().to_string(),
            MOD_MANIFEST_FILE,
            "manifest root must be a JSON object",
        ));
    };
    let filtered: serde_json::Map<String, serde_json::Value> = obj
        .iter()
        .filter(|(k, _)| KNOWN_MANIFEST_KEYS.contains(&k.as_str()))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    serde_json::from_value(serde_json::Value::Object(filtered)).map_err(|error| {
        ModError::new(
            mod_dir.display().to_string(),
            MOD_MANIFEST_FILE,
            format!("invalid JSON: {error}"),
        )
    })
}

/// Reads and strictly parses `<mod_dir>/mod.json` (enforcing
/// `#[serde(deny_unknown_fields)]`) without running version-compatibility
/// validation.
pub(crate) fn read_manifest_unchecked(mod_dir: &Path) -> Result<ModManifest, ModError> {
    let raw = read_manifest_json(mod_dir)?;
    serde_json::from_value(raw).map_err(|error| {
        ModError::new(
            mod_dir.display().to_string(),
            MOD_MANIFEST_FILE,
            format!("invalid JSON: {error}"),
        )
    })
}

/// Inspects every mod folder under `mods_dir` — enabled, disabled, and invalid —
/// without failing on the first broken mod.
///
/// Valid entries come first in deterministic `(order, id, root)` order, followed
/// by invalid entries sorted by `root`.
pub fn inspect_mods_dir(mods_dir: &Path) -> Result<Vec<ModInventoryEntry>, ModError> {
    let dirs = candidate_mod_dirs(mods_dir)?;
    let mut valid = Vec::new();
    let mut invalid = Vec::new();
    for path in dirs {
        match read_manifest_unchecked(&path) {
            Ok(manifest) => {
                let manifest_path = path.join(MOD_MANIFEST_FILE);
                match manifest.validate(&manifest_path) {
                    Ok(()) => valid.push(DiscoveredMod {
                        root: path,
                        manifest,
                    }),
                    Err(error) => {
                        invalid.push(ModInventoryEntry::Invalid { root: path, error });
                    }
                }
            }
            Err(error) => invalid.push(ModInventoryEntry::Invalid { root: path, error }),
        }
    }
    valid.sort_by(|a, b| {
        a.manifest
            .order
            .cmp(&b.manifest.order)
            .then_with(|| a.manifest.id.cmp(&b.manifest.id))
            .then_with(|| a.root.cmp(&b.root))
    });
    let mut out: Vec<ModInventoryEntry> = valid.into_iter().map(ModInventoryEntry::Valid).collect();
    out.extend(invalid);
    Ok(out)
}

/// Discovers enabled mod directories under `mods_dir`, sorted by `(order, id)`.
///
/// A mod folder whose `mod.json` parses as a JSON object with `"enabled": false`
/// is skipped before strict schema and compatibility checks, so disabling an
/// outdated or unknown-key mod unblocks startup cleanly.
pub(crate) fn discover_enabled_mods(mods_dir: &Path) -> Result<Vec<DiscoveredMod>, ModError> {
    discover_enabled_mods_with_settings(mods_dir, &crate::settings::ModUserSettings::default())
}

/// Discovers enabled mod directories under `mods_dir` applying user
/// `settings.mods` overrides (`enabled`, `disabled`, and `load_order`), and
/// validates duplicate IDs and declared mod dependencies.
pub fn discover_enabled_mods_with_settings(
    mods_dir: &Path,
    user_mods: &crate::settings::ModUserSettings,
) -> Result<Vec<DiscoveredMod>, ModError> {
    let sanitized = user_mods.sanitized();
    let disabled_ids: std::collections::BTreeSet<&str> =
        sanitized.disabled.iter().map(String::as_str).collect();
    let enabled_ids: std::collections::BTreeSet<&str> =
        sanitized.enabled.iter().map(String::as_str).collect();
    let order_pos: std::collections::BTreeMap<&str, usize> = sanitized
        .load_order
        .iter()
        .enumerate()
        .map(|(idx, id)| (id.as_str(), idx))
        .collect();

    let dirs = candidate_mod_dirs(mods_dir)?;
    let mut found = Vec::new();
    for path in dirs {
        let raw = read_manifest_json(&path)?;
        let raw_obj = raw.as_object();
        let raw_id = raw_obj
            .and_then(|obj| obj.get("id"))
            .and_then(serde_json::Value::as_str);
        if let Some(id) = raw_id {
            if disabled_ids.contains(id) {
                continue;
            }
            if !enabled_ids.contains(id)
                && raw_obj
                    .and_then(|obj| obj.get("enabled"))
                    .and_then(serde_json::Value::as_bool)
                    == Some(false)
            {
                continue;
            }
        } else if raw_obj
            .and_then(|obj| obj.get("enabled"))
            .and_then(serde_json::Value::as_bool)
            == Some(false)
        {
            continue;
        }

        let manifest: ModManifest = serde_json::from_value(raw).map_err(|error| {
            ModError::new(
                path.display().to_string(),
                MOD_MANIFEST_FILE,
                format!("invalid JSON: {error}"),
            )
        })?;
        let active = if disabled_ids.contains(manifest.id.as_str()) {
            false
        } else if enabled_ids.contains(manifest.id.as_str()) {
            true
        } else {
            manifest.enabled
        };
        if !active {
            continue;
        }
        manifest.validate(&path.join(MOD_MANIFEST_FILE))?;
        found.push(DiscoveredMod {
            root: path,
            manifest,
        });
    }

    found.sort_by(|a, b| {
        let pos_a = order_pos.get(a.manifest.id.as_str()).copied();
        let pos_b = order_pos.get(b.manifest.id.as_str()).copied();
        match (pos_a, pos_b) {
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
    validate_mod_dependencies(&found)?;
    Ok(found)
}

/// Verifies that `mods` has no duplicate mod IDs and that every mod's listed
/// `dependencies` exist earlier in load order.
pub fn validate_mod_dependencies(mods: &[DiscoveredMod]) -> Result<(), ModError> {
    reject_duplicate_mod_ids(mods)?;
    let positions: std::collections::BTreeMap<&str, usize> = mods
        .iter()
        .enumerate()
        .map(|(idx, m)| (m.manifest.id.as_str(), idx))
        .collect();
    for (idx, m) in mods.iter().enumerate() {
        for dep in &m.manifest.dependencies {
            match positions.get(dep.as_str()).copied() {
                None => {
                    return Err(ModError::new(
                        &m.manifest.id,
                        MOD_MANIFEST_FILE,
                        format!(
                            "missing required dependency `{dep}` (must be installed and enabled)"
                        ),
                    ));
                }
                Some(dep_idx) if dep_idx >= idx => {
                    return Err(ModError::new(
                        &m.manifest.id,
                        MOD_MANIFEST_FILE,
                        format!(
                            "dependency `{dep}` must load before `{}` in mod load order",
                            m.manifest.id
                        ),
                    ));
                }
                Some(_) => {}
            }
        }
    }
    Ok(())
}

/// Updates `"enabled"` in `<mod_dir>/mod.json` atomically.
///
/// Enabling (`enabled == true`) strictly parses and validates the manifest
/// (rejecting unknown keys, incompatible versions, and duplicate enabled IDs)
/// so an incompatible or malformed mod cannot be turned on. Disabling
/// (`enabled == false`) allows turning off any parseable `mod.json` (including
/// one targeting an older `pack_format_version` or carrying unknown keys) while
/// preserving its existing fields so players can recover in-game without losing
/// metadata.
pub fn set_mod_enabled(mod_dir: &Path, enabled: bool) -> Result<ModManifest, ModError> {
    let manifest_path = mod_dir.join(MOD_MANIFEST_FILE);
    let mut raw = read_manifest_json(mod_dir)?;
    let mut manifest = if enabled {
        let strict: ModManifest = serde_json::from_value(raw.clone()).map_err(|error| {
            ModError::new(
                mod_dir.display().to_string(),
                MOD_MANIFEST_FILE,
                format!("invalid JSON: {error}"),
            )
        })?;
        strict.validate(&manifest_path)?;
        if let Some(parent) = mod_dir.parent() {
            reject_enabled_id_collision(parent, mod_dir, &strict.id)?;
        }
        strict
    } else {
        parse_manifest_lenient(mod_dir, &raw)?
    };
    manifest.enabled = enabled;
    let owner = if manifest.id.is_empty() {
        mod_dir.display().to_string()
    } else {
        manifest.id.clone()
    };
    let Some(obj) = raw.as_object_mut() else {
        return Err(ModError::new(
            &owner,
            MOD_MANIFEST_FILE,
            "manifest root must be a JSON object",
        ));
    };
    obj.insert("enabled".to_owned(), serde_json::Value::Bool(enabled));
    atomic_write_json(mod_dir, MOD_MANIFEST_FILE, &raw, &owner)?;
    Ok(manifest)
}

/// Rejects enabling `target_dir` when a sibling folder under `mods_dir` already
/// carries an enabled manifest with the same `id`.
fn reject_enabled_id_collision(
    mods_dir: &Path,
    target_dir: &Path,
    id: &str,
) -> Result<(), ModError> {
    let target_key = target_dir
        .canonicalize()
        .unwrap_or_else(|_| target_dir.to_path_buf());
    for dir in candidate_mod_dirs(mods_dir)? {
        let dir_key = dir.canonicalize().unwrap_or_else(|_| dir.clone());
        if dir_key == target_key {
            continue;
        }
        let Ok(other) = read_manifest_unchecked(&dir) else {
            continue;
        };
        if other.enabled && other.id == id {
            return Err(ModError::new(
                id,
                MOD_MANIFEST_FILE,
                format!(
                    "cannot enable `{id}`: another enabled mod with the same id already exists at {}",
                    dir.display()
                ),
            ));
        }
    }
    Ok(())
}

/// Finds the unique enabled, parseable mod folder under `mods_dir` identified by
/// `mod_id` (either by manifest `id` or by exact folder path).
///
/// Returns `None` when no matching enabled folder exists, when `mod.json` is
/// unparseable JSON, or when multiple enabled folders share the same `id` (to
/// avoid guessing which duplicate copy to disable).
#[must_use]
pub fn find_mod_dir_by_id(mods_dir: &Path, mod_id: &str) -> Option<PathBuf> {
    find_mod_dir_by_id_with_settings(
        mods_dir,
        mod_id,
        &crate::settings::ModUserSettings::default(),
    )
}

/// Like [`find_mod_dir_by_id`], honoring user `settings.mods` enable/disable
/// overrides so a mod with `"enabled": false` in `mod.json` that was enabled
/// via `settings.json` can still be located for error recovery.
#[must_use]
pub fn find_mod_dir_by_id_with_settings(
    mods_dir: &Path,
    mod_id: &str,
    user_mods: &crate::settings::ModUserSettings,
) -> Option<PathBuf> {
    let sanitized = user_mods.sanitized();
    let disabled_ids: std::collections::BTreeSet<&str> =
        sanitized.disabled.iter().map(String::as_str).collect();
    let enabled_ids: std::collections::BTreeSet<&str> =
        sanitized.enabled.iter().map(String::as_str).collect();

    let dirs = candidate_mod_dirs(mods_dir).ok()?;
    let target_path = Path::new(mod_id);
    let mut matches = Vec::new();
    for dir in dirs {
        let Ok(raw) = read_manifest_json(&dir) else {
            continue;
        };
        let Ok(manifest) = parse_manifest_lenient(&dir, &raw) else {
            continue;
        };
        let effective_enabled = if disabled_ids.contains(manifest.id.as_str()) {
            false
        } else if enabled_ids.contains(manifest.id.as_str()) {
            true
        } else {
            manifest.enabled
        };
        if !effective_enabled {
            continue;
        }
        if manifest.id == mod_id || dir == target_path || dir.join(MOD_MANIFEST_FILE) == target_path
        {
            matches.push(dir);
        }
    }
    if matches.len() == 1 {
        matches.into_iter().next()
    } else {
        None
    }
}

/// Classification of a live mod-manager advisory computed before applying a load order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ModAdvisoryKind {
    /// An enabled mod declares a dependency that is missing or currently disabled.
    MissingDependency,
    /// An enabled mod declares a dependency that currently loads after it.
    OutOfOrderDependency,
    /// Two or more enabled mods touch the same patch, asset, or scene relative path.
    FileOverwrite,
    /// Two or more enabled mods share the same manifest `id`.
    DuplicateId,
    /// A mod folder failed manifest parsing/validation or content inspection.
    LoadError,
}

impl ModAdvisoryKind {
    /// Returns `true` for blocking issues that will fail overlay validation.
    #[must_use]
    pub const fn is_blocking(self) -> bool {
        !matches!(self, Self::FileOverwrite)
    }
}

/// Actionable load-order or content-overlap advisory surfaced before applying mod changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModAdvisory {
    /// Advisory category.
    pub kind: ModAdvisoryKind,
    /// Affected mod ID (or folder identifier for invalid manifests).
    pub mod_id: String,
    /// Concise detail naming the dependency, overlapping path, or error.
    pub detail: String,
}

/// Previews blocking dependency/duplicate/load errors and non-blocking file
/// overwrite warnings for a candidate mod list in draft load order.
///
/// Each [`ModInventoryEntry::Valid`] entry's `manifest.enabled` controls
/// whether it is treated as enabled in the draft preview.
#[must_use]
pub fn preview_mod_advisories(entries: &[ModInventoryEntry]) -> Vec<ModAdvisory> {
    let mut advisories = Vec::new();
    let mut enabled: Vec<&DiscoveredMod> = Vec::new();
    let mut disabled_ids: BTreeSet<&str> = BTreeSet::new();

    for entry in entries {
        match entry {
            ModInventoryEntry::Valid(discovered) => {
                if discovered.manifest.enabled {
                    enabled.push(discovered);
                } else {
                    disabled_ids.insert(discovered.manifest.id.as_str());
                }
            }
            ModInventoryEntry::Invalid { error, .. } => {
                advisories.push(ModAdvisory {
                    kind: ModAdvisoryKind::LoadError,
                    mod_id: error.mod_id.clone(),
                    detail: format!("{}: {}", error.file, error.detail),
                });
            }
        }
    }

    let mut first_pos: BTreeMap<&str, usize> = BTreeMap::new();
    let mut first_root: BTreeMap<&str, &Path> = BTreeMap::new();
    for (idx, discovered) in enabled.iter().enumerate() {
        let id = discovered.manifest.id.as_str();
        if let Some(prev_root) = first_root.get(id) {
            advisories.push(ModAdvisory {
                kind: ModAdvisoryKind::DuplicateId,
                mod_id: id.to_owned(),
                detail: format!(
                    "duplicate enabled mod id `{id}` (also in `{}`)",
                    prev_root.display()
                ),
            });
        } else {
            first_pos.insert(id, idx);
            first_root.insert(id, discovered.root.as_path());
        }
    }

    for (idx, discovered) in enabled.iter().enumerate() {
        let id = &discovered.manifest.id;
        for dep in &discovered.manifest.dependencies {
            match first_pos.get(dep.as_str()).copied() {
                None => {
                    let detail = if disabled_ids.contains(dep.as_str()) {
                        format!("requires `{dep}` (currently disabled)")
                    } else {
                        format!("missing required dependency `{dep}`")
                    };
                    advisories.push(ModAdvisory {
                        kind: ModAdvisoryKind::MissingDependency,
                        mod_id: id.clone(),
                        detail,
                    });
                }
                Some(dep_idx) if dep_idx >= idx => {
                    advisories.push(ModAdvisory {
                        kind: ModAdvisoryKind::OutOfOrderDependency,
                        mod_id: id.clone(),
                        detail: format!("dependency `{dep}` must load before `{id}`"),
                    });
                }
                Some(_) => {}
            }
        }
    }

    let mut file_owners: BTreeMap<String, String> = BTreeMap::new();
    for discovered in &enabled {
        let mod_id = &discovered.manifest.id;
        for subdir in [MOD_PATCHES_DIR, MOD_ASSETS_DIR, MOD_SCENES_DIR] {
            let root = discovered.root.join(subdir);
            if !root.is_dir() {
                continue;
            }
            match collect_relative_files(&root, mod_id, subdir) {
                Ok(files) => {
                    for rel in files {
                        match normalize_rel(&rel, mod_id, subdir) {
                            Ok(norm) => {
                                let key = format!("{subdir}/{norm}");
                                if let Some(prev_mod) =
                                    file_owners.insert(key.clone(), mod_id.clone())
                                    && prev_mod != *mod_id
                                {
                                    advisories.push(ModAdvisory {
                                        kind: ModAdvisoryKind::FileOverwrite,
                                        mod_id: mod_id.clone(),
                                        detail: format!("overwrites `{key}` from `{prev_mod}`"),
                                    });
                                }
                            }
                            Err(err) => {
                                advisories.push(ModAdvisory {
                                    kind: ModAdvisoryKind::LoadError,
                                    mod_id: mod_id.clone(),
                                    detail: format!("{}: {}", err.file, err.detail),
                                });
                            }
                        }
                    }
                }
                Err(err) => {
                    advisories.push(ModAdvisory {
                        kind: ModAdvisoryKind::LoadError,
                        mod_id: mod_id.clone(),
                        detail: format!("{}: {}", err.file, err.detail),
                    });
                }
            }
        }
    }

    advisories
}

/// Computes a stable topological load order for valid entries in `entries` so
/// every declared dependency loads before its dependents while preserving the
/// existing relative order among unrelated mods.
///
/// # Errors
///
/// Returns a descriptive error naming involved mod IDs if duplicate valid IDs
/// or cyclic dependencies prevent topological sorting.
pub fn auto_sort_mod_order(entries: &[ModInventoryEntry]) -> Result<Vec<String>, String> {
    let mut valid: Vec<&DiscoveredMod> = Vec::new();
    let mut id_to_idx: BTreeMap<&str, usize> = BTreeMap::new();
    for entry in entries {
        if let ModInventoryEntry::Valid(discovered) = entry {
            let id = discovered.manifest.id.as_str();
            if id_to_idx.contains_key(id) {
                return Err(format!("cannot auto-sort: duplicate mod id `{id}`"));
            }
            id_to_idx.insert(id, valid.len());
            valid.push(discovered);
        }
    }

    let n = valid.len();
    let mut dependents: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut dep_edges: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut in_degree: Vec<usize> = vec![0; n];

    for (idx, discovered) in valid.iter().enumerate() {
        let mut seen = BTreeSet::new();
        for dep in &discovered.manifest.dependencies {
            if dep == &discovered.manifest.id {
                return Err(format!("cyclic mod dependencies: `{dep}` -> `{dep}`"));
            }
            if let Some(&dep_idx) = id_to_idx.get(dep.as_str())
                && seen.insert(dep_idx)
            {
                dependents[dep_idx].push(idx);
                dep_edges[idx].push(dep_idx);
                in_degree[idx] += 1;
            }
        }
    }

    let mut ready: BinaryHeap<Reverse<usize>> = BinaryHeap::new();
    for (idx, &deg) in in_degree.iter().enumerate() {
        if deg == 0 {
            ready.push(Reverse(idx));
        }
    }

    let mut sorted = Vec::with_capacity(n);
    while let Some(Reverse(u)) = ready.pop() {
        sorted.push(valid[u].manifest.id.clone());
        for &v in &dependents[u] {
            in_degree[v] -= 1;
            if in_degree[v] == 0 {
                ready.push(Reverse(v));
            }
        }
    }

    if sorted.len() == n {
        return Ok(sorted);
    }

    // Every remaining node with `in_degree > 0` has at least one dependency
    // that also has `in_degree > 0`, so walking dependency links finds a cycle.
    let start = in_degree.iter().position(|&deg| deg > 0).unwrap_or(0);
    let mut visited_pos: BTreeMap<usize, usize> = BTreeMap::new();
    let mut path: Vec<usize> = Vec::new();
    let mut curr = start;
    loop {
        if let Some(&cycle_start) = visited_pos.get(&curr) {
            let mut cycle: Vec<&str> = path[cycle_start..]
                .iter()
                .map(|&i| valid[i].manifest.id.as_str())
                .collect();
            cycle.push(valid[curr].manifest.id.as_str());
            return Err(format!("cyclic mod dependencies: {}", cycle.join(" -> ")));
        }
        visited_pos.insert(curr, path.len());
        path.push(curr);
        if let Some(&next) = dep_edges[curr].iter().find(|&&d| in_degree[d] > 0) {
            curr = next;
        } else {
            let remaining: Vec<&str> = in_degree
                .iter()
                .enumerate()
                .filter(|(_, deg)| **deg > 0)
                .map(|(i, _)| valid[i].manifest.id.as_str())
                .collect();
            return Err(format!(
                "cyclic mod dependencies involving: {}",
                remaining.join(", ")
            ));
        }
    }
}

#[cfg(test)]
mod advisory_tests {
    use super::*;
    use crate::mods::init_mod_dir;

    fn make_entry(root: &Path, manifest: ModManifest) -> ModInventoryEntry {
        init_mod_dir(root, &manifest).expect("init mod dir");
        ModInventoryEntry::Valid(DiscoveredMod {
            root: root.to_path_buf(),
            manifest,
        })
    }

    #[test]
    fn preview_mod_advisories_detects_missing_out_of_order_overwrite_duplicate_and_invalid() {
        let dir = psiv_testkit::scratch_dir("mod-advisories");

        let mut mod_a = ModManifest::new("mod-a", "Mod A", "1.0.0");
        mod_a.dependencies = vec!["mod-b".to_owned(), "ghost-lib".to_owned()];
        let entry_a = make_entry(&dir.join("mod-a"), mod_a);

        let mod_b = ModManifest::new("mod-b", "Mod B", "1.0.0");
        let entry_b = make_entry(&dir.join("mod-b"), mod_b);

        // Overlapping patch and asset files between mod-a and mod-b.
        fs::write(dir.join("mod-a/patches/battle_enemies.json"), b"{}\n").unwrap();
        fs::write(dir.join("mod-b/patches/battle_enemies.json"), b"{}\n").unwrap();
        fs::write(dir.join("mod-a/assets/sprite.png"), b"a").unwrap();
        fs::write(dir.join("mod-b/assets/sprite.png"), b"b").unwrap();

        let dup_b = make_entry(
            &dir.join("mod-b-copy"),
            ModManifest::new("mod-b", "Mod B Copy", "1.0.1"),
        );

        let invalid = ModInventoryEntry::Invalid {
            root: dir.join("broken"),
            error: ModError::new("broken", MOD_MANIFEST_FILE, "invalid JSON"),
        };

        let advisories = preview_mod_advisories(&[entry_a, entry_b, dup_b, invalid]);

        assert!(
            advisories.iter().any(|a| {
                a.kind == ModAdvisoryKind::MissingDependency
                    && a.mod_id == "mod-a"
                    && a.detail.contains("ghost-lib")
            }),
            "{advisories:?}"
        );
        assert!(
            advisories.iter().any(|a| {
                a.kind == ModAdvisoryKind::OutOfOrderDependency
                    && a.mod_id == "mod-a"
                    && a.detail.contains("mod-b")
            }),
            "{advisories:?}"
        );
        assert!(
            advisories.iter().any(|a| {
                a.kind == ModAdvisoryKind::FileOverwrite
                    && a.mod_id == "mod-b"
                    && a.detail.contains("patches/battle_enemies.json")
                    && a.detail.contains("mod-a")
            }),
            "{advisories:?}"
        );
        assert!(
            advisories.iter().any(|a| {
                a.kind == ModAdvisoryKind::FileOverwrite
                    && a.mod_id == "mod-b"
                    && a.detail.contains("assets/sprite.png")
            }),
            "{advisories:?}"
        );
        assert!(
            advisories
                .iter()
                .any(|a| { a.kind == ModAdvisoryKind::DuplicateId && a.mod_id == "mod-b" }),
            "{advisories:?}"
        );
        assert!(
            advisories
                .iter()
                .any(|a| { a.kind == ModAdvisoryKind::LoadError && a.mod_id == "broken" }),
            "{advisories:?}"
        );
    }

    #[test]
    fn auto_sort_mod_order_performs_stable_topological_sort_and_rejects_cycles() {
        let dir = psiv_testkit::scratch_dir("mod-autosort");

        let mut app = ModManifest::new("app", "App", "1.0.0");
        app.dependencies = vec!["core".to_owned(), "mid".to_owned()];
        let entry_app = make_entry(&dir.join("app"), app);

        let unrelated = make_entry(
            &dir.join("unrelated"),
            ModManifest::new("unrelated", "Unrelated", "1.0.0"),
        );

        let mut mid = ModManifest::new("mid", "Mid", "1.0.0");
        mid.dependencies = vec!["core".to_owned()];
        let entry_mid = make_entry(&dir.join("mid"), mid);

        let core = make_entry(&dir.join("core"), ModManifest::new("core", "Core", "1.0.0"));

        // Input order: [app, unrelated, mid, core]
        // `unrelated` has no deps and appeared before `core`, so stability keeps
        // `unrelated` first, then `core` -> `mid` -> `app`.
        let sorted =
            auto_sort_mod_order(&[entry_app, unrelated, entry_mid, core]).expect("acyclic sort");
        assert_eq!(sorted, vec!["unrelated", "core", "mid", "app"]);

        // Cycle detection names the involved mod IDs explicitly.
        let mut cyc_a = ModManifest::new("cyc-a", "Cycle A", "1.0.0");
        cyc_a.dependencies = vec!["cyc-b".to_owned()];
        let mut cyc_b = ModManifest::new("cyc-b", "Cycle B", "1.0.0");
        cyc_b.dependencies = vec!["cyc-a".to_owned()];
        let ea = make_entry(&dir.join("cyc-a"), cyc_a);
        let eb = make_entry(&dir.join("cyc-b"), cyc_b);

        let err = auto_sort_mod_order(&[ea, eb]).expect_err("cycle must fail");
        assert!(err.contains("cyc-a") && err.contains("cyc-b"), "{err}");
    }
}
