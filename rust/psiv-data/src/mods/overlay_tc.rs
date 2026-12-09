//! Total-conversion (`replaces_base: true`) base isolation and additive new
//! mod-map registration (`patches/maps/<id>_<symbol>.json`) for [`super::PackOverlay`].

use super::{
    DiscoveredMod, MOD_ASSETS_DIR, MOD_MANIFEST_FILE, MOD_PATCHES_DIR, ModError, PackOverlay,
    collect_relative_files, normalize_rel, overlay::FileOverride, patch, schema_check,
    tables::MAPS_JSON,
};
use crate::manifest::{Manifest, MapEntry};
use crate::map::MapRecord;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

/// Optional subdirectory inside a total-conversion mod carrying a full standalone pack.
const TC_PACK_DIR: &str = "pack";

/// Required core pack files that every total-conversion (`replaces_base: true`)
/// virtual pack must supply since it never inherits from `base_pack`.
const TC_REQUIRED_FILES: &[&str] = &[
    "manifest.json",
    "sprites/party.json",
    "sprites/npcs.json",
    "guild/guild.json",
    "fifth/fifth.json",
    crate::FUSION_ART_PATH,
    crate::CREDITS_FILE,
];

/// Validates `replaces_base: true` ordering and conflict rules, returning
/// `Ok(true)` when the overlay must run in isolated total-conversion mode.
pub(super) fn detect_total_conversion_mode(mods: &[DiscoveredMod]) -> Result<bool, ModError> {
    let tc_indices: Vec<usize> = mods
        .iter()
        .enumerate()
        .filter_map(|(i, m)| m.manifest.replaces_base.then_some(i))
        .collect();
    if tc_indices.is_empty() {
        return Ok(false);
    }

    let first_tc = tc_indices[0];
    if first_tc > 0 {
        return Err(ModError::new(
            &mods[first_tc].manifest.id,
            MOD_MANIFEST_FILE,
            format!(
                "total conversion mod `{}` (`replaces_base: true`) must load before non-TC mod `{}`",
                mods[first_tc].manifest.id, mods[0].manifest.id
            ),
        ));
    }

    // Multiple `replaces_base: true` mods conflict unless each later TC mod
    // explicitly layers on top of the earlier one via `dependencies`.
    for pair in tc_indices.windows(2) {
        let earlier = &mods[pair[0]];
        let later = &mods[pair[1]];
        if !transitively_depends_on(mods, pair[1], &earlier.manifest.id) {
            return Err(ModError::new(
                &later.manifest.id,
                MOD_MANIFEST_FILE,
                format!(
                    "conflicting total conversion mods `{}` and `{}` both set `replaces_base: true`; \
                     enable only one or list `{}` in `dependencies` to layer explicitly",
                    earlier.manifest.id, later.manifest.id, earlier.manifest.id
                ),
            ));
        }
    }

    Ok(true)
}

fn transitively_depends_on(mods: &[DiscoveredMod], start_idx: usize, target_id: &str) -> bool {
    let by_id: BTreeMap<&str, usize> = mods
        .iter()
        .enumerate()
        .map(|(i, m)| (m.manifest.id.as_str(), i))
        .collect();
    let mut visited = BTreeSet::new();
    let mut stack = vec![start_idx];
    while let Some(idx) = stack.pop() {
        if !visited.insert(idx) {
            continue;
        }
        for dep in &mods[idx].manifest.dependencies {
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
/// into `patched` (JSON tables) and `overlay` (assets), without touching `base_pack`.
pub(super) fn apply_tc_mod_layer(
    overlay: &mut PackOverlay,
    patched: &mut BTreeMap<String, Value>,
    mod_idx: usize,
    m: &DiscoveredMod,
) -> Result<(), ModError> {
    let mod_id = &m.manifest.id;

    // 1. Optional standalone `pack/` root inside the TC mod.
    let pack_root = m.root.join(TC_PACK_DIR);
    if pack_root.is_dir() {
        load_tc_dir_files(overlay, patched, mod_idx, mod_id, &pack_root, TC_PACK_DIR)?;
    }

    // 2. `assets/` inside a TC mod may supply complete pack JSON tables
    //    (including `manifest.json`) as well as binary art/audio assets.
    let assets_root = m.root.join(MOD_ASSETS_DIR);
    if assets_root.is_dir() {
        load_tc_dir_files(
            overlay,
            patched,
            mod_idx,
            mod_id,
            &assets_root,
            MOD_ASSETS_DIR,
        )?;
    }

    // 3. `patches/` inside a TC mod either patches an already-loaded TC table
    //    (from `pack/`, `assets/`, or an earlier TC dependency) or defines a
    //    complete JSON table / additive map.
    let patches_root = m.root.join(MOD_PATCHES_DIR);
    if patches_root.is_dir() {
        let files = collect_relative_files(&patches_root, mod_id, MOD_PATCHES_DIR)?;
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
            if let Some(tree) = patched.get_mut(&rel_str) {
                if rel_str == "manifest.json" {
                    *tree = patch_json;
                } else {
                    patch::apply_json_patch_tracked(
                        tree,
                        &patch_json,
                        &rel_str,
                        mod_id,
                        &mut overlay.added_record_owners,
                        &mut overlay.touched_records,
                        &mut overlay.deleted_records,
                    )
                    .map_err(|detail| ModError::new(mod_id, &patch_label, detail))?;
                }
            } else if MAPS_JSON.matches(&rel_str) && patched.contains_key("manifest.json") {
                register_additive_mod_map(
                    overlay,
                    patched,
                    None,
                    mod_id,
                    &rel_str,
                    &patch_label,
                    patch_json,
                )?;
                continue;
            } else {
                patched.insert(rel_str.clone(), patch_json);
            }
            overlay.provenance.insert(rel_str, mod_id.to_owned());
        }
    }

    Ok(())
}

fn load_tc_dir_files(
    overlay: &mut PackOverlay,
    patched: &mut BTreeMap<String, Value>,
    mod_idx: usize,
    mod_id: &str,
    root: &Path,
    label: &str,
) -> Result<(), ModError> {
    let files = collect_relative_files(root, mod_id, label)?;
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
            patched.insert(rel_str.clone(), val);
            overlay.provenance.insert(rel_str, mod_id.to_owned());
        } else {
            overlay
                .overrides
                .insert(rel_str.clone(), FileOverride::ModAsset(src));
            overlay
                .provenance
                .insert(rel_str.clone(), mod_id.to_owned());
            overlay.asset_layers.insert(rel_str, mod_idx);
        }
    }
    Ok(())
}

/// Validates that an isolated total-conversion virtual pack supplies all
/// required pack roots (`manifest.json`, maps, core tables, sprites) with crisp
/// actionable errors before full schema loading runs.
pub(super) fn validate_tc_required_roots(overlay: &PackOverlay) -> Result<(), ModError> {
    if !overlay.isolated_from_base {
        return Ok(());
    }
    let tc_mod_id = overlay
        .active
        .iter()
        .find(|m| m.replaces_base)
        .map_or("total-conversion", |m| m.id.as_str());

    for &required in TC_REQUIRED_FILES {
        if !overlay.is_file(required) {
            return Err(ModError::new(
                tc_mod_id,
                required,
                format!(
                    "total conversion mod `{tc_mod_id}` (`replaces_base: true`) is isolated from \
                     the base pack and is missing required core file `{required}` (supply it under \
                     `assets/{required}` or `pack/{required}`)"
                ),
            ));
        }
    }

    let manifest: Manifest = overlay.read_json_data("manifest.json").map_err(|error| {
        ModError::new(
            tc_mod_id,
            "manifest.json",
            format!("total conversion manifest.json is invalid: {error}"),
        )
    })?;
    if manifest.maps.is_empty() {
        return Err(ModError::new(
            tc_mod_id,
            "manifest.json",
            format!(
                "total conversion mod `{tc_mod_id}` manifest.json must declare at least one map in `maps`"
            ),
        ));
    }
    for entry in &manifest.maps {
        if !overlay.is_file(&entry.json) {
            return Err(ModError::new(
                tc_mod_id,
                &entry.json,
                format!(
                    "total conversion manifest.json lists map {} (`{}`), which is missing from the TC pack",
                    entry.id, entry.json
                ),
            ));
        }
        if !overlay.is_file(&entry.png) {
            return Err(ModError::new(
                tc_mod_id,
                &entry.png,
                format!(
                    "total conversion map {} references image `{}`, which is missing from the TC pack",
                    entry.id, entry.png
                ),
            ));
        }
    }
    Ok(())
}

/// Registers an additive brand-new mod map (`patches/maps/<id>_<symbol>.json`)
/// into `patched` and into the overlaid `manifest.json` in memory.
pub(super) fn register_additive_mod_map(
    overlay: &mut PackOverlay,
    patched: &mut BTreeMap<String, Value>,
    base_pack: Option<&Path>,
    mod_id: &str,
    rel_str: &str,
    patch_label: &str,
    map_json: Value,
) -> Result<(), ModError> {
    schema_check::validate_new_map_record(rel_str, &map_json)
        .map_err(|detail| ModError::new(mod_id, patch_label, detail))?;

    let record: MapRecord = serde_json::from_value(map_json.clone()).map_err(|error| {
        ModError::new(
            mod_id,
            patch_label,
            format!("invalid new map record `{rel_str}`: {error}"),
        )
    })?;

    // Load `manifest.json` into `patched` if not yet present in memory.
    if !patched.contains_key("manifest.json") {
        let Some(base) = base_pack else {
            return Err(ModError::new(
                mod_id,
                patch_label,
                "cannot register additive map without a loaded manifest.json",
            ));
        };
        let manifest_path = base.join("manifest.json");
        let manifest_text = fs::read_to_string(&manifest_path).map_err(|error| {
            ModError::new(
                mod_id,
                "manifest.json",
                format!("could not read base manifest.json: {error}"),
            )
        })?;
        let manifest_val: Value = serde_json::from_str(&manifest_text).map_err(|error| {
            ModError::new(
                mod_id,
                "manifest.json",
                format!("base manifest.json invalid: {error}"),
            )
        })?;
        patched.insert("manifest.json".to_owned(), manifest_val);
    }

    let manifest_val = patched
        .get_mut("manifest.json")
        .expect("manifest.json loaded above");
    let manifest_obj = manifest_val.as_object_mut().ok_or_else(|| {
        ModError::new(
            mod_id,
            "manifest.json",
            "manifest.json root must be a JSON object",
        )
    })?;

    let map_id_u64 = u64::from(record.id.0);

    // Reject duplicate map ID colliding with any existing packed or skipped map.
    if let Some(maps) = manifest_obj.get("maps").and_then(Value::as_array)
        && let Some(existing) = maps
            .iter()
            .find(|entry| entry.get("id").and_then(Value::as_u64) == Some(map_id_u64))
    {
        let existing_file = existing
            .get("json")
            .and_then(Value::as_str)
            .unwrap_or("<unknown>");
        return Err(ModError::new(
            mod_id,
            patch_label,
            format!(
                "duplicate map id {} in additive map `{rel_str}` (already registered as `{existing_file}`)",
                record.id
            ),
        ));
    }
    if let Some(skipped) = manifest_obj.get("skipped").and_then(Value::as_array)
        && skipped
            .iter()
            .any(|entry| entry.get("id").and_then(Value::as_u64) == Some(map_id_u64))
    {
        return Err(ModError::new(
            mod_id,
            patch_label,
            format!(
                "duplicate map id {} in additive map `{rel_str}` (already listed in manifest `skipped`)",
                record.id
            ),
        ));
    }

    // If this map ID was previously declared as an unpacked warp target, remove
    // it from `unpacked_warp_targets` now that it is packed.
    if let Some(unpacked) = manifest_obj
        .get_mut("unpacked_warp_targets")
        .and_then(Value::as_array_mut)
    {
        unpacked.retain(|entry| entry.get("id").and_then(Value::as_u64) != Some(map_id_u64));
    }

    let new_entry = MapEntry {
        id: record.id,
        symbol: record.symbol.clone(),
        json: rel_str.to_owned(),
        png: record.png.clone(),
        json_sha256: None,
        png_sha256: None,
        width_cells: record.dimensions.width_cells,
        height_cells: record.dimensions.height_cells,
        width_pixels: record.dimensions.width_pixels,
        height_pixels: record.dimensions.height_pixels,
    };
    let entry_val = serde_json::to_value(&new_entry).map_err(|error| {
        ModError::new(
            mod_id,
            patch_label,
            format!("could not serialize manifest MapEntry: {error}"),
        )
    })?;

    let maps = manifest_obj
        .get_mut("maps")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| {
            ModError::new(
                mod_id,
                "manifest.json",
                "manifest.json `maps` must be an array",
            )
        })?;
    maps.push(entry_val);
    let new_count = maps.len();
    if manifest_obj.contains_key("map_count") {
        manifest_obj.insert("map_count".to_owned(), json!(new_count));
    }

    patched.insert(rel_str.to_owned(), map_json);
    overlay
        .added_maps
        .insert(rel_str.to_owned(), mod_id.to_owned());
    overlay
        .provenance
        .insert(rel_str.to_owned(), mod_id.to_owned());
    Ok(())
}
