//! Sparse ID-keyed JSON patching, cell-level grid patching, explicit `"$add"`
//! record creation, and reverse diffing for pack tables.
//!
//! Pack tables store records in arrays keyed by stable IDs (the game's
//! [`crate::KeyedArraySpec`]s) and 2D grids (its [`crate::CellGridSpec`]s).
//! Patching by ID or sparse cell coordinates keeps mods resilient, readable,
//! and free of copied base tables. Game-specific shorthands enter through
//! [`crate::PackHooks::apply_shorthand`] and [`crate::PackHooks::diff_shorthand`].

use crate::counts::{reconcile_counts_after_add, strip_derived_counts_from_diff};
use crate::engine::{ModEngine, RecordLedger};
use crate::grid::{apply_cell_grid_patch, diff_cell_grid};
use crate::hooks::ShorthandSite;
use crate::keyed::{apply_keyed_array, diff_keyed_array, walk_keyed_array_whole_base_arrays};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};

/// Joins `display_path` and `key` with dots, for error messages.
#[must_use]
pub fn format_path(display_path: &[&str], key: &str) -> String {
    if display_path.is_empty() {
        key.to_owned()
    } else {
        format!("{}.{key}", display_path.join("."))
    }
}

/// Per-patch state threaded through [`apply_at_slice`] and [`apply_keyed_array`].
pub(crate) struct ApplyContext<'a> {
    pub(crate) strict_base_keys: bool,
    pub(crate) mod_id: Option<&'a str>,
    pub(crate) ledger: Option<&'a mut RecordLedger>,
    pub(crate) added_tables: BTreeSet<String>,
}

impl<'a> ApplyContext<'a> {
    pub(crate) fn standalone(strict_base_keys: bool) -> Self {
        Self {
            strict_base_keys,
            mod_id: None,
            ledger: None,
            added_tables: BTreeSet::new(),
        }
    }

    pub(crate) fn added_record_owner(
        &self,
        rel_file: &str,
        table_label: &str,
        id_key: &str,
    ) -> Option<&str> {
        self.ledger
            .as_deref()?
            .added_owners
            .get(&(
                rel_file.to_owned(),
                table_label.to_owned(),
                id_key.to_owned(),
            ))
            .map(String::as_str)
    }

    pub(crate) fn record_added(&mut self, rel_file: &str, table_label: &str, id_key: &str) {
        self.added_tables.insert(table_label.to_owned());
        let key = (
            rel_file.to_owned(),
            table_label.to_owned(),
            id_key.to_owned(),
        );
        if let Some(ledger) = self.ledger.as_deref_mut() {
            ledger.deleted.remove(&key);
            if let Some(mod_id) = self.mod_id {
                ledger.added_owners.insert(key, mod_id.to_owned());
            }
        }
    }

    pub(crate) fn record_deleted(&mut self, rel_file: &str, table_label: &str, id_key: &str) {
        self.added_tables.insert(table_label.to_owned());
        let key = (
            rel_file.to_owned(),
            table_label.to_owned(),
            id_key.to_owned(),
        );
        if let Some(ledger) = self.ledger.as_deref_mut() {
            ledger.added_owners.remove(&key);
            if let Some(mod_id) = self.mod_id {
                ledger.deleted.insert(key, mod_id.to_owned());
            }
        }
        self.record_touched(rel_file, table_label, id_key);
    }

    pub(crate) fn record_touched(&mut self, rel_file: &str, table_label: &str, id_key: &str) {
        if let Some(ledger) = self.ledger.as_deref_mut() {
            ledger.touched.insert((
                rel_file.to_owned(),
                table_label.to_owned(),
                id_key.to_owned(),
            ));
        }
    }
}

/// Per-diff state threaded through [`diff_at_slice`] and [`diff_keyed_array`].
pub(crate) struct DiffContext<'a> {
    pub(crate) allow_derived: bool,
    pub(crate) copied_base_arrays: &'a mut Vec<String>,
    pub(crate) added_tables: BTreeSet<String>,
}

pub(crate) fn apply_at_slice(
    engine: ModEngine<'_>,
    base: &mut Value,
    patch: &Value,
    rel_file: &str,
    schema_path: &[&str],
    display_path: &[&str],
    ctx: &mut ApplyContext<'_>,
) -> Result<(), String> {
    if let (Value::Object(base_obj), Value::Object(patch_obj)) = (base as &mut Value, patch) {
        let site = ShorthandSite {
            rel_file,
            schema_path,
            display_path,
        };
        if let Some(consumed) = engine.hooks().apply_shorthand(site, base_obj, patch_obj)? {
            for (k, v) in patch_obj {
                if consumed.contains(&k.as_str()) {
                    continue;
                }
                apply_object_entry(
                    engine,
                    base_obj,
                    k,
                    v,
                    rel_file,
                    schema_path,
                    display_path,
                    ctx,
                )?;
            }
            return Ok(());
        }
    }

    if let (Value::Array(base_arr), Some(spec)) = (
        base as &mut Value,
        engine.spec().keyed_array(rel_file, schema_path),
    ) {
        let _ = apply_keyed_array(
            engine,
            base_arr,
            patch,
            rel_file,
            schema_path,
            display_path,
            spec,
            ctx,
        )?;
        return Ok(());
    }

    if let (Value::Array(base_rows), Some(grid_spec)) = (
        base as &mut Value,
        engine.spec().cell_grid(rel_file, schema_path),
    ) {
        return apply_cell_grid_patch(base_rows, patch, display_path, grid_spec.kind);
    }

    match (base, patch) {
        (Value::Object(base_map), Value::Object(patch_map)) => {
            for (k, v) in patch_map {
                apply_object_entry(
                    engine,
                    base_map,
                    k,
                    v,
                    rel_file,
                    schema_path,
                    display_path,
                    ctx,
                )?;
            }
            reconcile_counts_after_add(
                engine.spec().derived_counts(rel_file, schema_path),
                base_map,
                patch_map,
                display_path,
                &ctx.added_tables,
            );
            Ok(())
        }
        (Value::Array(base_arr), Value::Array(patch_arr)) if ctx.strict_base_keys => {
            validate_replacement_array(
                engine,
                base_arr,
                patch_arr,
                rel_file,
                schema_path,
                display_path,
            )?;
            *base_arr = patch_arr.clone();
            Ok(())
        }
        (target, replacement) => {
            *target = replacement.clone();
            Ok(())
        }
    }
}

/// Recursive key-union schema inferred from existing base JSON values for files
/// the game has no type for.
enum BaseShape {
    Object(BTreeMap<String, BaseShape>),
    Array(Box<BaseShape>),
    Any,
}

impl BaseShape {
    fn merge(&mut self, value: &Value) {
        match value {
            Value::Object(map) => {
                if matches!(self, Self::Any) {
                    *self = Self::Object(BTreeMap::new());
                }
                if let Self::Object(fields) = self {
                    for (k, v) in map {
                        fields.entry(k.clone()).or_insert(Self::Any).merge(v);
                    }
                }
            }
            Value::Array(items) => {
                if matches!(self, Self::Any) {
                    *self = Self::Array(Box::new(Self::Any));
                }
                if let Self::Array(elem) = self {
                    for item in items {
                        elem.merge(item);
                    }
                }
            }
            _ => {}
        }
    }
}

fn validate_replacement_array(
    engine: ModEngine<'_>,
    base_arr: &[Value],
    patch_arr: &[Value],
    rel_file: &str,
    schema_path: &[&str],
    display_path: &[&str],
) -> Result<(), String> {
    let mut elem_shape = BaseShape::Any;
    for item in base_arr {
        elem_shape.merge(item);
    }
    let mut elem_schema: Vec<&str> = schema_path.to_vec();
    elem_schema.push("*");
    let prefix = display_path.join(".");
    for (idx, item) in patch_arr.iter().enumerate() {
        let item_path = if prefix.is_empty() {
            format!("[{idx}]")
        } else {
            format!("{prefix}[{idx}]")
        };
        validate_value_against_shape(
            engine,
            &elem_shape,
            item,
            rel_file,
            &elem_schema,
            &item_path,
        )?;
    }
    Ok(())
}

fn validate_value_against_shape(
    engine: ModEngine<'_>,
    shape: &BaseShape,
    value: &Value,
    rel_file: &str,
    schema_path: &[&str],
    path: &str,
) -> Result<(), String> {
    match (shape, value) {
        (BaseShape::Object(fields), Value::Object(map)) if !fields.is_empty() => {
            if engine.spec().is_dynamic_map(rel_file, schema_path) {
                return Ok(());
            }
            for (k, v) in map {
                let next_path = if path.is_empty() {
                    k.clone()
                } else {
                    format!("{path}.{k}")
                };
                let Some(child_shape) = fields.get(k) else {
                    return Err(format!(
                        "unknown field `{next_path}` (not present in base `{rel_file}`)"
                    ));
                };
                let mut next_schema: Vec<&str> = schema_path.to_vec();
                next_schema.push(k);
                validate_value_against_shape(
                    engine,
                    child_shape,
                    v,
                    rel_file,
                    &next_schema,
                    &next_path,
                )?;
            }
            Ok(())
        }
        (BaseShape::Array(elem_shape), Value::Array(items)) => {
            let mut next_schema: Vec<&str> = schema_path.to_vec();
            next_schema.push("*");
            for (idx, item) in items.iter().enumerate() {
                let next_path = format!("{path}[{idx}]");
                validate_value_against_shape(
                    engine,
                    elem_shape,
                    item,
                    rel_file,
                    &next_schema,
                    &next_path,
                )?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "threads the engine, both trees, the file, both paths and the patch context"
)]
fn apply_object_entry(
    engine: ModEngine<'_>,
    base_map: &mut Map<String, Value>,
    k: &str,
    v: &Value,
    rel_file: &str,
    schema_path: &[&str],
    display_path: &[&str],
    ctx: &mut ApplyContext<'_>,
) -> Result<(), String> {
    let dynamic = engine.spec().is_dynamic_map(rel_file, schema_path);
    if ctx.strict_base_keys && !base_map.contains_key(k) && !dynamic {
        return Err(format!(
            "unknown field `{}` (not present in base `{rel_file}`)",
            format_path(display_path, k)
        ));
    }
    if v.is_null() {
        if dynamic {
            base_map.remove(k);
        } else {
            match base_map.get(k) {
                Some(Value::Null) => {}
                Some(_) => {
                    // Removing an existing non-null key matches `diff_json` encoding omitted
                    // keys as `null` (so `#[serde(default)]` fields revert to default and
                    // `Option<T>` fields become `None`).
                    base_map.remove(k);
                }
                None => {
                    // Keep absent keys as `null` so the schema baseline check still
                    // sees and rejects unknown null-valued keys like `{"HP": null}`.
                    base_map.insert(k.to_owned(), Value::Null);
                }
            }
        }
        return Ok(());
    }
    let mut next_schema: Vec<&str> = schema_path.to_vec();
    next_schema.push(k);
    let mut next_display: Vec<&str> = display_path.to_vec();
    next_display.push(k);
    if !base_map.contains_key(k)
        && v.is_object()
        && engine
            .spec()
            .keyed_array(rel_file, &next_schema)
            .is_some_and(|spec| spec.allow_add)
    {
        base_map.insert(k.to_owned(), Value::Array(Vec::new()));
    }
    if let Some(existing) = base_map.get_mut(k) {
        apply_at_slice(
            engine,
            existing,
            v,
            rel_file,
            &next_schema,
            &next_display,
            ctx,
        )?;
    } else {
        base_map.insert(k.to_owned(), v.clone());
    }
    Ok(())
}

pub(crate) fn diff_at_slice(
    engine: ModEngine<'_>,
    base: &Value,
    edited: &Value,
    rel_file: &str,
    schema_path: &[&str],
    display_path: &[&str],
    ctx: &mut DiffContext<'_>,
) -> Result<Option<Value>, String> {
    if base == edited {
        return Ok(None);
    }
    if let (Value::Object(base_obj), Value::Object(edited_obj)) = (base, edited)
        && let Some((shorthand, replaced)) =
            engine
                .hooks()
                .diff_shorthand(rel_file, schema_path, base_obj, edited_obj)
    {
        let mut out = shorthand;
        for (k, ev) in edited_obj {
            if replaced.contains(&k.as_str()) {
                continue;
            }
            match base_obj.get(k) {
                Some(bv) => {
                    let mut next_schema: Vec<&str> = schema_path.to_vec();
                    next_schema.push(k.as_str());
                    let mut next_display: Vec<&str> = display_path.to_vec();
                    next_display.push(k.as_str());
                    if let Some(d) =
                        diff_at_slice(engine, bv, ev, rel_file, &next_schema, &next_display, ctx)?
                    {
                        out.insert(k.clone(), d);
                    }
                }
                None => {
                    out.insert(k.clone(), ev.clone());
                }
            }
        }
        for k in base_obj.keys() {
            if !replaced.contains(&k.as_str()) && !edited_obj.contains_key(k) {
                out.insert(k.clone(), Value::Null);
            }
        }
        return Ok(Some(Value::Object(out)));
    }

    if let (Value::Array(base_arr), Value::Array(edited_arr), Some(spec)) = (
        base,
        edited,
        engine.spec().keyed_array(rel_file, schema_path),
    ) {
        let (diff, added_any) = diff_keyed_array(
            engine,
            base_arr,
            edited_arr,
            rel_file,
            schema_path,
            display_path,
            spec,
            ctx,
        )?;
        if added_any {
            ctx.added_tables.insert(display_path.join("."));
        }
        return Ok(diff);
    }

    if let (Value::Array(base_rows), Value::Array(edited_rows), Some(grid_spec)) =
        (base, edited, engine.spec().cell_grid(rel_file, schema_path))
    {
        return diff_cell_grid(
            base_rows,
            edited_rows,
            display_path,
            grid_spec.kind,
            ctx.allow_derived,
            ctx.copied_base_arrays,
        );
    }

    match (base, edited) {
        (Value::Object(base_map), Value::Object(edited_map)) => {
            let mut out = Map::new();
            for (k, ev) in edited_map {
                match base_map.get(k) {
                    Some(bv) => {
                        let mut next_schema: Vec<&str> = schema_path.to_vec();
                        next_schema.push(k.as_str());
                        let mut next_display: Vec<&str> = display_path.to_vec();
                        next_display.push(k.as_str());
                        if let Some(d) = diff_at_slice(
                            engine,
                            bv,
                            ev,
                            rel_file,
                            &next_schema,
                            &next_display,
                            ctx,
                        )? {
                            out.insert(k.clone(), d);
                        }
                    }
                    None => {
                        let mut next_schema: Vec<&str> = schema_path.to_vec();
                        next_schema.push(k.as_str());
                        if ev.is_array()
                            && engine
                                .spec()
                                .keyed_array(rel_file, &next_schema)
                                .is_some_and(|spec| spec.allow_add)
                        {
                            let mut next_display: Vec<&str> = display_path.to_vec();
                            next_display.push(k.as_str());
                            let empty = Value::Array(Vec::new());
                            if let Some(d) = diff_at_slice(
                                engine,
                                &empty,
                                ev,
                                rel_file,
                                &next_schema,
                                &next_display,
                                ctx,
                            )? {
                                out.insert(k.clone(), d);
                            }
                        } else {
                            out.insert(k.clone(), ev.clone());
                        }
                    }
                }
            }
            for k in base_map.keys() {
                if !edited_map.contains_key(k) {
                    out.insert(k.clone(), Value::Null);
                }
            }
            strip_derived_counts_from_diff(
                engine.spec().derived_counts(rel_file, schema_path),
                &mut out,
                edited_map,
                display_path,
                &ctx.added_tables,
            );
            if out.is_empty() {
                Ok(None)
            } else {
                Ok(Some(Value::Object(out)))
            }
        }
        (Value::Array(base_arr), Value::Array(_)) if !base_arr.is_empty() => {
            let label = if display_path.is_empty() {
                rel_file.to_owned()
            } else {
                display_path.join(".")
            };
            if !ctx.allow_derived {
                return Err(format!(
                    "refusing to export whole unkeyed base array `{label}`: copying a base pack array embeds cartridge-derived data into a shareable mod (re-run with `--allow-derived` for private local edits)"
                ));
            }
            ctx.copied_base_arrays.push(label);
            Ok(Some(edited.clone()))
        }
        _ => Ok(Some(edited.clone())),
    }
}

/// Collects display paths where `patch` replaces a whole non-empty base JSON
/// array (unkeyed array or raw full 2D grid array) rather than using a sparse
/// ID-keyed or cell-level patch. Used by [`crate::audit_mod_shareability`].
pub(crate) fn collect_whole_base_array_patches(
    engine: ModEngine<'_>,
    base: &Value,
    patch: &Value,
    rel_file: &str,
) -> Vec<String> {
    let mut out = Vec::new();
    walk_whole_base_arrays(engine, base, patch, rel_file, &[], &[], &mut out);
    out
}

pub(crate) fn walk_whole_base_arrays(
    engine: ModEngine<'_>,
    base: &Value,
    patch: &Value,
    rel_file: &str,
    schema_path: &[&str],
    display_path: &[&str],
    out: &mut Vec<String>,
) {
    if let (Value::Array(base_arr), Some(key_field)) =
        (base, engine.spec().array_key_field(rel_file, schema_path))
    {
        walk_keyed_array_whole_base_arrays(
            engine,
            base_arr,
            patch,
            rel_file,
            schema_path,
            display_path,
            key_field,
            out,
        );
        return;
    }

    if let (Value::Array(base_rows), Value::Array(_), Some(_)) =
        (base, patch, engine.spec().cell_grid(rel_file, schema_path))
    {
        if !base_rows.is_empty() {
            out.push(display_path.join("."));
        }
        return;
    }

    match (base, patch) {
        (Value::Object(base_map), Value::Object(patch_map)) => {
            for (k, pv) in patch_map {
                if let Some(bv) = base_map.get(k) {
                    let mut next_schema: Vec<&str> = schema_path.to_vec();
                    next_schema.push(k.as_str());
                    let mut next_display: Vec<&str> = display_path.to_vec();
                    next_display.push(k.as_str());
                    walk_whole_base_arrays(
                        engine,
                        bv,
                        pv,
                        rel_file,
                        &next_schema,
                        &next_display,
                        out,
                    );
                }
            }
        }
        (Value::Array(base_arr), Value::Array(_)) if !base_arr.is_empty() => {
            let label = if display_path.is_empty() {
                rel_file.to_owned()
            } else {
                display_path.join(".")
            };
            out.push(label);
        }
        _ => {}
    }
}
