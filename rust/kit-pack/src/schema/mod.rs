//! Turning `schemars` schemas of a game's table types into JSON Schemas
//! (Draft 2020-12) for mod patches: sparse ID-keyed edits, `"$add"`/`"$delete"`
//! lists, sparse cell grids, nullable defaults, and complete records.
//!
//! A game generates each table type's root schema with `schemars`, then calls
//! [`transform_sparse`] (patch files) or [`transform_complete`] (whole records),
//! [`attach_defs`] and [`canonicalize_json`]. Shorthand properties enter through
//! [`crate::PackHooks::extend_patch_schema`] and
//! [`crate::PackHooks::adjust_new_record_schema`].

mod keyed;

use crate::engine::ModEngine;
use keyed::build_keyed_array_schema;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// JSON Schema dialect every generated schema declares.
pub const DRAFT_2020_12: &str = "https://json-schema.org/draft/2020-12/schema";

/// Whether `item_schema`'s `key_field` property is an integer (true when absent).
#[must_use]
pub fn key_field_is_integer(item_schema: &Value, key_field: &str) -> bool {
    let Some(prop) = item_schema
        .as_object()
        .and_then(|o| o.get("properties"))
        .and_then(Value::as_object)
        .and_then(|p| p.get(key_field))
        .and_then(Value::as_object)
    else {
        return true;
    };
    match prop.get("type") {
        Some(Value::String(s)) => s == "integer",
        Some(Value::Array(arr)) => arr.iter().any(|v| v.as_str() == Some("integer")),
        _ => false,
    }
}

/// Removes and returns `root`'s `$defs`.
pub fn extract_defs(root: &mut Value) -> Map<String, Value> {
    root.as_object_mut()
        .and_then(|obj| obj.remove("$defs"))
        .and_then(|val| match val {
            Value::Object(map) => Some(map),
            _ => None,
        })
        .unwrap_or_default()
}

/// Stores `out_defs` as `obj`'s `$defs` (when any).
pub fn attach_defs(obj: &mut Map<String, Value>, out_defs: BTreeMap<String, Value>) {
    if !out_defs.is_empty() {
        let mut defs_map = Map::new();
        for (k, v) in out_defs {
            defs_map.insert(k, v);
        }
        obj.insert("$defs".to_owned(), Value::Object(defs_map));
    }
}

/// `node` with its `$ref` replaced by the referenced definition (sibling keys win).
#[must_use]
pub fn resolve_ref<'a>(node: &'a Value, raw_defs: &'a Map<String, Value>) -> Option<Value> {
    let obj = node.as_object()?;
    let ref_str = obj.get("$ref")?.as_str()?;
    let def_name = ref_str.strip_prefix("#/$defs/")?;
    let target = raw_defs.get(def_name)?;
    let mut merged = target.clone();
    if let Some(merged_obj) = merged.as_object_mut() {
        for (k, v) in obj {
            if k != "$ref" {
                merged_obj.insert(k.clone(), v.clone());
            }
        }
    }
    Some(merged)
}

/// Whether `v` is `{"type": "null"}`-shaped.
#[must_use]
pub fn is_null_schema(v: &Value) -> bool {
    v.as_object()
        .and_then(|obj| obj.get("type"))
        .and_then(Value::as_str)
        == Some("null")
}

fn is_array_schema(obj: &Map<String, Value>) -> (bool, bool) {
    match obj.get("type") {
        Some(Value::String(s)) if s == "array" => (true, false),
        Some(Value::Array(arr)) => {
            let has_array = arr.iter().any(|v| v.as_str() == Some("array"));
            let has_null = arr.iter().any(|v| v.as_str() == Some("null"));
            (has_array, has_null)
        }
        _ => (false, false),
    }
}

/// `schema` that also accepts `null`.
#[must_use]
pub fn make_nullable(schema: Value) -> Value {
    match schema {
        Value::Object(mut obj) => {
            if let Some(ty) = obj.get("type").cloned() {
                match ty {
                    Value::String(s) if s == "null" => return Value::Object(obj),
                    Value::String(s)
                        if obj.len() <= 6
                            && !obj.contains_key("oneOf")
                            && !obj.contains_key("anyOf") =>
                    {
                        obj.insert("type".to_owned(), json!([s, "null"]));
                        return Value::Object(obj);
                    }
                    Value::Array(mut arr) => {
                        if !arr.iter().any(|v| v.as_str() == Some("null")) {
                            arr.push(json!("null"));
                            obj.insert("type".to_owned(), Value::Array(arr));
                        }
                        return Value::Object(obj);
                    }
                    _ => {}
                }
            }
            if let Some(any_of) = obj.get_mut("anyOf").and_then(Value::as_array_mut) {
                if !any_of.iter().any(is_null_schema) {
                    any_of.push(json!({"type": "null"}));
                }
                return Value::Object(obj);
            }
            if let Some(one_of) = obj.get_mut("oneOf").and_then(Value::as_array_mut) {
                if !one_of.iter().any(is_null_schema) {
                    one_of.push(json!({"type": "null"}));
                }
                return Value::Object(obj);
            }
            let desc = obj.remove("description");
            let mut wrap = Map::new();
            if let Some(d) = desc {
                wrap.insert("description".to_owned(), d);
            }
            wrap.insert(
                "anyOf".to_owned(),
                json!([Value::Object(obj), {"type": "null"}]),
            );
            Value::Object(wrap)
        }
        other => other,
    }
}

/// Transforms a schema node in **complete-record** mode (used for whole files
/// such as a save profile, additive `"$add"` records, and elements of unkeyed
/// arrays that a patch replaces wholesale). Preserves `required` fields and enforces
/// `additionalProperties: false` on every modeled struct.
pub fn transform_complete(
    node: &Value,
    raw_defs: &Map<String, Value>,
    out_defs: &mut BTreeMap<String, Value>,
    visited: &mut BTreeSet<String>,
) -> Value {
    let Some(obj) = node.as_object() else {
        return node.clone();
    };

    if let Some(ref_str) = obj.get("$ref").and_then(Value::as_str)
        && let Some(def_name) = ref_str.strip_prefix("#/$defs/")
    {
        if !visited.contains(def_name)
            && let Some(def_val) = raw_defs.get(def_name)
        {
            visited.insert(def_name.to_owned());
            let transformed_def = transform_complete(def_val, raw_defs, out_defs, visited);
            out_defs.insert(def_name.to_owned(), transformed_def);
        }
        return node.clone();
    }

    let mut out = obj.clone();
    out.remove("$schema");

    let has_properties = out.get("properties").is_some_and(Value::is_object);
    if let Some(props) = out.get_mut("properties").and_then(Value::as_object_mut) {
        for val in props.values_mut() {
            *val = transform_complete(val, raw_defs, out_defs, visited);
        }
    }
    if has_properties && !out.contains_key("additionalProperties") {
        out.insert("additionalProperties".to_owned(), Value::Bool(false));
    } else if let Some(ap) = out.get_mut("additionalProperties")
        && ap.is_object()
    {
        *ap = transform_complete(ap, raw_defs, out_defs, visited);
    }

    if let Some(items) = out.get_mut("items")
        && items.is_object()
    {
        *items = transform_complete(items, raw_defs, out_defs, visited);
    }
    for kw in ["prefixItems", "anyOf", "oneOf", "allOf"] {
        if let Some(arr) = out.get_mut(kw).and_then(Value::as_array_mut) {
            for item in arr.iter_mut() {
                *item = transform_complete(item, raw_defs, out_defs, visited);
            }
        }
    }
    Value::Object(out)
}

/// Transforms a schema node in **sparse-patch** mode for `patches/<rel_file>`.
pub fn transform_sparse(
    engine: ModEngine<'_>,
    node: &Value,
    rel_file: &str,
    path: &mut Vec<String>,
    raw_defs: &Map<String, Value>,
    out_defs: &mut BTreeMap<String, Value>,
    visited: &mut BTreeSet<String>,
) -> Value {
    if let Some(resolved) = resolve_ref(node, raw_defs) {
        return transform_sparse(
            engine, &resolved, rel_file, path, raw_defs, out_defs, visited,
        );
    }

    let Some(obj) = node.as_object() else {
        return node.clone();
    };

    // Unpack `anyOf: [inner, {"type": "null"}]` (schemars' representation for Option<Struct>).
    if let Some(any_of) = obj.get("anyOf").and_then(Value::as_array)
        && any_of.len() == 2
        && any_of.iter().any(is_null_schema)
    {
        let inner = any_of
            .iter()
            .find(|v| !is_null_schema(v))
            .expect("non-null branch");
        let transformed_inner =
            transform_sparse(engine, inner, rel_file, path, raw_defs, out_defs, visited);
        let mut nullable = make_nullable(transformed_inner);
        if let (Some(desc), Some(m)) = (obj.get("description"), nullable.as_object_mut()) {
            m.entry("description".to_owned())
                .or_insert_with(|| desc.clone());
        }
        return nullable;
    }

    let (keyed_spec, grid_spec, dynamic_map) = {
        let path_refs: Vec<&str> = path.iter().map(String::as_str).collect();
        (
            engine.spec().keyed_array(rel_file, &path_refs),
            engine.spec().cell_grid(rel_file, &path_refs),
            engine.spec().is_dynamic_map(rel_file, &path_refs),
        )
    };

    // 1. Keyed array (the game's keyed-array specs): accepts either ID-keyed object (with optional
    // `"$add"` on additive-capable tables) or edit-only array of keyed partial objects.
    let (is_arr, arr_nullable) = is_array_schema(obj);
    if is_arr {
        if let Some(spec) = keyed_spec {
            return build_keyed_array_schema(
                engine,
                obj,
                arr_nullable,
                rel_file,
                path,
                spec,
                raw_defs,
                out_defs,
                visited,
            );
        }

        if let Some(grid_spec) = grid_spec {
            let max_val = grid_spec.kind.max_value();
            let cell_tuple = json!({
                "type": "array",
                "prefixItems": [
                    { "type": "integer", "minimum": 0 },
                    { "type": "integer", "minimum": 0 },
                    { "type": "integer", "minimum": 0, "maximum": max_val }
                ],
                "minItems": 3,
                "maxItems": 3,
                "items": false
            });
            let cell_object = json!({
                "type": "object",
                "required": ["row", "col", "value"],
                "additionalProperties": false,
                "properties": {
                    "row": { "type": "integer", "minimum": 0 },
                    "col": { "type": "integer", "minimum": 0 },
                    "value": { "type": "integer", "minimum": 0, "maximum": max_val }
                }
            });
            let sparse_grid = json!({
                "type": "object",
                "description": "Sparse cell-level 2D grid patch (`[row, col, value]` tuples or `{\"row\", \"col\", \"value\"}` objects).",
                "required": ["cells"],
                "additionalProperties": false,
                "properties": {
                    "cells": {
                        "type": "array",
                        "items": { "oneOf": [cell_tuple, cell_object] }
                    }
                }
            });
            let wholesale = transform_complete(node, raw_defs, out_defs, visited);
            let mut out = Map::new();
            if let Some(desc) = obj.get("description") {
                out.insert("description".to_owned(), desc.clone());
            }
            out.insert("oneOf".to_owned(), json!([sparse_grid, wholesale]));
            return Value::Object(out);
        }

        // Unkeyed array: replaced wholesale by a patch, so items stay complete.
        return transform_complete(node, raw_defs, out_defs, visited);
    }

    // 2. Internally-tagged enum (`oneOf` of objects with a `const` discriminator):
    // keep each variant's required fields (complete replacement of tagged enum values)
    // with `additionalProperties: false` so `oneOf` stays unambiguous.
    if obj.get("oneOf").is_some_and(Value::is_array) && !obj.contains_key("properties") {
        return transform_complete(node, raw_defs, out_defs, visited);
    }

    let mut out = obj.clone();
    out.remove("$schema");

    // 3. Modeled Rust struct object (`properties` present).
    if let Some(orig_props) = obj.get("properties").and_then(Value::as_object) {
        let orig_required: BTreeSet<&str> = obj
            .get("required")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();

        out.remove("required");
        out.insert("additionalProperties".to_owned(), Value::Bool(false));

        let mut new_props = Map::new();
        for (prop_name, prop_schema) in orig_props {
            path.push(prop_name.clone());
            let mut transformed = transform_sparse(
                engine,
                prop_schema,
                rel_file,
                path,
                raw_defs,
                out_defs,
                visited,
            );
            path.pop();
            if !orig_required.contains(prop_name.as_str()) {
                // `#[serde(default)]` fields may be cleared with `null` in patches (matching `diff_json`).
                transformed = make_nullable(transformed);
            }
            new_props.insert(prop_name.clone(), transformed);
        }

        {
            let path_refs: Vec<&str> = path.iter().map(String::as_str).collect();
            engine
                .hooks()
                .extend_patch_schema(rel_file, &path_refs, &mut new_props, &mut out);
        }
        out.insert("properties".to_owned(), Value::Object(new_props));
        return Value::Object(out);
    }

    // 4. Dynamic `BTreeMap` object (`additionalProperties` is a schema, no `properties`).
    if let Some(ap) = obj.get("additionalProperties")
        && ap.is_object()
    {
        path.push("*".to_owned());
        let mut value_schema =
            transform_sparse(engine, ap, rel_file, path, raw_defs, out_defs, visited);
        path.pop();
        if dynamic_map {
            value_schema = make_nullable(value_schema);
        }
        out.insert("additionalProperties".to_owned(), value_schema);
        return Value::Object(out);
    }

    // 5. Composite or primitive schemas.
    for kw in ["anyOf", "allOf"] {
        if let Some(arr) = out.get_mut(kw).and_then(Value::as_array_mut) {
            for item in arr.iter_mut() {
                *item = transform_sparse(engine, item, rel_file, path, raw_defs, out_defs, visited);
            }
        }
    }
    Value::Object(out)
}

/// Stores `schema` in `out_defs` under `base_key` (or `base_key2`, `3`, ...
/// when another schema holds it) and returns the key used.
pub fn register_named_def(
    out_defs: &mut BTreeMap<String, Value>,
    base_key: &str,
    schema: &Value,
) -> String {
    match out_defs.get(base_key) {
        None => {
            out_defs.insert(base_key.to_owned(), schema.clone());
            base_key.to_owned()
        }
        Some(existing) if existing == schema => base_key.to_owned(),
        Some(_) => {
            let mut idx = 2u32;
            loop {
                let candidate = format!("{base_key}{idx}");
                match out_defs.get(&candidate) {
                    None => {
                        out_defs.insert(candidate.clone(), schema.clone());
                        return candidate;
                    }
                    Some(existing) if existing == schema => return candidate,
                    Some(_) => idx += 1,
                }
            }
        }
    }
}

/// `value` with every object's keys sorted, for byte-stable output.
#[must_use]
pub fn canonicalize_json(value: Value) -> Value {
    match value {
        Value::Object(map) => {
            let sorted: BTreeMap<String, Value> = map
                .into_iter()
                .map(|(k, v)| (k, canonicalize_json(v)))
                .collect();
            let mut out = Map::new();
            for (k, v) in sorted {
                out.insert(k, v);
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.into_iter().map(canonicalize_json).collect()),
        other => other,
    }
}

/// Pretty JSON text of `value`, newline-terminated.
#[must_use]
pub fn format_schema(value: &Value) -> String {
    let mut text = serde_json::to_string_pretty(value).expect("schema JSON serialization");
    text.push('\n');
    text
}
