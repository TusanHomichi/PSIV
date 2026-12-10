//! A mod folder's layout and the safe walking of it: `mod.json`, `patches/`,
//! `assets/`, path normalisation, and the load/scaffold entry points.

use crate::error::ModError;
use crate::fs_util;
use crate::inventory;
use crate::manifest::Manifest;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

/// Filename of a mod folder's manifest.
pub const MOD_MANIFEST_FILE: &str = "mod.json";

/// Subdirectory holding sparse ID-keyed JSON patches.
pub const MOD_PATCHES_DIR: &str = "patches";

/// Subdirectory holding mod-authored replacement assets.
pub const MOD_ASSETS_DIR: &str = "assets";

/// Optional subdirectory inside a total-conversion mod carrying a full standalone pack.
pub const TC_PACK_DIR: &str = "pack";

/// A validated mod directory discovered on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredMod<M> {
    /// Root folder holding `mod.json`, `patches/`, and/or `assets/`.
    pub root: PathBuf,
    /// Parsed and validated manifest.
    pub manifest: M,
}

/// Loads and validates a single mod directory's `mod.json`.
pub fn load_mod<M: Manifest>(mod_dir: &Path) -> Result<DiscoveredMod<M>, ModError> {
    let manifest: M = inventory::read_manifest_unchecked(mod_dir)?;
    crate::validate_manifest(
        &manifest,
        &mod_dir.join(MOD_MANIFEST_FILE),
        M::MOD_FORMAT_COMPATIBILITY,
        M::PACK_FORMAT_COMPATIBILITY,
    )?;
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
pub fn discover_mods<M: Manifest>(mods_dir: &Path) -> Result<Vec<DiscoveredMod<M>>, ModError> {
    inventory::discover_enabled_mods(mods_dir)
}

pub(crate) fn reject_duplicate_mod_ids<M: Manifest>(
    mods: &[DiscoveredMod<M>],
) -> Result<(), ModError> {
    let mut seen: BTreeMap<&str, &Path> = BTreeMap::new();
    for m in mods {
        if let Some(first) = seen.insert(m.manifest.id(), m.root.as_path()) {
            return Err(ModError::new(
                m.manifest.id(),
                MOD_MANIFEST_FILE,
                format!(
                    "duplicate mod id `{}` found in `{}` and `{}`",
                    m.manifest.id(),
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
pub fn reject_overlapping_output(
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
pub fn init_mod_dir<M: Manifest>(out_dir: &Path, manifest: &M) -> Result<(), ModError> {
    crate::validate_manifest(
        manifest,
        &out_dir.join(MOD_MANIFEST_FILE),
        M::MOD_FORMAT_COMPATIBILITY,
        M::PACK_FORMAT_COMPATIBILITY,
    )?;
    let id = manifest.id();
    fs::create_dir_all(out_dir.join(MOD_PATCHES_DIR))
        .map_err(|error| ModError::new(id, MOD_PATCHES_DIR, format!("mkdir failed: {error}")))?;
    fs::create_dir_all(out_dir.join(MOD_ASSETS_DIR))
        .map_err(|error| ModError::new(id, MOD_ASSETS_DIR, format!("mkdir failed: {error}")))?;
    let mut json = serde_json::to_string_pretty(manifest)
        .map_err(|error| ModError::new(id, MOD_MANIFEST_FILE, format!("encode failed: {error}")))?;
    json.push('\n');
    fs::write(out_dir.join(MOD_MANIFEST_FILE), json)
        .map_err(|error| ModError::new(id, MOD_MANIFEST_FILE, format!("write failed: {error}")))?;
    Ok(())
}

/// Lists every file under a mod's `label` directory (`patches`, `assets`, or
/// a game's own mod subdirectory) relative to `root`, sorted, skipping
/// `.`/`_`-prefixed entries and refusing symlinks and directory cycles.
pub fn collect_mod_files(root: &Path, mod_id: &str, label: &str) -> Result<Vec<PathBuf>, ModError> {
    collect_relative_files(root, mod_id, label, true)
}

/// Lists every file under a pack directory relative to `root`, sorted,
/// skipping `.`/`_`-prefixed entries, following symlinks but refusing cycles.
pub fn collect_pack_files(root: &Path, owner: &str, label: &str) -> Result<Vec<PathBuf>, ModError> {
    collect_relative_files(root, owner, label, false)
}

fn collect_relative_files(
    root: &Path,
    mod_id: &str,
    label: &str,
    reject_symlinks: bool,
) -> Result<Vec<PathBuf>, ModError> {
    let mut out = Vec::new();
    let mut visited_dirs = BTreeSet::new();
    visited_dirs.insert(root.canonicalize().unwrap_or_else(|_| root.to_path_buf()));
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
    visited_dirs: &mut BTreeSet<PathBuf>,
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

/// Joins a mod-relative path's components with `/`, refusing traversal,
/// absolute paths, and empty paths.
pub fn normalize_rel(rel: &Path, mod_id: &str, label: &str) -> Result<String, ModError> {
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

/// Normalizes a pack-relative path to forward-slash form, rejecting empty,
/// absolute, drive-prefixed, and `..` traversal paths.
#[must_use]
pub fn normalize_pack_rel_path(rel_path: &str) -> Option<String> {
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
