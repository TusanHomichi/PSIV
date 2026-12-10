//! Keeping a table's count fields in step with `"$add"`/`"$delete"` (see
//! [`crate::DerivedCountSpec`]).

use crate::patch::format_path;
use crate::spec::CountRule;
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;

/// Whether `rule`'s tables changed size: `added_tables` holds the display
/// labels of every keyed table that gained or lost records under this object.
fn rule_resized(rule: CountRule, display_path: &[&str], added_tables: &BTreeSet<String>) -> bool {
    match rule {
        CountRule::Length { table, .. } => added_tables.contains(&format_path(display_path, table)),
        CountRule::NestedLength { table, nested, .. } => {
            let table_label = format_path(display_path, table);
            let nested_prefix = format!("{table_label}.");
            let nested_suffix = format!(".{nested}");
            added_tables.contains(&table_label)
                || added_tables
                    .iter()
                    .any(|p| p.starts_with(&nested_prefix) && p.ends_with(&nested_suffix))
        }
    }
}

/// The length `rule` counts in `map`, or `None` when its table is missing.
fn counted_length(rule: CountRule, map: &Map<String, Value>) -> Option<u64> {
    match rule {
        CountRule::Length { table, .. } => map
            .get(table)
            .and_then(Value::as_array)
            .map(|arr| arr.len() as u64),
        CountRule::NestedLength { table, nested, .. } => {
            let records = map.get(table).and_then(Value::as_array)?;
            Some(
                records
                    .iter()
                    .filter_map(|record| record.get(nested)?.as_array())
                    .map(|arr| arr.len() as u64)
                    .sum(),
            )
        }
    }
}

fn count_field(rule: CountRule) -> &'static str {
    match rule {
        CountRule::Length { count, .. } | CountRule::NestedLength { count, .. } => count,
    }
}

/// Keeps count fields consistent when `"$add"` / `"$delete"` resized a table,
/// unless the patch explicitly overwrote the count field itself.
pub(crate) fn reconcile_counts_after_add(
    rules: &[CountRule],
    base_map: &mut Map<String, Value>,
    patch_map: &Map<String, Value>,
    display_path: &[&str],
    added_tables: &BTreeSet<String>,
) {
    for &rule in rules {
        let count = count_field(rule);
        if rule_resized(rule, display_path, added_tables)
            && !patch_map.contains_key(count)
            && base_map.contains_key(count)
            && let Some(len) = counted_length(rule, base_map)
        {
            base_map.insert(count.to_owned(), json!(len));
        }
    }
}

/// Drops derived count diffs when they match the auto-reconciled length
/// produced by `"$add"` / `"$delete"`, keeping exported mods composable
/// across multiple mods while still round-tripping identically.
pub(crate) fn strip_derived_counts_from_diff(
    rules: &[CountRule],
    out: &mut Map<String, Value>,
    edited_map: &Map<String, Value>,
    display_path: &[&str],
    added_tables: &BTreeSet<String>,
) {
    for &rule in rules {
        let count = count_field(rule);
        if rule_resized(rule, display_path, added_tables)
            && let (Some(declared), Some(len)) = (
                edited_map.get(count).and_then(Value::as_u64),
                counted_length(rule, edited_map),
            )
            && declared == len
        {
            out.remove(count);
        }
    }
}
