//! Importing edited Tiled `.tmj` 1.10 maps back into shareable zero-ROM PSIV sparse patches.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use crate::collision::CollisionType;
use crate::ids::MapId;
use crate::manifest::Manifest;
use crate::map::{COLLISION_CELL_PIXELS, InteractionArea, MapRecord, Npc, Treasure, Warp};
use crate::mods::mod_engine;
use kit_pack::MOD_PATCHES_DIR;

use super::objects::{
    parse_interactions_layer, parse_npcs_layer, parse_treasures_layer, parse_warps_layer,
};
use super::{
    COLLISION_FIRST_GID, COLLISION_TILESET_NAME, TILED_FLIP_ALL, TiledError, TiledLayer,
    TiledLayerData, TiledMap, get_str_prop, get_u16_prop, stem_from_map_json_path,
};

/// Result of importing a Tiled `.tmj` document against a base pack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedMapPatch {
    /// Target map ID.
    pub map_id: MapId,
    /// Pack map stem (`"010_SandboxTown"`, `"010_Piata"`, ...).
    pub pack_stem: String,
    /// Pack-relative JSON path (`"maps/010_SandboxTown.json"`).
    pub rel_path: String,
    /// Minimal shareable sparse patch JSON, or `None` when the `.tmj` matches the base map.
    pub patch: Option<Value>,
    /// Number of changed collision cells.
    pub collision_edits: usize,
    /// Number of edited, added, or deleted NPC records.
    pub npc_edits: usize,
    /// Number of edited, added, or deleted warp records.
    pub warp_edits: usize,
    /// Number of edited, added, or deleted treasure chest records.
    pub treasure_edits: usize,
    /// Number of edited interaction area records.
    pub interaction_edits: usize,
}

/// Validates a parsed [`TiledMap`] against `base_pack` and computes a shareable
/// zero-ROM sparse delta patch (`collision.rows.cells` + ID-keyed object diffs /
/// `"$add"` / `"$delete"`).
pub fn import_tmj_to_patch(
    base_pack: &Path,
    tiled: &TiledMap,
) -> Result<ImportedMapPatch, TiledError> {
    validate_tiled_header(tiled)?;

    let (manifest, entry_idx, pack_stem, rel_path) = resolve_target_map(base_pack, tiled)?;
    let entry = &manifest.maps[entry_idx];
    let base_map_path = base_pack.join(&rel_path);
    let base_text =
        fs::read_to_string(&base_map_path).map_err(|e| TiledError::io(&base_map_path, e))?;
    let base_json: Value =
        serde_json::from_str(&base_text).map_err(|e| TiledError::json(&rel_path, e))?;
    let base_record: MapRecord =
        serde_json::from_value(base_json.clone()).map_err(|e| TiledError::json(&rel_path, e))?;

    if tiled.width != base_record.dimensions.width_cells
        || tiled.height != base_record.dimensions.height_cells
    {
        return Err(TiledError::InvalidHeader(format!(
            "map `{pack_stem}` dimensions {}x{} in .tmj do not match base pack {}x{}",
            tiled.width,
            tiled.height,
            base_record.dimensions.width_cells,
            base_record.dimensions.height_cells
        )));
    }

    let collision_firstgid = resolve_collision_firstgid(tiled)?;

    let mut flat_layers = Vec::new();
    flatten_layers(&tiled.layers, &mut flat_layers);

    let mut collision_cells: Option<Vec<u8>> = None;
    let mut warps_layer: Option<&TiledLayer> = None;
    let mut npcs_layer: Option<&TiledLayer> = None;
    let mut chests_layer: Option<&TiledLayer> = None;
    let mut interactions_layer: Option<&TiledLayer> = None;

    for layer in flat_layers {
        match layer.layer_type.as_str() {
            "imagelayer" => continue,
            "tilelayer" => {
                if layer.name == "collision" || has_role(layer, "collision") {
                    if collision_cells.is_some() {
                        return Err(TiledError::InvalidCollision(
                            "duplicate `collision` tilelayer".to_owned(),
                        ));
                    }
                    collision_cells = Some(parse_collision_layer(
                        layer,
                        tiled.width,
                        tiled.height,
                        collision_firstgid,
                    )?);
                }
            }
            "objectgroup" => match layer_role(layer) {
                "warps" => assign_unique_layer(&mut warps_layer, layer, "warps")?,
                "npcs" => assign_unique_layer(&mut npcs_layer, layer, "npcs")?,
                "treasure_chests" => {
                    assign_unique_layer(&mut chests_layer, layer, "treasure_chests")?;
                }
                "interaction_areas" => {
                    assign_unique_layer(&mut interactions_layer, layer, "interaction_areas")?;
                }
                _ => {}
            },
            other => {
                return Err(TiledError::InvalidHeader(format!(
                    "unsupported layer type `{other}` on layer `{}`",
                    layer.name
                )));
            }
        }
    }

    let mut patch_root = Map::new();

    // 1. Sparse collision cell delta.
    let mut collision_edits = 0_usize;
    if let Some(new_codes) = collision_cells {
        let width = tiled.width as usize;
        let mut cell_tuples = Vec::new();
        for (idx, (&base_cell, &new_code)) in base_record
            .collision
            .grid
            .cells()
            .iter()
            .zip(new_codes.iter())
            .enumerate()
        {
            if base_cell.code() != new_code {
                let row = idx / width;
                let col = idx % width;
                cell_tuples.push(json!([row, col, new_code]));
            }
        }
        collision_edits = cell_tuples.len();
        if !cell_tuples.is_empty() {
            patch_root.insert(
                "collision".to_owned(),
                json!({ "rows": { "cells": cell_tuples } }),
            );
        }
    }

    // 2. Sparse keyed object diffs ($add / $delete / field edits).
    let mut npc_edits = 0_usize;
    if let Some(layer) = npcs_layer {
        let parsed = parse_npcs_layer(layer, &base_record)?;
        let spec = TablePatchTarget {
            table_name: "npcs",
            rel_path: &rel_path,
            base_json_arr: base_json.get("npcs").and_then(Value::as_array),
            allow_add_delete: true,
        };
        let (table_patch, count) = build_keyed_table_patch(
            &spec,
            &base_record.npcs,
            &parsed,
            |n| n.index,
            update_npc_json,
        )?;
        npc_edits = count;
        if let Some(p) = table_patch {
            patch_root.insert("npcs".to_owned(), p);
        }
    }

    let mut warp_edits = 0_usize;
    if let Some(layer) = warps_layer {
        let parsed = parse_warps_layer(layer, &base_record)?;
        let spec = TablePatchTarget {
            table_name: "warps",
            rel_path: &rel_path,
            base_json_arr: base_json.get("warps").and_then(Value::as_array),
            allow_add_delete: true,
        };
        let (table_patch, count) = build_keyed_table_patch(
            &spec,
            &base_record.warps,
            &parsed,
            |w| w.index,
            update_warp_json,
        )?;
        warp_edits = count;
        if let Some(p) = table_patch {
            patch_root.insert("warps".to_owned(), p);
        }
    }

    let mut treasure_edits = 0_usize;
    if let Some(layer) = chests_layer {
        let parsed = parse_treasures_layer(layer, &base_record)?;
        let spec = TablePatchTarget {
            table_name: "treasure_chests",
            rel_path: &rel_path,
            base_json_arr: base_json.get("treasure_chests").and_then(Value::as_array),
            allow_add_delete: true,
        };
        let (table_patch, count) = build_keyed_table_patch(
            &spec,
            &base_record.treasure_chests,
            &parsed,
            |t| t.index,
            update_treasure_json,
        )?;
        treasure_edits = count;
        if let Some(p) = table_patch {
            patch_root.insert("treasure_chests".to_owned(), p);
        }
    }

    let mut interaction_edits = 0_usize;
    if let Some(layer) = interactions_layer {
        let parsed = parse_interactions_layer(layer, &base_record)?;
        let spec = TablePatchTarget {
            table_name: "interaction_areas",
            rel_path: &rel_path,
            base_json_arr: base_json.get("interaction_areas").and_then(Value::as_array),
            allow_add_delete: false,
        };
        let (table_patch, count) = build_keyed_table_patch(
            &spec,
            &base_record.interaction_areas,
            &parsed,
            |a| a.index,
            update_interaction_json,
        )?;
        interaction_edits = count;
        if let Some(p) = table_patch {
            patch_root.insert("interaction_areas".to_owned(), p);
        }
    }

    let patch = if patch_root.is_empty() {
        None
    } else {
        let patch_value = Value::Object(patch_root);
        // Self-check: verify the emitted sparse patch applies cleanly via `psiv_data::mods`
        // and deserializes back to a valid `MapRecord`.
        let mut verify_json = base_json;
        mod_engine()
            .apply_json_patch(&mut verify_json, &patch_value, &rel_path)
            .map_err(TiledError::Patch)?;
        let _: MapRecord = serde_json::from_value(verify_json)
            .map_err(|e| TiledError::Patch(format!("patched map record invalid: {e}")))?;
        Some(patch_value)
    };

    Ok(ImportedMapPatch {
        map_id: entry.id,
        pack_stem,
        rel_path,
        patch,
        collision_edits,
        npc_edits,
        warp_edits,
        treasure_edits,
        interaction_edits,
    })
}

/// Writes an [`ImportedMapPatch`] into `<mod-dir>/patches/maps/<stem>.json`.
///
/// Returns `Ok(None)` without creating a file when `imported.patch` is `None`.
pub fn write_imported_map_patch(
    mod_dir: &Path,
    imported: &ImportedMapPatch,
) -> Result<Option<PathBuf>, TiledError> {
    let Some(patch) = &imported.patch else {
        return Ok(None);
    };
    let dst = mod_dir.join(MOD_PATCHES_DIR).join(&imported.rel_path);
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent).map_err(|e| TiledError::io(parent, e))?;
    }
    let mut pretty =
        serde_json::to_string_pretty(patch).map_err(|e| TiledError::json(&imported.rel_path, e))?;
    pretty.push('\n');
    fs::write(&dst, pretty).map_err(|e| TiledError::io(&dst, e))?;
    Ok(Some(dst))
}

fn assign_unique_layer<'a>(
    slot: &mut Option<&'a TiledLayer>,
    layer: &'a TiledLayer,
    name: &str,
) -> Result<(), TiledError> {
    if slot.replace(layer).is_some() {
        return Err(TiledError::object(name, "<layer>", "duplicate layer"));
    }
    Ok(())
}

fn validate_tiled_header(tiled: &TiledMap) -> Result<(), TiledError> {
    if tiled.infinite {
        return Err(TiledError::InvalidHeader(
            "infinite Tiled maps are not supported".to_owned(),
        ));
    }
    if tiled.orientation != "orthogonal" {
        return Err(TiledError::InvalidHeader(format!(
            "unsupported orientation `{}` (expected `orthogonal`)",
            tiled.orientation
        )));
    }
    if tiled.tilewidth != COLLISION_CELL_PIXELS || tiled.tileheight != COLLISION_CELL_PIXELS {
        return Err(TiledError::InvalidHeader(format!(
            "unsupported tile size {}x{} (PSIV collision cells are {COLLISION_CELL_PIXELS}x{COLLISION_CELL_PIXELS}px)",
            tiled.tilewidth, tiled.tileheight
        )));
    }
    if tiled.width == 0 || tiled.height == 0 {
        return Err(TiledError::InvalidHeader(
            "map width and height must be >= 1".to_owned(),
        ));
    }
    Ok(())
}

fn resolve_target_map(
    base_pack: &Path,
    tiled: &TiledMap,
) -> Result<(Manifest, usize, String, String), TiledError> {
    let manifest_path = base_pack.join("manifest.json");
    let manifest_text =
        fs::read_to_string(&manifest_path).map_err(|e| TiledError::io(&manifest_path, e))?;
    let manifest: Manifest =
        serde_json::from_str(&manifest_text).map_err(|e| TiledError::json("manifest.json", e))?;

    let pack_stem_prop =
        get_str_prop(&tiled.properties, "pack_stem", "map").map_err(TiledError::InvalidHeader)?;
    let map_id_prop =
        get_u16_prop(&tiled.properties, "map_id", "map").map_err(TiledError::InvalidHeader)?;
    let symbol_prop =
        get_str_prop(&tiled.properties, "symbol", "map").map_err(TiledError::InvalidHeader)?;

    if pack_stem_prop.is_none() && map_id_prop.is_none() && symbol_prop.is_none() {
        return Err(TiledError::InvalidHeader(
            "missing map metadata: expected `pack_stem` or `map_id` property".to_owned(),
        ));
    }

    let found = manifest.maps.iter().enumerate().find(|(_, entry)| {
        let stem = stem_from_map_json_path(&entry.json);
        if let Some(target_stem) = &pack_stem_prop
            && !stem.eq_ignore_ascii_case(target_stem)
        {
            return false;
        }
        if let Some(target_id) = map_id_prop
            && entry.id != MapId(target_id)
        {
            return false;
        }
        if pack_stem_prop.is_none()
            && map_id_prop.is_none()
            && let Some(sym) = &symbol_prop
        {
            return entry
                .symbol
                .as_deref()
                .is_some_and(|s| s.eq_ignore_ascii_case(sym));
        }
        true
    });

    let Some((idx, entry)) = found else {
        let label = pack_stem_prop
            .or_else(|| map_id_prop.map(|id| format!("0x{id:03X}")))
            .or(symbol_prop)
            .unwrap_or_else(|| "<unspecified>".to_owned());
        return Err(TiledError::MapNotFound(label));
    };

    let stem = stem_from_map_json_path(&entry.json);
    let rel = entry.json.clone();
    Ok((manifest, idx, stem, rel))
}

fn resolve_collision_firstgid(tiled: &TiledMap) -> Result<u32, TiledError> {
    if tiled.tilesets.is_empty() {
        return Ok(COLLISION_FIRST_GID);
    }
    for ts in &tiled.tilesets {
        if let Some(source) = &ts.source {
            return Err(TiledError::InvalidHeader(format!(
                "external tileset `{source}` is not supported; embed `{COLLISION_TILESET_NAME}`"
            )));
        }
        if ts.firstgid == 0 {
            return Err(TiledError::InvalidHeader(format!(
                "tileset `{}` has invalid firstgid 0",
                ts.name
            )));
        }
    }
    let collision_ts = tiled
        .tilesets
        .iter()
        .find(|ts| {
            ts.name == COLLISION_TILESET_NAME
                || get_str_prop(&ts.properties, "psiv_role", "tileset")
                    .ok()
                    .flatten()
                    .as_deref()
                    == Some("collision_tileset")
        })
        .unwrap_or(&tiled.tilesets[0]);
    Ok(collision_ts.firstgid)
}

fn flatten_layers<'a>(layers: &'a [TiledLayer], out: &mut Vec<&'a TiledLayer>) {
    for layer in layers {
        if layer.layer_type == "group" {
            flatten_layers(&layer.layers, out);
        } else {
            out.push(layer);
        }
    }
}

fn layer_role(layer: &TiledLayer) -> &str {
    layer
        .properties
        .iter()
        .find(|p| p.name == "psiv_role")
        .and_then(|p| p.value.as_str())
        .unwrap_or(layer.name.as_str())
}

fn has_role(layer: &TiledLayer, expected: &str) -> bool {
    layer_role(layer) == expected
}

fn parse_collision_layer(
    layer: &TiledLayer,
    map_w: u32,
    map_h: u32,
    firstgid: u32,
) -> Result<Vec<u8>, TiledError> {
    if let Some(enc) = layer.encoding.as_deref()
        && enc != "csv"
    {
        return Err(TiledError::InvalidCollision(format!(
            "unsupported encoding `{enc}` (use JSON array or `csv`)"
        )));
    }
    if let Some(comp) = layer.compression.as_deref()
        && !comp.is_empty()
    {
        return Err(TiledError::InvalidCollision(format!(
            "unsupported compression `{comp}` (disable tile compression in Tiled)"
        )));
    }
    if let Some(w) = layer.width
        && w != map_w
    {
        return Err(TiledError::InvalidCollision(format!(
            "collision layer width {w} does not match map width {map_w}"
        )));
    }
    if let Some(h) = layer.height
        && h != map_h
    {
        return Err(TiledError::InvalidCollision(format!(
            "collision layer height {h} does not match map height {map_h}"
        )));
    }

    let expected = (map_w as usize)
        .checked_mul(map_h as usize)
        .ok_or_else(|| TiledError::InvalidCollision("map dimensions overflow usize".to_owned()))?;
    let payload = layer
        .data
        .as_ref()
        .ok_or_else(|| TiledError::InvalidCollision("missing `data` payload".to_owned()))?;

    let gids: Cow<'_, [u32]> = match payload {
        TiledLayerData::Array(arr) => Cow::Borrowed(arr.as_slice()),
        TiledLayerData::Encoded(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                Cow::Owned(Vec::new())
            } else {
                let mut parsed = Vec::with_capacity(expected);
                for token in trimmed.split(',') {
                    let g: u32 = token.trim().parse().map_err(|_| {
                        TiledError::InvalidCollision(format!(
                            "invalid CSV tile GID {:?}",
                            token.trim()
                        ))
                    })?;
                    parsed.push(g);
                }
                Cow::Owned(parsed)
            }
        }
    };

    if gids.len() != expected {
        return Err(TiledError::InvalidCollision(format!(
            "collision data length {} does not match {}x{} ({expected})",
            gids.len(),
            map_w,
            map_h
        )));
    }

    let max_gid = firstgid.saturating_add(15);
    let mut codes = Vec::with_capacity(expected);
    for (idx, &raw_gid) in gids.iter().enumerate() {
        let row = idx / (map_w as usize);
        let col = idx % (map_w as usize);
        if raw_gid & TILED_FLIP_ALL != 0 {
            return Err(TiledError::InvalidCollision(format!(
                "cell ({col}, {row}) has unsupported tile flip flags on GID {raw_gid:#x}"
            )));
        }
        if raw_gid < firstgid || raw_gid > max_gid {
            return Err(TiledError::InvalidCollision(format!(
                "cell ({col}, {row}) has GID {raw_gid}, expected {firstgid}..={max_gid} (collision codes 0..=15)"
            )));
        }
        let code = (raw_gid - firstgid) as u8;
        let _ = CollisionType::try_from(code)
            .map_err(|e| TiledError::InvalidCollision(format!("cell ({col}, {row}): {e}")))?;
        codes.push(code);
    }
    Ok(codes)
}

struct TablePatchTarget<'a> {
    table_name: &'a str,
    rel_path: &'a str,
    base_json_arr: Option<&'a Vec<Value>>,
    allow_add_delete: bool,
}

fn build_keyed_table_patch<T, FKey, FUpdate>(
    target: &TablePatchTarget<'_>,
    base_typed: &[T],
    edited_typed: &[T],
    key_of: FKey,
    update_existing: FUpdate,
) -> Result<(Option<Value>, usize), TiledError>
where
    T: serde::Serialize + PartialEq,
    FKey: Fn(&T) -> u32,
    FUpdate: Fn(&mut Value, &T, &T) -> Result<(), TiledError>,
{
    let table_name = target.table_name;
    let base_arr = target.base_json_arr.map(Vec::as_slice).unwrap_or(&[]);
    let mut base_pos_by_key: BTreeMap<u32, usize> = BTreeMap::new();
    for (pos, rec) in base_typed.iter().enumerate() {
        base_pos_by_key.insert(key_of(rec), pos);
    }

    let mut patch_map = Map::new();
    let mut seen_base_keys = BTreeSet::new();
    let mut added = Vec::new();
    let mut edit_count = 0_usize;

    for edited in edited_typed {
        let key = key_of(edited);
        if let Some(&pos) = base_pos_by_key.get(&key) {
            seen_base_keys.insert(key);
            let base_rec = &base_typed[pos];
            if base_rec != edited {
                let base_entry_json = base_arr.get(pos).ok_or_else(|| {
                    TiledError::Patch(format!(
                        "{table_name}: base JSON missing position {pos} for index {key}"
                    ))
                })?;
                let mut edited_entry_json = base_entry_json.clone();
                update_existing(&mut edited_entry_json, base_rec, edited)?;
                if let Some(entry_diff) = mod_engine()
                    .diff_json(base_entry_json, &edited_entry_json, target.rel_path)
                    .map_err(TiledError::Patch)?
                {
                    patch_map.insert(key.to_string(), entry_diff);
                    edit_count += 1;
                }
            }
        } else {
            if !target.allow_add_delete {
                return Err(TiledError::Patch(format!(
                    "{table_name}: adding new record index {key} is not supported for this table"
                )));
            }
            added.push(edited);
        }
    }

    let mut deleted_positions = Vec::new();
    let mut deleted_keys = Vec::new();
    for (pos, rec) in base_typed.iter().enumerate() {
        let key = key_of(rec);
        if !seen_base_keys.contains(&key) {
            if !target.allow_add_delete {
                return Err(TiledError::Patch(format!(
                    "{table_name}: deleting record index {key} is not supported for this table"
                )));
            }
            deleted_positions.push(pos);
            deleted_keys.push(key);
        }
    }

    if !deleted_positions.is_empty() {
        let tail_start = base_typed.len() - deleted_positions.len();
        deleted_positions.sort_unstable();
        if !deleted_positions
            .iter()
            .copied()
            .eq(tail_start..base_typed.len())
        {
            return Err(TiledError::Patch(format!(
                "{table_name}: deleting non-tail indices {deleted_keys:?} is unsupported; \
                 only contiguous tail deletions ending at index {} preserve dense record indices",
                base_typed.len() - 1
            )));
        }
        edit_count += deleted_keys.len();
        patch_map.insert(
            "$delete".to_owned(),
            Value::Array(deleted_keys.into_iter().map(Value::from).collect()),
        );
    }

    if !added.is_empty() {
        let surviving_len = base_typed.len() - deleted_positions.len();
        added.sort_by_key(|rec| key_of(rec));
        let mut add_values = Vec::with_capacity(added.len());
        for (offset, rec) in added.into_iter().enumerate() {
            let expected = (surviving_len + offset) as u32;
            let actual = key_of(rec);
            if actual != expected {
                return Err(TiledError::Patch(format!(
                    "{table_name}: newly added record must carry dense positional index={expected}, got index={actual}"
                )));
            }
            let val = serde_json::to_value(rec)
                .map_err(|e| TiledError::json(format!("{table_name}[{actual}]"), e))?;
            add_values.push(val);
            edit_count += 1;
        }
        patch_map.insert("$add".to_owned(), Value::Array(add_values));
    }

    if patch_map.is_empty() {
        Ok((None, 0))
    } else {
        Ok((Some(Value::Object(patch_map)), edit_count))
    }
}

fn set_opt_field<T: serde::Serialize>(
    obj: &mut Map<String, Value>,
    key: &str,
    val: &Option<T>,
) -> Result<(), TiledError> {
    match val {
        Some(v) => {
            obj.insert(
                key.to_owned(),
                serde_json::to_value(v).map_err(|e| TiledError::json(key, e))?,
            );
        }
        None => {
            if obj.contains_key(key) {
                obj.insert(key.to_owned(), Value::Null);
            }
        }
    }
    Ok(())
}

fn update_npc_json(dst: &mut Value, base: &Npc, edited: &Npc) -> Result<(), TiledError> {
    let obj = dst
        .as_object_mut()
        .ok_or_else(|| TiledError::Patch("npc entry must be an object".to_owned()))?;
    if edited.record_offset != base.record_offset {
        obj.insert("record_offset".to_owned(), json!(edited.record_offset));
    }
    if edited.object_id != base.object_id {
        obj.insert("object_id".to_owned(), json!(edited.object_id));
    }
    if edited.symbol != base.symbol {
        set_opt_field(obj, "symbol", &edited.symbol)?;
    }
    if edited.x_pixels != base.x_pixels {
        obj.insert("x_pixels".to_owned(), json!(edited.x_pixels));
    }
    if edited.y_pixels != base.y_pixels {
        obj.insert("y_pixels".to_owned(), json!(edited.y_pixels));
    }
    if edited.x_cell != base.x_cell {
        obj.insert("x_cell".to_owned(), json!(edited.x_cell));
    }
    if edited.y_cell != base.y_cell {
        obj.insert("y_cell".to_owned(), json!(edited.y_cell));
    }
    if edited.facing != base.facing {
        obj.insert(
            "facing".to_owned(),
            serde_json::to_value(&edited.facing).map_err(|e| TiledError::json("facing", e))?,
        );
    }
    if edited.dialogue_id != base.dialogue_id {
        obj.insert("dialogue_id".to_owned(), json!(edited.dialogue_id));
    }
    if edited.sprite != base.sprite {
        set_opt_field(obj, "sprite", &edited.sprite)?;
    }
    if edited.sprite_reason != base.sprite_reason {
        set_opt_field(obj, "sprite_reason", &edited.sprite_reason)?;
    }
    if edited.art_tile != base.art_tile {
        obj.insert("art_tile".to_owned(), json!(edited.art_tile));
    }
    if edited.interactable != base.interactable {
        obj.insert("interactable".to_owned(), json!(edited.interactable));
    }
    if edited.camera_bypass != base.camera_bypass {
        obj.insert("camera_bypass".to_owned(), json!(edited.camera_bypass));
    }
    if edited.on_talk_event != base.on_talk_event {
        set_opt_field(obj, "on_talk_event", &edited.on_talk_event)?;
    }
    Ok(())
}

fn update_warp_json(dst: &mut Value, base: &Warp, edited: &Warp) -> Result<(), TiledError> {
    let obj = dst
        .as_object_mut()
        .ok_or_else(|| TiledError::Patch("warp entry must be an object".to_owned()))?;
    if edited.table != base.table {
        obj.insert("table".to_owned(), json!(u8::from(edited.table)));
    }
    if edited.trigger != base.trigger {
        obj.insert("trigger".to_owned(), json!(edited.trigger));
    }
    if edited.record_offset != base.record_offset {
        obj.insert("record_offset".to_owned(), json!(edited.record_offset));
    }
    if edited.range != base.range {
        obj.insert(
            "range".to_owned(),
            serde_json::to_value(&edited.range).map_err(|e| TiledError::json("range", e))?,
        );
    }
    if edited.source != base.source {
        obj.insert(
            "source".to_owned(),
            serde_json::to_value(edited.source).map_err(|e| TiledError::json("source", e))?,
        );
    }
    if edited.rect != base.rect {
        obj.insert(
            "rect".to_owned(),
            serde_json::to_value(edited.rect).map_err(|e| TiledError::json("rect", e))?,
        );
    }
    if edited.target != base.target {
        if let Some(target_obj) = obj.get_mut("target").and_then(Value::as_object_mut) {
            if edited.target.id != base.target.id {
                target_obj.insert("id".to_owned(), json!(edited.target.id.0));
            }
            if edited.target.symbol != base.target.symbol {
                set_opt_field(target_obj, "symbol", &edited.target.symbol)?;
            }
        } else {
            obj.insert(
                "target".to_owned(),
                serde_json::to_value(&edited.target).map_err(|e| TiledError::json("target", e))?,
            );
        }
    }
    if edited.destination != base.destination {
        obj.insert(
            "destination".to_owned(),
            serde_json::to_value(edited.destination)
                .map_err(|e| TiledError::json("destination", e))?,
        );
    }
    if edited.facing != base.facing {
        obj.insert(
            "facing".to_owned(),
            serde_json::to_value(&edited.facing).map_err(|e| TiledError::json("facing", e))?,
        );
    }
    if edited.character_alignment != base.character_alignment {
        obj.insert(
            "character_alignment".to_owned(),
            json!(edited.character_alignment),
        );
    }
    Ok(())
}

fn update_treasure_json(
    dst: &mut Value,
    base: &Treasure,
    edited: &Treasure,
) -> Result<(), TiledError> {
    let obj = dst
        .as_object_mut()
        .ok_or_else(|| TiledError::Patch("treasure entry must be an object".to_owned()))?;
    if edited.record_offset != base.record_offset {
        obj.insert("record_offset".to_owned(), json!(edited.record_offset));
    }
    if edited.x_cell != base.x_cell {
        obj.insert("x_cell".to_owned(), json!(edited.x_cell));
    }
    if edited.y_cell != base.y_cell {
        obj.insert("y_cell".to_owned(), json!(edited.y_cell));
    }
    if edited.x_pixels != base.x_pixels {
        obj.insert("x_pixels".to_owned(), json!(edited.x_pixels));
    }
    if edited.y_pixels != base.y_pixels {
        obj.insert("y_pixels".to_owned(), json!(edited.y_pixels));
    }
    if edited.white_chest != base.white_chest {
        obj.insert("white_chest".to_owned(), json!(edited.white_chest));
    }
    if edited.object_symbol != base.object_symbol {
        set_opt_field(obj, "object_symbol", &edited.object_symbol)?;
    }
    if edited.sprite != base.sprite {
        set_opt_field(obj, "sprite", &edited.sprite)?;
    }
    if edited.contents_type != base.contents_type {
        obj.insert(
            "contents_type".to_owned(),
            serde_json::to_value(edited.contents_type)
                .map_err(|e| TiledError::json("contents_type", e))?,
        );
    }
    if edited.item_id != base.item_id {
        set_opt_field(obj, "item_id", &edited.item_id)?;
    }
    if edited.item_symbol != base.item_symbol {
        set_opt_field(obj, "item_symbol", &edited.item_symbol)?;
    }
    if edited.meseta != base.meseta {
        set_opt_field(obj, "meseta", &edited.meseta)?;
    }
    if edited.chest_flag != base.chest_flag {
        obj.insert("chest_flag".to_owned(), json!(edited.chest_flag));
    }
    Ok(())
}

fn update_interaction_json(
    dst: &mut Value,
    base: &InteractionArea,
    edited: &InteractionArea,
) -> Result<(), TiledError> {
    let obj = dst
        .as_object_mut()
        .ok_or_else(|| TiledError::Patch("interaction entry must be an object".to_owned()))?;
    if edited.record_offset != base.record_offset {
        obj.insert("record_offset".to_owned(), json!(edited.record_offset));
    }
    if edited.range != base.range {
        obj.insert(
            "range".to_owned(),
            serde_json::to_value(&edited.range).map_err(|e| TiledError::json("range", e))?,
        );
    }
    if edited.source != base.source {
        obj.insert(
            "source".to_owned(),
            serde_json::to_value(edited.source).map_err(|e| TiledError::json("source", e))?,
        );
    }
    if edited.rect != base.rect {
        obj.insert(
            "rect".to_owned(),
            serde_json::to_value(edited.rect).map_err(|e| TiledError::json("rect", e))?,
        );
    }
    if edited.flag_type != base.flag_type {
        obj.insert(
            "flag_type".to_owned(),
            serde_json::to_value(&edited.flag_type)
                .map_err(|e| TiledError::json("flag_type", e))?,
        );
    }
    if edited.flag != base.flag {
        obj.insert("flag".to_owned(), json!(edited.flag));
    }
    if edited.interaction_type != base.interaction_type {
        obj.insert(
            "interaction_type".to_owned(),
            json!(edited.interaction_type),
        );
    }
    if edited.parameter != base.parameter {
        obj.insert("parameter".to_owned(), json!(edited.parameter));
    }
    if edited.event_index != base.event_index {
        set_opt_field(obj, "event_index", &edited.event_index)?;
    }
    Ok(())
}
