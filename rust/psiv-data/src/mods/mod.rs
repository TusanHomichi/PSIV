//! Shareable mod folders layered over a ROM-built runtime pack (#118).
//!
//! A mod folder carries only the modder's edits and original assets, never
//! base pack files:
//!
//! - `mod.json`: [`ModManifest`] (id, name, version, pack format, load order, enabled).
//! - `patches/<pack-rel-path>.json`: sparse ID-keyed JSON patches merged over
//!   base pack JSON tables.
//! - `assets/<pack-rel-path>`: replacement files (images, audio, etc.) layered
//!   over the base pack at the same relative path.
//!
//! [`PackOverlay`] layers active mods over `base_pack` directly in memory
//! without touching `base_pack` or creating a staging mirror, then validates
//! the result with [`crate::GameData::load_overlay`] and
//! [`crate::BattleFiles::load_overlay`]. Any failure returns a [`ModError`]
//! naming the offending mod, file, and place.

mod compat;
mod dialogue_patch;
mod diff;
mod fs_util;
mod grid;
#[cfg(test)]
mod guide_tests;
mod inventory;
mod keyed;
mod map_art;
mod overlay;
mod overlay_tc;
#[cfg(test)]
mod overlay_tests;
mod overlay_validate;
mod patch;
mod profile;
mod schema_check;
mod schema_gen;
mod schema_gen_keyed;
#[cfg(test)]
mod schema_tests;
mod tables;
#[cfg(test)]
pub(crate) mod test_fixtures;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_additive;
#[cfg(test)]
mod tests_delete;
#[cfg(test)]
mod tests_hardening;
#[cfg(test)]
mod tests_shareability;
#[cfg(test)]
mod tests_story_tables;
#[cfg(test)]
mod tests_strict;

pub use compat::{
    MAX_SUPPORTED_MOD_FORMAT_VERSION, MAX_SUPPORTED_PACK_FORMAT_VERSION,
    MIN_SUPPORTED_MOD_FORMAT_VERSION, MIN_SUPPORTED_PACK_FORMAT_VERSION, MOD_FORMAT_COMPATIBILITY,
    MOD_FORMAT_VERSION, PACK_FORMAT_COMPATIBILITY, VersionCompatibilityPolicy, VersionKind,
    VersionMismatchKind, check_version_compatibility,
};
pub use diff::{
    DiffOptions, DiffSummary, ShareabilityNotice, audit_mod_shareability, diff_packs,
    diff_packs_with_options,
};
pub use inventory::{
    ModAdvisory, ModAdvisoryKind, ModInventoryEntry, auto_sort_mod_order,
    discover_enabled_mods_with_settings, find_mod_dir_by_id, find_mod_dir_by_id_with_settings,
    inspect_mods_dir, preview_mod_advisories, set_mod_enabled, validate_mod_dependencies,
};
pub use overlay::{PackOverlay, ValidatedPack};
pub use patch::{apply_json_patch, diff_json, diff_json_with_options};
pub use profile::{
    MOD_PROFILE_FILE, MOD_PROFILE_FORMAT_VERSION, ModProfile, ModProfileDiff, ModProfileEntry,
    mod_save_profile_slug,
};
pub use schema_gen::{
    MOD_PROFILE_SCHEMA_FILE, MOD_SCHEMA_FILE, SCENE_SCHEMA_FILE, check_mod_schemas,
    generate_mod_schemas, write_mod_schemas,
};

use crate::manifest::PACK_FORMAT_VERSION;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::{Component, Path, PathBuf};

/// Filename of a mod folder's manifest.
pub const MOD_MANIFEST_FILE: &str = "mod.json";

/// Subdirectory holding sparse ID-keyed JSON patches.
pub const MOD_PATCHES_DIR: &str = "patches";

/// Subdirectory holding mod-authored replacement assets.
pub const MOD_ASSETS_DIR: &str = "assets";

/// Subdirectory holding mod-authored scene programs (`*.script` and `*.json`).
pub const MOD_SCENES_DIR: &str = "scenes";

const fn default_pack_format_version() -> u32 {
    PACK_FORMAT_VERSION
}

const fn default_order() -> i32 {
    100
}

const fn default_enabled() -> bool {
    true
}

const fn is_false(value: &bool) -> bool {
    !*value
}

/// Metadata stored in `<mod-dir>/mod.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModManifest {
    /// Mod manifest format version; checked against [`MOD_FORMAT_COMPATIBILITY`].
    pub format_version: u32,
    /// Stable slug (`[a-z0-9_-]`), used for load ordering and error reporting.
    pub id: String,
    /// Human-readable display name.
    pub name: String,
    /// Mod version string (for display and sharing).
    pub version: String,
    /// Optional author attribution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    /// Optional short summary of what the mod changes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Target runtime pack format version; checked against [`PACK_FORMAT_COMPATIBILITY`].
    #[serde(default = "default_pack_format_version")]
    pub pack_format_version: u32,
    /// Sort key relative to other mods (lower loads earlier; ties break by `id`).
    #[serde(default = "default_order")]
    pub order: i32,
    /// Whether directory discovery loads this mod automatically.
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    /// Optional prerequisite mod IDs that must be enabled and loaded before this mod.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependencies: Vec<String>,
    /// Whether this mod acts as a total conversion replacing the retail base adventure flow.
    #[serde(default, skip_serializing_if = "is_false")]
    pub replaces_base: bool,
    /// Optional starting map ID override when starting a new game with this mod active.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry_map: Option<u16>,
    /// Optional starting entrance/spawn index paired with `entry_map`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry_spawn: Option<u16>,
}

impl ModManifest {
    /// Constructs a valid manifest with default format versions, order 100, and
    /// `enabled: true`.
    #[must_use]
    pub fn new(id: impl Into<String>, name: impl Into<String>, version: impl Into<String>) -> Self {
        Self {
            format_version: MOD_FORMAT_VERSION,
            id: id.into(),
            name: name.into(),
            version: version.into(),
            author: None,
            description: None,
            pack_format_version: PACK_FORMAT_VERSION,
            order: default_order(),
            enabled: true,
            dependencies: Vec::new(),
            replaces_base: false,
            entry_map: None,
            entry_spawn: None,
        }
    }

    /// Validates manifest fields and version compatibility against this build's
    /// active compatibility policies ([`MOD_FORMAT_COMPATIBILITY`] and
    /// [`PACK_FORMAT_COMPATIBILITY`]).
    pub fn validate(&self, manifest_path: &Path) -> Result<(), ModError> {
        self.validate_with_policies(
            manifest_path,
            MOD_FORMAT_COMPATIBILITY,
            PACK_FORMAT_COMPATIBILITY,
        )
    }

    /// Validates manifest fields and version compatibility against explicit
    /// format-version policies.
    pub fn validate_with_policies(
        &self,
        manifest_path: &Path,
        mod_policy: VersionCompatibilityPolicy,
        pack_policy: VersionCompatibilityPolicy,
    ) -> Result<(), ModError> {
        let who = if self.id.is_empty() {
            manifest_path.display().to_string()
        } else {
            self.id.clone()
        };
        if let Err(detail) =
            check_version_compatibility(VersionKind::ModFormat, self.format_version, mod_policy)
        {
            return Err(ModError::new(who, MOD_MANIFEST_FILE, detail));
        }
        if !is_valid_mod_id(&self.id) {
            return Err(ModError::new(
                who,
                MOD_MANIFEST_FILE,
                format!(
                    "invalid mod id {:?}: use 1..=64 ASCII lowercase letters, digits, '-' or '_'",
                    self.id
                ),
            ));
        }
        if self.name.trim().is_empty() {
            return Err(ModError::new(
                self.id.clone(),
                MOD_MANIFEST_FILE,
                "name must not be empty",
            ));
        }
        if self.version.trim().is_empty() {
            return Err(ModError::new(
                self.id.clone(),
                MOD_MANIFEST_FILE,
                "version must not be empty",
            ));
        }
        if let Err(detail) = check_version_compatibility(
            VersionKind::PackFormat,
            self.pack_format_version,
            pack_policy,
        ) {
            return Err(ModError::new(self.id.clone(), MOD_MANIFEST_FILE, detail));
        }
        for dep in &self.dependencies {
            if !is_valid_mod_id(dep) {
                return Err(ModError::new(
                    self.id.clone(),
                    MOD_MANIFEST_FILE,
                    format!(
                        "invalid dependency mod id {dep:?}: use 1..=64 ASCII lowercase letters, digits, '-' or '_'"
                    ),
                ));
            }
            if dep == &self.id {
                return Err(ModError::new(
                    self.id.clone(),
                    MOD_MANIFEST_FILE,
                    format!("mod `{}` cannot depend on itself", self.id),
                ));
            }
        }
        if self.entry_spawn.is_some() && self.entry_map.is_none() {
            return Err(ModError::new(
                self.id.clone(),
                MOD_MANIFEST_FILE,
                "`entry_spawn` requires `entry_map` to be set",
            ));
        }
        Ok(())
    }
}

/// A validated mod directory discovered on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredMod {
    /// Root folder holding `mod.json`, `patches/`, and/or `assets/`.
    pub root: PathBuf,
    /// Parsed and validated manifest.
    pub manifest: ModManifest,
}

/// Error produced while reading, layering, diffing, or validating a mod.
///
/// Always identifies the mod, the relative file, and the reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModError {
    /// Mod id (or folder path before `mod.json` is parsed).
    pub mod_id: String,
    /// Relative file path inside the mod or pack.
    pub file: String,
    /// Actionable failure detail (including schema/line location when present).
    pub detail: String,
}

impl ModError {
    /// Creates a structured mod error.
    #[must_use]
    pub fn new(
        mod_id: impl Into<String>,
        file: impl Into<String>,
        detail: impl Into<String>,
    ) -> Self {
        Self {
            mod_id: mod_id.into(),
            file: file.into(),
            detail: detail.into(),
        }
    }
}

impl fmt::Display for ModError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "mod `{}` ({}): {}", self.mod_id, self.file, self.detail)
    }
}

impl std::error::Error for ModError {}

/// Checks whether `id` is a safe, portable mod slug across Unix and Windows.
#[must_use]
pub fn is_valid_mod_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
        && !is_windows_reserved_name(id)
}

/// Reserved Windows DOS device names (`CON`, `PRN`, `AUX`, `NUL`,
/// `COM1`..`COM9`, `LPT1`..`LPT9`), disallowed as mod IDs for portability.
pub(crate) const WINDOWS_RESERVED_NAMES: &[&str] = &[
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// Whether `name` is a reserved Windows DOS device name (`CON`, `PRN`, `AUX`,
/// `NUL`, `COM1`..`COM9`, `LPT1`..`LPT9`), which cannot be used reliably as a
/// file or directory name on Windows.
pub(crate) fn is_windows_reserved_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    WINDOWS_RESERVED_NAMES.contains(&lower.as_str())
}

/// Loads and validates a single mod directory's `mod.json`.
pub fn load_mod(mod_dir: &Path) -> Result<DiscoveredMod, ModError> {
    let manifest = inventory::read_manifest_unchecked(mod_dir)?;
    manifest.validate(&mod_dir.join(MOD_MANIFEST_FILE))?;
    Ok(DiscoveredMod {
        root: mod_dir.to_path_buf(),
        manifest,
    })
}

/// Discovers enabled mod directories directly under `mods_dir`, sorted by
/// `(order, id)`.
///
/// Returns an empty list if `mods_dir` does not exist. Hidden entries (`.`- or
/// `_`-prefixed) and subdirectories without `mod.json` are ignored.
pub fn discover_mods(mods_dir: &Path) -> Result<Vec<DiscoveredMod>, ModError> {
    inventory::discover_enabled_mods(mods_dir)
}

pub(crate) fn reject_duplicate_mod_ids(mods: &[DiscoveredMod]) -> Result<(), ModError> {
    let mut seen: BTreeMap<&str, &Path> = BTreeMap::new();
    for m in mods {
        if let Some(first) = seen.insert(m.manifest.id.as_str(), m.root.as_path()) {
            return Err(ModError::new(
                &m.manifest.id,
                MOD_MANIFEST_FILE,
                format!(
                    "duplicate mod id `{}` found in `{}` and `{}`",
                    m.manifest.id,
                    first.display(),
                    m.root.display()
                ),
            ));
        }
    }
    Ok(())
}

/// Refuses an output directory that equals, contains, or lies inside `source`
/// so resetting or clearing `out_dir` can never corrupt a base pack or mod.
pub(crate) fn reject_overlapping_output(
    out_dir: &Path,
    source: &Path,
    source_label: &str,
    owner_id: &str,
) -> Result<(), ModError> {
    let out_resolved = resolve_path_for_overlap(out_dir);
    let src_resolved = resolve_path_for_overlap(source);
    if out_resolved == src_resolved
        || out_resolved.starts_with(&src_resolved)
        || src_resolved.starts_with(&out_resolved)
    {
        return Err(ModError::new(
            owner_id,
            out_dir.display().to_string(),
            format!(
                "output directory `{}` overlaps {source_label} `{}`",
                out_dir.display(),
                source.display()
            ),
        ));
    }
    Ok(())
}

fn resolve_path_for_overlap(path: &Path) -> PathBuf {
    if let Ok(canon) = path.canonicalize() {
        return canon;
    }
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else if let Ok(cwd) = std::env::current_dir() {
        cwd.join(path)
    } else {
        path.to_path_buf()
    };
    let mut normalized = PathBuf::new();
    for component in abs.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    let mut tail = Vec::new();
    let mut probe = normalized.as_path();
    loop {
        if let Ok(canon) = probe.canonicalize() {
            let mut resolved = canon;
            for segment in tail.into_iter().rev() {
                resolved.push(segment);
            }
            return resolved;
        }
        let Some(name) = probe.file_name() else {
            return normalized;
        };
        tail.push(name.to_os_string());
        let Some(parent) = probe.parent() else {
            return normalized;
        };
        probe = parent;
    }
}

/// Scaffolds a new mod folder with `mod.json`, `patches/`, and `assets/`.
pub fn init_mod_dir(out_dir: &Path, manifest: &ModManifest) -> Result<(), ModError> {
    manifest.validate(&out_dir.join(MOD_MANIFEST_FILE))?;
    fs::create_dir_all(out_dir.join(MOD_PATCHES_DIR)).map_err(|error| {
        ModError::new(
            &manifest.id,
            MOD_PATCHES_DIR,
            format!("mkdir failed: {error}"),
        )
    })?;
    fs::create_dir_all(out_dir.join(MOD_ASSETS_DIR)).map_err(|error| {
        ModError::new(
            &manifest.id,
            MOD_ASSETS_DIR,
            format!("mkdir failed: {error}"),
        )
    })?;
    let mut json = serde_json::to_string_pretty(manifest).map_err(|error| {
        ModError::new(
            &manifest.id,
            MOD_MANIFEST_FILE,
            format!("encode failed: {error}"),
        )
    })?;
    json.push('\n');
    fs::write(out_dir.join(MOD_MANIFEST_FILE), json).map_err(|error| {
        ModError::new(
            &manifest.id,
            MOD_MANIFEST_FILE,
            format!("write failed: {error}"),
        )
    })?;
    Ok(())
}

pub(crate) fn collect_relative_files(
    root: &Path,
    mod_id: &str,
    label: &str,
) -> Result<Vec<PathBuf>, ModError> {
    let mut out = Vec::new();
    let mut visited_dirs = std::collections::BTreeSet::new();
    visited_dirs.insert(root.canonicalize().unwrap_or_else(|_| root.to_path_buf()));
    let reject_symlinks = matches!(label, MOD_PATCHES_DIR | MOD_ASSETS_DIR | MOD_SCENES_DIR);
    collect_recursive(
        root,
        root,
        mod_id,
        label,
        reject_symlinks,
        &mut visited_dirs,
        &mut out,
    )?;
    out.sort();
    Ok(out)
}

fn collect_recursive(
    root: &Path,
    current: &Path,
    mod_id: &str,
    label: &str,
    reject_symlinks: bool,
    visited_dirs: &mut std::collections::BTreeSet<PathBuf>,
    out: &mut Vec<PathBuf>,
) -> Result<(), ModError> {
    for entry in fs_util::read_dir_entries(current, mod_id, label, "dir")? {
        let name = entry.file_name();
        let name_lossy = name.to_string_lossy();
        if name_lossy.starts_with('.') || name_lossy.starts_with('_') {
            continue;
        }
        let path = entry.path();
        let sym_meta = fs::symlink_metadata(&path).map_err(|error| {
            ModError::new(mod_id, label, format!("could not stat entry: {error}"))
        })?;
        if sym_meta.file_type().is_symlink() && reject_symlinks {
            let rel = path.strip_prefix(root).unwrap_or(&path);
            return Err(ModError::new(
                mod_id,
                format!("{label}/{}", rel.display()),
                "symlinks are not allowed inside mod folders",
            ));
        }
        let meta = if sym_meta.file_type().is_symlink() {
            fs::metadata(&path).map_err(|error| {
                ModError::new(mod_id, label, format!("could not stat entry: {error}"))
            })?
        } else {
            sym_meta
        };
        if meta.is_dir() {
            let canon = path.canonicalize().unwrap_or_else(|_| path.clone());
            if !visited_dirs.insert(canon.clone()) {
                let rel = path.strip_prefix(root).unwrap_or(&path);
                return Err(ModError::new(
                    mod_id,
                    format!("{label}/{}", rel.display()),
                    "cyclic directory symlink is not allowed",
                ));
            }
            collect_recursive(
                root,
                &path,
                mod_id,
                label,
                reject_symlinks,
                visited_dirs,
                out,
            )?;
            visited_dirs.remove(&canon);
        } else if meta.is_file() {
            let rel = path.strip_prefix(root).unwrap_or(&path).to_path_buf();
            out.push(rel);
        }
    }
    Ok(())
}

pub(crate) fn normalize_rel(rel: &Path, mod_id: &str, label: &str) -> Result<String, ModError> {
    let mut parts = Vec::new();
    for component in rel.components() {
        match component {
            Component::Normal(segment) => parts.push(segment.to_string_lossy().into_owned()),
            _ => {
                return Err(ModError::new(
                    mod_id,
                    format!("{label}/{}", rel.display()),
                    "path traversal or absolute path is not allowed in a mod",
                ));
            }
        }
    }
    if parts.is_empty() {
        return Err(ModError::new(mod_id, label, "empty relative path"));
    }
    Ok(parts.join("/"))
}
