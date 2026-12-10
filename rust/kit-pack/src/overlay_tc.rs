//! Total-conversion (`replaces_base: true`) base isolation for
//! [`crate::OverlayBuilder`].

use crate::error::ModError;
use crate::hooks::NewFileLayer;
use crate::layout::{
    DiscoveredMod, MOD_ASSETS_DIR, MOD_MANIFEST_FILE, MOD_PATCHES_DIR, TC_PACK_DIR,
    collect_mod_files, collect_pack_files, normalize_rel,
};
use crate::manifest::Manifest;
use crate::overlay::{FileOverride, OverlayBuilder};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

/// Validates `replaces_base: true` ordering and conflict rules, returning
/// `Ok(true)` when the overlay must run in isolated total-conversion mode.
pub(crate) fn detect_total_conversion_mode<M: Manifest>(
    mods: &[DiscoveredMod<M>],
) -> Result<bool, ModError> {
    let tc_indices: Vec<usize> = mods
        .iter()
        .enumerate()
        .filter_map(|(i, m)| m.manifest.replaces_base().then_some(i))
        .collect();
    if tc_indices.is_empty() {
        return Ok(false);
    }

    let first_tc = tc_indices[0];
    if first_tc > 0 {
        return Err(ModError::new(
            mods[first_tc].manifest.id(),
            MOD_MANIFEST_FILE,
            format!(
                "total conversion mod `{}` (`replaces_base: true`) must load before non-TC mod `{}`",
                mods[first_tc].manifest.id(),
                mods[0].manifest.id()
            ),
        ));
    }

    // Multiple `replaces_base: true` mods conflict unless each later TC mod
    // explicitly layers on top of the earlier one via `dependencies`.
    for pair in tc_indices.windows(2) {
        let earlier = &mods[pair[0]];
        let later = &mods[pair[1]];
        if !transitively_depends_on(mods, pair[1], earlier.manifest.id()) {
            return Err(ModError::new(
                later.manifest.id(),
                MOD_MANIFEST_FILE,
                format!(
                    "conflicting total conversion mods `{}` and `{}` both set `replaces_base: true`; \
                     enable only one or list `{}` in `dependencies` to layer explicitly",
                    earlier.manifest.id(),
                    later.manifest.id(),
                    earlier.manifest.id()
                ),
            ));
        }
    }

    Ok(true)
}

fn transitively_depends_on<M: Manifest>(
    mods: &[DiscoveredMod<M>],
    start_idx: usize,
    target_id: &str,
) -> bool {
    let by_id: BTreeMap<&str, usize> = mods
        .iter()
        .enumerate()
        .map(|(i, m)| (m.manifest.id(), i))
        .collect();
    let mut visited = BTreeSet::new();
    let mut stack = vec![start_idx];
    while let Some(idx) = stack.pop() {
        if !visited.insert(idx) {
            continue;
        }
        for dep in mods[idx].manifest.dependencies() {
            if dep == target_id {
                return true;
            }
            if let Some(&dep_idx) = by_id.get(dep.as_str()) {
                stack.push(dep_idx);
            }
        }
    }
    false
}

/// Loads files contributed by a total-conversion (`replaces_base: true`) mod
/// into the builder's patched tables and assets, without touching `base_pack`.
pub(crate) fn apply_tc_mod_layer<M: Manifest>(
    builder: &mut OverlayBuilder<'_, M>,
    mod_idx: usize,
) -> Result<(), ModError> {
    let m = &builder.mods()[mod_idx];
    let mod_id = m.manifest.id();
    let engine = builder.engine();
    let pack_manifest = engine.spec().pack_manifest;

    // 1. Optional standalone `pack/` root inside the TC mod.
    let pack_root = m.root.join(TC_PACK_DIR);
    if pack_root.is_dir() {
        let files = collect_pack_files(&pack_root, mod_id, TC_PACK_DIR)?;
        load_tc_dir_files(builder, mod_idx, mod_id, &pack_root, TC_PACK_DIR, files)?;
    }

    // 2. `assets/` inside a TC mod may supply complete pack JSON tables
    //    (including the pack manifest) as well as binary art/audio assets.
    let assets_root = m.root.join(MOD_ASSETS_DIR);
    if assets_root.is_dir() {
        let files = collect_mod_files(&assets_root, mod_id, MOD_ASSETS_DIR)?;
        load_tc_dir_files(
            builder,
            mod_idx,
            mod_id,
            &assets_root,
            MOD_ASSETS_DIR,
            files,
        )?;
    }

    // 3. `patches/` inside a TC mod either patches an already-loaded TC table
    //    (from `pack/`, `assets/`, or an earlier TC dependency) or defines a
    //    complete JSON table / a new file the game registers.
    let patches_root = m.root.join(MOD_PATCHES_DIR);
    if patches_root.is_dir() {
        let files = collect_mod_files(&patches_root, mod_id, MOD_PATCHES_DIR)?;
        for rel in files {
            let rel_str = normalize_rel(&rel, mod_id, MOD_PATCHES_DIR)?;
            let patch_label = format!("{MOD_PATCHES_DIR}/{rel_str}");
            if !rel_str.ends_with(".json") {
                return Err(ModError::new(
                    mod_id,
                    patch_label,
                    "patch files must have a .json extension",
                ));
            }
            let patch_text = fs::read_to_string(patches_root.join(&rel)).map_err(|error| {
                ModError::new(
                    mod_id,
                    &patch_label,
                    format!("could not read patch: {error}"),
                )
            })?;
            let patch_json: Value = serde_json::from_str(&patch_text).map_err(|error| {
                ModError::new(mod_id, &patch_label, format!("invalid patch JSON: {error}"))
            })?;
            if let Some(tree) = builder.patched.get_mut(&rel_str) {
                if rel_str == pack_manifest {
                    *tree = patch_json;
                } else {
                    engine
                        .apply_json_patch_tracked(
                            tree,
                            &patch_json,
                            &rel_str,
                            mod_id,
                            &mut builder.overlay.records,
                        )
                        .map_err(|detail| ModError::new(mod_id, &patch_label, detail))?;
                }
            } else if engine.hooks().claims_new_file(
                &rel_str,
                NewFileLayer::TotalConversion,
                &builder.patched,
            ) {
                builder.register_new_file(None, mod_id, &rel_str, &patch_label, patch_json)?;
                continue;
            } else {
                builder.patched.insert(rel_str.clone(), patch_json);
            }
            builder
                .overlay
                .provenance
                .insert(rel_str, mod_id.to_owned());
        }
    }

    Ok(())
}

fn load_tc_dir_files<M: Manifest>(
    builder: &mut OverlayBuilder<'_, M>,
    mod_idx: usize,
    mod_id: &str,
    root: &Path,
    label: &str,
    files: Vec<std::path::PathBuf>,
) -> Result<(), ModError> {
    for rel in files {
        let rel_str = normalize_rel(&rel, mod_id, label)?;
        let src = root.join(&rel);
        if rel_str.ends_with(".json") {
            let text = fs::read_to_string(&src).map_err(|error| {
                ModError::new(
                    mod_id,
                    format!("{label}/{rel_str}"),
                    format!("could not read TC JSON file: {error}"),
                )
            })?;
            let val: Value = serde_json::from_str(&text).map_err(|error| {
                ModError::new(
                    mod_id,
                    format!("{label}/{rel_str}"),
                    format!("invalid TC JSON file: {error}"),
                )
            })?;
            builder.patched.insert(rel_str.clone(), val);
            builder
                .overlay
                .provenance
                .insert(rel_str, mod_id.to_owned());
        } else {
            builder
                .overlay
                .overrides
                .insert(rel_str.clone(), FileOverride::ModAsset(src));
            builder
                .overlay
                .provenance
                .insert(rel_str.clone(), mod_id.to_owned());
            builder.overlay.asset_layers.insert(rel_str, mod_idx);
        }
    }
    Ok(())
}
