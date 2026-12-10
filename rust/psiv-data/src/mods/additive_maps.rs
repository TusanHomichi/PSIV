//! PSIV's additive maps and total-conversion roots: a mod may create a new
//! map (`patches/maps/<id>_<symbol>.json`), which is registered into the
//! overlaid `manifest.json`, and an isolated total conversion must supply
//! every core pack file.

use super::tables::MAPS_JSON;
use super::{ModError, PackOverlay, schema_check};
use crate::manifest::{Manifest, MapEntry};
use crate::map::MapRecord;
use kit_pack::{NewFile, NewFileLayer};
use serde::Deserialize as _;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;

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

/// Whether a patch file with no table under it is a new map. A total
/// conversion registers one only once its own `manifest.json` is loaded.
pub(super) fn claims_new_map(
    rel_file: &str,
    layer: NewFileLayer,
    patched: &BTreeMap<String, Value>,
) -> bool {
    MAPS_JSON.matches(rel_file)
        && (layer == NewFileLayer::Standard || patched.contains_key("manifest.json"))
}

/// Validates that an isolated total-conversion virtual pack supplies all
/// required pack roots (`manifest.json`, maps, core tables, sprites) with crisp
/// actionable errors before full schema loading runs.
pub(super) fn validate_tc_required_roots(overlay: &PackOverlay) -> Result<(), ModError> {
    if !overlay.is_isolated_from_base() {
        return Ok(());
    }
    let tc_mod_id = overlay
        .active_mods()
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
/// into the overlaid `manifest.json` in memory.
pub(super) fn register_additive_mod_map(new_file: NewFile<'_>) -> Result<(), ModError> {
    let NewFile {
        rel_file: rel_str,
        label: patch_label,
        mod_id,
        json: map_json,
        base_pack,
        patched,
    } = new_file;
    schema_check::validate_new_map_record(rel_str, map_json)
        .map_err(|detail| ModError::new(mod_id, patch_label, detail))?;

    let record: MapRecord = MapRecord::deserialize(map_json).map_err(|error| {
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
    Ok(())
}
