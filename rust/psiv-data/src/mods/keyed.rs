//! ID-keyed array patching, explicit `"$add"` record creation, reverse diffing,
//! and shareability traversal for [`super::patch`].

use super::dialogue_patch::{
    expand_new_dialogue_entry, is_tree_dialogue_entry, synthesize_new_dialogue_entry,
};
use super::patch::{
    ApplyContext, DiffContext, apply_at_slice, diff_at_slice, walk_whole_base_arrays,
};
use super::schema_check;
use super::tables::KeyedArraySpec;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};

/// Reserved object key inside an additive-capable ID-keyed table patch that
/// explicitly appends complete new records without weakening unknown-ID errors
/// on ordinary edit keys.
pub(crate) const ADD_RECORDS_KEY: &str = "$add";

/// Reserved object key inside an additive-capable ID-keyed table patch that
/// explicitly removes existing records by ID/index.
pub(crate) const DELETE_RECORDS_KEY: &str = "$delete";

/// Extracts the stringified key of a keyed-array record, or `None` when missing
/// or of an unsupported JSON type.
pub(crate) fn value_key_string(record: &Value, key_field: &str) -> Option<String> {
    let val = record.as_object()?.get(key_field)?;
    match val {
        Value::Number(n) => Some(n.to_string()),
        Value::String(s) => Some(s.clone()),
        _ => None,
    }
}

/// Position of each record by its stringified key. The first record wins on a
/// duplicate key, as a front-to-back scan would.
fn key_index(records: &[Value], key_field: &str) -> BTreeMap<String, usize> {
    let mut index = BTreeMap::new();
    for (at, record) in records.iter().enumerate() {
        if let Some(key) = value_key_string(record, key_field) {
            index.entry(key).or_insert(at);
        }
    }
    index
}

/// Refuses an edit that left the record under a different key than the one
/// it was found by: every later mod, the touched-record checks and `diff`
/// match records by that key, so rewriting it would detach the edit from the
/// record's identity.
fn ensure_key_kept(
    record: &Value,
    key_field: &str,
    id_key: &str,
    table_label: &str,
) -> Result<(), String> {
    if value_key_string(record, key_field).as_deref() == Some(id_key) {
        return Ok(());
    }
    Err(format!(
        "{table_label}.{id_key}: an edit cannot change the record's `{key_field}`, which is how \
         every mod finds it"
    ))
}

fn delete_key_string(val: &Value, table_label: &str, idx: usize) -> Result<String, String> {
    match val {
        Value::Number(n) if n.as_u64().is_some() => Ok(n.to_string()),
        Value::String(s) if !s.trim().is_empty() => Ok(s.clone()),
        _ => Err(format!(
            "{table_label}.{DELETE_RECORDS_KEY}[{idx}]: expected a non-negative integer or non-empty string key"
        )),
    }
}

/// Applies an ID-keyed patch (object form with optional `"$add"` / `"$delete"` lists,
/// or edit-only array form) onto `base_arr`.
///
/// Returns `Ok(true)` when one or more records were added or deleted.
pub(crate) fn apply_keyed_array(
    base_arr: &mut Vec<Value>,
    patch: &Value,
    rel_file: &str,
    schema_path: &[&str],
    display_path: &[&str],
    spec: &KeyedArraySpec,
    ctx: &mut ApplyContext<'_>,
) -> Result<bool, String> {
    let key_field = spec.key_field;
    let table_label = display_path.join(".");
    let mut child_schema: Vec<&str> = schema_path.to_vec();
    child_schema.push("*");

    match patch {
        Value::Object(by_id) => {
            let add_items = by_id.get(ADD_RECORDS_KEY);
            let delete_items = by_id.get(DELETE_RECORDS_KEY);
            if add_items.is_some() && !spec.allow_add {
                return Err(format!(
                    "{table_label}: adding new records via `{ADD_RECORDS_KEY}` is not supported for this table"
                ));
            }
            if delete_items.is_some() && !spec.allow_add {
                return Err(format!(
                    "{table_label}: deleting records via `{DELETE_RECORDS_KEY}` is not supported for this table"
                ));
            }

            // Collect keys targeted by ordinary edits first so we reject any
            // patch that tries to edit and delete/add the same ID in one pass.
            let mut index = key_index(base_arr, key_field);
            let mut edited_keys = BTreeSet::new();
            for (id_key, entry_patch) in by_id {
                if id_key == ADD_RECORDS_KEY || id_key == DELETE_RECORDS_KEY {
                    continue;
                }
                let Some(&at) = index.get(id_key) else {
                    return Err(format!(
                        "{table_label}: no record with {key_field}={id_key}"
                    ));
                };
                let record = &mut base_arr[at];
                edited_keys.insert(id_key.clone());
                let mut child_display: Vec<&str> = display_path.to_vec();
                child_display.push(id_key.as_str());
                apply_at_slice(
                    record,
                    entry_patch,
                    rel_file,
                    &child_schema,
                    &child_display,
                    ctx,
                )?;
                ensure_key_kept(record, key_field, id_key, &table_label)?;
                ctx.record_touched(rel_file, &table_label, id_key);
            }

            let mut seen_delete = BTreeSet::new();
            if let Some(delete_value) = delete_items {
                let delete_arr = delete_value.as_array().ok_or_else(|| {
                    format!(
                        "{table_label}.{DELETE_RECORDS_KEY}: expected an array of record keys to delete"
                    )
                })?;
                if delete_arr.is_empty() {
                    return Err(format!(
                        "{table_label}.{DELETE_RECORDS_KEY}: must contain at least one key to delete"
                    ));
                }
                let mut delete_positions = Vec::with_capacity(delete_arr.len());
                for (idx, raw_key) in delete_arr.iter().enumerate() {
                    let id_key = delete_key_string(raw_key, &table_label, idx)?;
                    if !seen_delete.insert(id_key.clone()) {
                        return Err(format!(
                            "{table_label}: duplicate key {key_field}={id_key} in `{DELETE_RECORDS_KEY}`"
                        ));
                    }
                    if edited_keys.contains(&id_key) {
                        return Err(format!(
                            "{table_label}: cannot both edit and delete record {key_field}={id_key} in the same patch"
                        ));
                    }
                    let Some(&pos) = index.get(&id_key) else {
                        return Err(format!(
                            "{table_label}: cannot delete missing record {key_field}={id_key}"
                        ));
                    };
                    delete_positions.push(pos);
                }
                if spec.dense_key {
                    let tail_start = base_arr.len() - delete_positions.len();
                    delete_positions.sort_unstable();
                    if !delete_positions
                        .iter()
                        .copied()
                        .eq(tail_start..base_arr.len())
                    {
                        return Err(format!(
                            "{table_label}.{DELETE_RECORDS_KEY}: `{key_field}` is dense/positional; deletes must remove a contiguous tail ending at index {} so surviving records keep their indices",
                            base_arr.len() - 1
                        ));
                    }
                }
                base_arr.retain(|record| {
                    !value_key_string(record, key_field)
                        .is_some_and(|key| seen_delete.contains(&key))
                });
                for id_key in &seen_delete {
                    ctx.record_deleted(rel_file, &table_label, id_key);
                }
                index = key_index(base_arr, key_field);
            }

            let Some(add_value) = add_items else {
                return Ok(!seen_delete.is_empty());
            };
            let new_items = add_value.as_array().ok_or_else(|| {
                format!("{table_label}.{ADD_RECORDS_KEY}: expected an array of complete records")
            })?;
            if new_items.is_empty() {
                return Err(format!(
                    "{table_label}.{ADD_RECORDS_KEY}: must contain at least one record"
                ));
            }

            let existing_keys = index;
            let mut seen_new = BTreeSet::new();
            let mut prepared = Vec::with_capacity(new_items.len());
            let mut prepared_keys = Vec::with_capacity(new_items.len());

            for (idx, raw_item) in new_items.iter().enumerate() {
                if !raw_item.is_object() {
                    return Err(format!(
                        "{table_label}.{ADD_RECORDS_KEY}[{idx}]: added record must be a JSON object"
                    ));
                }
                let Some(id_key) = value_key_string(raw_item, key_field) else {
                    return Err(format!(
                        "{table_label}.{ADD_RECORDS_KEY}[{idx}]: added record must carry `{key_field}`"
                    ));
                };
                if !seen_new.insert(id_key.clone()) {
                    return Err(format!(
                        "{table_label}: duplicate new record {key_field}={id_key} in `{ADD_RECORDS_KEY}`"
                    ));
                }
                if edited_keys.contains(&id_key) {
                    return Err(format!(
                        "{table_label}: cannot both edit and add record {key_field}={id_key} in the same patch"
                    ));
                }
                if seen_delete.contains(&id_key) {
                    return Err(format!(
                        "{table_label}: cannot both delete and add record {key_field}={id_key} in the same patch"
                    ));
                }
                if existing_keys.contains_key(&id_key) {
                    if let Some(owner) = ctx.added_record_owner(rel_file, &table_label, &id_key) {
                        return Err(format!(
                            "{table_label}: conflicting new record {key_field}={id_key} (already added by mod `{owner}`)"
                        ));
                    }
                    return Err(format!(
                        "{table_label}: cannot add record {key_field}={id_key} (already exists in base pack)"
                    ));
                }

                if spec.dense_key {
                    let expected_key = base_arr.len() + prepared.len();
                    if id_key != expected_key.to_string() {
                        return Err(format!(
                            "{table_label}.{ADD_RECORDS_KEY}[{idx}]: `{key_field}` is dense/positional; expected {key_field}={expected_key}, got {key_field}={id_key}"
                        ));
                    }
                }
                let materialized = if is_tree_dialogue_entry(rel_file, &child_schema) {
                    expand_new_dialogue_entry(raw_item, &table_label, &id_key)?
                } else {
                    raw_item.clone()
                };
                schema_check::validate_added_record(
                    rel_file,
                    schema_path,
                    &table_label,
                    key_field,
                    &id_key,
                    &materialized,
                )?;
                prepared.push(materialized);
                prepared_keys.push(id_key);
            }

            base_arr.extend(prepared);
            for id_key in prepared_keys {
                ctx.record_added(rel_file, &table_label, &id_key);
                ctx.record_touched(rel_file, &table_label, &id_key);
            }
            Ok(true)
        }
        Value::Array(items) => {
            let index = key_index(base_arr, key_field);
            for (idx, entry_patch) in items.iter().enumerate() {
                let Some(id_key) = value_key_string(entry_patch, key_field) else {
                    return Err(format!(
                        "{table_label}[{idx}]: patch entry must carry `{key_field}`"
                    ));
                };
                let Some(&at) = index.get(&id_key) else {
                    return Err(format!(
                        "{table_label}: no record with {key_field}={id_key}"
                    ));
                };
                let record = &mut base_arr[at];
                let mut child_display: Vec<&str> = display_path.to_vec();
                child_display.push(id_key.as_str());
                apply_at_slice(
                    record,
                    entry_patch,
                    rel_file,
                    &child_schema,
                    &child_display,
                    ctx,
                )?;
                ensure_key_kept(record, key_field, &id_key, &table_label)?;
                ctx.record_touched(rel_file, &table_label, &id_key);
            }
            Ok(false)
        }
        _ => Err(format!(
            "{table_label}: expected an ID-keyed object or array of records carrying `{key_field}`"
        )),
    }
}

/// Diffs two ID-keyed pack arrays.
///
/// Existing records produce sparse ID-keyed field diffs. For additive-capable
/// tables (`spec.allow_add`), records appended after the surviving base order
/// are exported into `"$add": [...]`, and missing base records are exported
/// into `"$delete": [...]` (requiring a contiguous tail deletion when
/// `spec.dense_key` is true). Reorders, mid-list insertions, duplicates, and
/// additions or deletions in non-additive tables fail closed.
pub(crate) fn diff_keyed_array(
    base_arr: &[Value],
    edited_arr: &[Value],
    rel_file: &str,
    schema_path: &[&str],
    display_path: &[&str],
    spec: &KeyedArraySpec,
    ctx: &mut DiffContext<'_>,
) -> Result<(Option<Value>, bool), String> {
    let key_field = spec.key_field;
    let label = if display_path.is_empty() {
        rel_file.to_owned()
    } else {
        display_path.join(".")
    };
    let mut base_by_id: BTreeMap<String, &Value> = BTreeMap::new();
    let mut base_order = Vec::with_capacity(base_arr.len());
    for (idx, item) in base_arr.iter().enumerate() {
        let Some(key) = value_key_string(item, key_field) else {
            return Err(format!(
                "{label}[{idx}]: base entry is missing `{key_field}`"
            ));
        };
        base_order.push(key.clone());
        base_by_id.insert(key, item);
    }

    let mut child_schema: Vec<&str> = schema_path.to_vec();
    child_schema.push("*");
    let mut seen = BTreeSet::new();
    let mut edited_order = Vec::with_capacity(edited_arr.len());
    let mut out = Map::new();
    let mut added_keys = Vec::new();
    let mut added_items = Vec::new();

    for (idx, edited_item) in edited_arr.iter().enumerate() {
        let Some(key) = value_key_string(edited_item, key_field) else {
            return Err(format!(
                "{label}[{idx}]: edited entry is missing `{key_field}`"
            ));
        };
        if !seen.insert(key.clone()) {
            return Err(format!(
                "{label}: duplicate record {key_field}={key} is not supported in sparse patches"
            ));
        }
        edited_order.push(key.clone());
        match base_by_id.get(&key) {
            Some(base_item) => {
                let mut child_display: Vec<&str> = display_path.to_vec();
                child_display.push(key.as_str());
                if let Some(d) = diff_at_slice(
                    base_item,
                    edited_item,
                    rel_file,
                    &child_schema,
                    &child_display,
                    ctx,
                )? {
                    out.insert(key, d);
                }
            }
            None => {
                if !spec.allow_add {
                    return Err(format!(
                        "{label}: adding new record {key_field}={key} is not supported in sparse ID-keyed patches"
                    ));
                }
                let exported = if is_tree_dialogue_entry(rel_file, &child_schema)
                    && let Value::Object(obj) = edited_item
                {
                    synthesize_new_dialogue_entry(obj)
                } else {
                    edited_item.clone()
                };
                added_keys.push(key);
                added_items.push(exported);
            }
        }
    }

    let mut deleted_keys = Vec::new();
    let mut deleted_positions = Vec::new();
    for (pos, key) in base_order.iter().enumerate() {
        if !seen.contains(key) {
            if !spec.allow_add {
                return Err(format!(
                    "{label}: removing record {key_field}={key} is not supported in sparse ID-keyed patches"
                ));
            }
            deleted_keys.push(key.clone());
            deleted_positions.push(pos);
        }
    }

    if spec.dense_key && !deleted_positions.is_empty() {
        let tail_start = base_arr.len() - deleted_positions.len();
        if !deleted_positions
            .iter()
            .copied()
            .eq(tail_start..base_arr.len())
        {
            return Err(format!(
                "{label}: `{key_field}` is dense/positional; removing records must remove a contiguous tail ending at index {} so surviving records keep their indices",
                base_arr.len() - 1
            ));
        }
    }

    if spec.dense_key && !added_keys.is_empty() {
        let base_after_delete = base_arr.len() - deleted_keys.len();
        for (offset, key) in added_keys.iter().enumerate() {
            let expected_key = base_after_delete + offset;
            if *key != expected_key.to_string() {
                return Err(format!(
                    "{label}: newly added records must keep dense/positional `{key_field}`={expected_key}, got {key_field}={key}"
                ));
            }
        }
    }

    let surviving_base_order: Vec<&String> =
        base_order.iter().filter(|k| seen.contains(*k)).collect();
    let edited_base_order: Vec<&String> = edited_order
        .iter()
        .filter(|k| base_by_id.contains_key(*k))
        .collect();
    if edited_base_order != surviving_base_order {
        return Err(format!(
            "{label}: reordering records is not supported in sparse ID-keyed patches"
        ));
    }

    if !deleted_keys.is_empty() {
        let delete_vals: Vec<Value> = deleted_keys
            .iter()
            .map(|key| {
                base_by_id
                    .get(key)
                    .and_then(|item| item.as_object())
                    .and_then(|obj| obj.get(key_field))
                    .cloned()
                    .unwrap_or_else(|| Value::String(key.clone()))
            })
            .collect();
        out.insert(DELETE_RECORDS_KEY.to_owned(), Value::Array(delete_vals));
    }

    if !added_items.is_empty() {
        if edited_order[..surviving_base_order.len()]
            .iter()
            .zip(surviving_base_order.iter())
            .any(|(a, b)| a != *b)
        {
            return Err(format!(
                "{label}: newly added records must be appended after existing base records"
            ));
        }
        out.insert(ADD_RECORDS_KEY.to_owned(), Value::Array(added_items));
    }

    let resized = out.contains_key(ADD_RECORDS_KEY) || out.contains_key(DELETE_RECORDS_KEY);
    if out.is_empty() {
        Ok((None, false))
    } else {
        Ok((Some(Value::Object(out)), resized))
    }
}

/// Walks a keyed array patch for [`super::patch::collect_whole_base_array_patches`],
/// ignoring `"$add"` (newly authored records are never whole-base-array copies).
pub(crate) fn walk_keyed_array_whole_base_arrays(
    base_arr: &[Value],
    patch: &Value,
    rel_file: &str,
    schema_path: &[&str],
    display_path: &[&str],
    key_field: &str,
    out: &mut Vec<String>,
) {
    let mut child_schema: Vec<&str> = schema_path.to_vec();
    child_schema.push("*");
    let index = key_index(base_arr, key_field);
    match patch {
        Value::Object(by_id) => {
            for (id_key, entry_patch) in by_id {
                if id_key == ADD_RECORDS_KEY || id_key == DELETE_RECORDS_KEY {
                    continue;
                }
                if let Some(record) = index.get(id_key).map(|&at| &base_arr[at]) {
                    let mut child_display: Vec<&str> = display_path.to_vec();
                    child_display.push(id_key.as_str());
                    walk_whole_base_arrays(
                        record,
                        entry_patch,
                        rel_file,
                        &child_schema,
                        &child_display,
                        out,
                    );
                }
            }
        }
        Value::Array(items) => {
            for entry_patch in items {
                if let Some(id_key) = value_key_string(entry_patch, key_field)
                    && let Some(record) = index.get(&id_key).map(|&at| &base_arr[at])
                {
                    let mut child_display: Vec<&str> = display_path.to_vec();
                    child_display.push(id_key.as_str());
                    walk_whole_base_arrays(
                        record,
                        entry_patch,
                        rel_file,
                        &child_schema,
                        &child_display,
                        out,
                    );
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::super::PACK_FORMAT_VERSION;
    use super::super::patch::apply_json_patch;
    use super::super::tests_additive::sample_formation;
    use serde_json::json;

    #[test]
    fn dense_tables_reject_non_tail_deletes_and_allow_contiguous_tail_deletes() {
        let entry = |id: u16, label: &str| json!({"id": id, "text": label, "segments": [{"text": label}], "pages": [{"lines": [label]}]});
        let mut trees = json!({
            "trees": [{
                "tree": 1,
                "entry_count": 3,
                "entries": [entry(0, "Zero"), entry(1, "One"), entry(2, "Two")]
            }],
            "entry_count": 3
        });

        // Deleting a non-tail entry from dense `trees.*.entries` must fail closed.
        let err = apply_json_patch(
            &mut trees,
            &json!({ "trees": { "1": { "entries": { "$delete": [0] } } } }),
            "dialogue/trees.json",
        )
        .expect_err("non-tail dialogue delete must fail");
        assert!(err.contains("dense/positional"), "{err}");
        assert!(err.contains("contiguous tail"), "{err}");
        assert_eq!(trees["trees"][0]["entries"].as_array().unwrap().len(), 3);

        // Non-contiguous gap `[0, 2]` must also fail closed.
        let err = apply_json_patch(
            &mut trees,
            &json!({ "trees": { "1": { "entries": { "$delete": [0, 2] } } } }),
            "dialogue/trees.json",
        )
        .expect_err("non-contiguous dialogue delete must fail");
        assert!(err.contains("contiguous tail"), "{err}");

        // Dense `maps/*.json` `npcs` also rejects non-tail delete.
        let mut map = json!({
            "npcs": [{"index": 0, "x_cell": 1}, {"index": 1, "x_cell": 2}],
            "treasure_chests": [],
            "warps": []
        });
        let err = apply_json_patch(
            &mut map,
            &json!({ "npcs": { "$delete": [0] } }),
            "maps/010_Piata.json",
        )
        .expect_err("non-tail map NPC delete must fail");
        assert!(err.contains("dense/positional"), "{err}");

        // Unsorted multi-element contiguous tail delete `[2, 1]` succeeds on dense table.
        apply_json_patch(
            &mut trees,
            &json!({ "trees": { "1": { "entries": { "$delete": [2, 1] } } } }),
            "dialogue/trees.json",
        )
        .expect("contiguous tail delete must succeed");
        assert_eq!(trees["entry_count"], json!(1));
        assert_eq!(trees["trees"][0]["entry_count"], json!(1));
        assert_eq!(trees["trees"][0]["entries"], json!([entry(0, "Zero")]));

        // Non-dense `battle/formations.json` still allows deleting arbitrary keys.
        let mut formations = json!({
            "format_version": PACK_FORMAT_VERSION,
            "formation_count": 2,
            "boss_formation_count": 0,
            "formations": [sample_formation(0, 10), sample_formation(1, 10)],
            "boss_formations": []
        });
        apply_json_patch(
            &mut formations,
            &json!({ "formations": { "$delete": [0] } }),
            "battle/formations.json",
        )
        .expect("non-dense formation delete of key 0 must succeed");
        assert_eq!(formations["formation_count"], json!(1));
        assert_eq!(formations["formations"].as_array().unwrap().len(), 1);
        assert_eq!(formations["formations"][0]["id"], json!(1));
    }
}
