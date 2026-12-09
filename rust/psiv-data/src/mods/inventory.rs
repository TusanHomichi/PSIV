//! Mod directory inventory inspection and `mod.json` enable/disable toggling (#785).
//!
//! Shares candidate directory scanning and manifest reading with [`super::discover_mods`]
//! so runtime discovery and in-game UI always agree on which folders exist under `mods/`.

use crate::mods::fs_util::{atomic_write_json, read_dir_entries};
use crate::mods::{
    DiscoveredMod, MOD_MANIFEST_FILE, ModError, ModManifest, reject_duplicate_mod_ids,
};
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
