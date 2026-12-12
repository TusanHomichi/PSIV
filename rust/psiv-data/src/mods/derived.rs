//! What the pack builder derives from a table, kept in step after mods
//! compose: the counts beside each table PSIV's loaders check, and the map
//! inventory in `manifest.json` for maps an overlay adds.
//!
//! The spec makes every such field read-only ([`super::spec::tables`]), so
//! a mod never writes one; a mod that adds or deletes rows changes what it
//! derives from, and this module recomputes it from the composed table.

use super::ModError;
use crate::manifest::MapEntry;
use crate::map::MapRecord;
use serde_json::{Map, Value, json};

/// `(table, count)` pairs at the top level of a document.
fn counted(target: &str) -> &'static [(&'static str, &'static str)] {
    match target {
        "battle/enemies.json" => &[("enemies", "count")],
        "battle/enemy_animations.json" => &[("animations", "count")],
        "battle/equipment.json" => &[("items", "count")],
        "battle/formations.json" => &[
            ("formations", "formation_count"),
            ("boss_formations", "boss_formation_count"),
        ],
        "dialogue/portraits.json" => &[("portraits", "count")],
        "dialogue/trees.json" => &[("trees", "tree_count")],
        file if file.starts_with("sprites/") => &[("sheets", "sheet_count")],
        _ => &[],
    }
}

fn len_of(object: &Map<String, Value>, table: &str) -> Option<usize> {
    object.get(table).and_then(Value::as_array).map(Vec::len)
}

/// Sets every derived count of the composed document `target` from its
/// table. A count the builder did not write stays absent.
pub(super) fn reconcile_counts(target: &str, doc: &mut Value) {
    let Some(object) = doc.as_object_mut() else {
        return;
    };
    for &(table, count) in counted(target) {
        if object.contains_key(count)
            && let Some(len) = len_of(object, table)
        {
            object.insert(count.to_owned(), json!(len));
        }
    }
    if target == "dialogue/trees.json" {
        let mut total = 0;
        if let Some(trees) = object.get_mut("trees").and_then(Value::as_array_mut) {
            for tree in trees.iter_mut().filter_map(Value::as_object_mut) {
                let len = len_of(tree, "entries").unwrap_or(0);
                total += len;
                if tree.contains_key("entry_count") {
                    tree.insert("entry_count".to_owned(), json!(len));
                }
            }
        }
        if object.contains_key("entry_count") {
            object.insert("entry_count".to_owned(), json!(total));
        }
    }
}

/// The inverse of [`reconcile_counts`] for an export: `edited` with every
/// derived count back at what a patch over `base` leaves before it is
/// reconciled (the root's count, or the default an added row takes), so a
/// diff sees only the rows. A count that disagrees with its table is left
/// for the diff to refuse as an unwritable change.
pub(super) fn underive_counts(target: &str, base: &Value, edited: &mut Value) {
    let mut reconciled = edited.clone();
    reconcile_counts(target, &mut reconciled);
    if reconciled != *edited {
        return;
    }
    let (Some(base), Some(object)) = (base.as_object(), edited.as_object_mut()) else {
        return;
    };
    let trees = target == "dialogue/trees.json";
    let totals = counted(target).iter().map(|&(_, count)| count);
    for count in totals.chain(trees.then_some("entry_count")) {
        if let (Some(was), Some(slot)) = (base.get(count), object.get_mut(count)) {
            slot.clone_from(was);
        }
    }
    if !trees {
        return;
    }
    let base_trees = base.get("trees").and_then(Value::as_array);
    let rows = object.get_mut("trees").and_then(Value::as_array_mut);
    for tree in rows.into_iter().flatten().filter_map(Value::as_object_mut) {
        if !tree.contains_key("entry_count") {
            continue;
        }
        let was = base_trees
            .into_iter()
            .flatten()
            .find(|b| b.get("tree") == tree.get("tree"))
            .and_then(|b| b.get("entry_count"))
            .cloned()
            .unwrap_or_else(super::spec::tables::zero);
        tree.insert("entry_count".to_owned(), was);
    }
}

/// `manifest.json` with an inventory entry for each map an overlay added
/// (`(pack path, composed record, adding pack)`, in load order).
///
/// # Errors
///
/// An added map whose id the root already packs or lists as skipped, or a
/// record that does not decode.
pub(super) fn manifest_with_added_maps(
    manifest: &mut Value,
    added: &[(String, Value, String)],
) -> Result<(), ModError> {
    let Some(object) = manifest.as_object_mut() else {
        return Ok(());
    };
    for (target, value, owner) in added {
        let record: MapRecord = serde_json::from_value(value.clone()).map_err(|error| {
            ModError::new(owner, target, format!("invalid new map record: {error}"))
        })?;
        let id = u64::from(record.id.0);
        let has_id = |list: &str| {
            object
                .get(list)
                .and_then(Value::as_array)
                .and_then(|entries| {
                    entries
                        .iter()
                        .find(|e| e.get("id").and_then(Value::as_u64) == Some(id))
                })
                .cloned()
        };
        if let Some(existing) = has_id("maps") {
            let file = existing.get("json").and_then(Value::as_str).unwrap_or("?");
            return Err(ModError::new(
                owner,
                target,
                format!(
                    "map id {} is already packed as `{file}`; a new map needs an unused id",
                    record.id
                ),
            ));
        }
        if has_id("skipped").is_some() {
            return Err(ModError::new(
                owner,
                target,
                format!(
                    "map id {} is listed in the manifest's `skipped` maps; a new map needs an unused id",
                    record.id
                ),
            ));
        }
        if let Some(unpacked) = object
            .get_mut("unpacked_warp_targets")
            .and_then(Value::as_array_mut)
        {
            unpacked.retain(|e| e.get("id").and_then(Value::as_u64) != Some(id));
        }
        let entry = MapEntry {
            id: record.id,
            symbol: record.symbol.clone(),
            json: target.clone(),
            png: record.png.clone(),
            json_sha256: None,
            png_sha256: None,
            width_cells: record.dimensions.width_cells,
            height_cells: record.dimensions.height_cells,
            width_pixels: record.dimensions.width_pixels,
            height_pixels: record.dimensions.height_pixels,
        };
        let entry = serde_json::to_value(&entry)
            .map_err(|error| ModError::new(owner, target, format!("encode failed: {error}")))?;
        if let Some(maps) = object.get_mut("maps").and_then(Value::as_array_mut) {
            maps.push(entry);
            let len = maps.len();
            if object.contains_key("map_count") {
                object.insert("map_count".to_owned(), json!(len));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_follow_their_tables_and_absent_counts_stay_absent() {
        let mut doc = json!({
            "tree_count": 9, "entry_count": 9,
            "trees": [
                {"tree": 0, "entry_count": 7, "entries": [{"id": 0}, {"id": 1}]},
                {"tree": 1, "entries": [{"id": 0}]}
            ]
        });
        reconcile_counts("dialogue/trees.json", &mut doc);
        assert_eq!(doc["tree_count"], 2);
        assert_eq!(doc["entry_count"], 3);
        assert_eq!(doc["trees"][0]["entry_count"], 2);
        assert!(doc["trees"][1].get("entry_count").is_none());

        let mut formations = json!({"formation_count": 0, "formations": [{}, {}],
            "boss_formations": [{}]});
        reconcile_counts("battle/formations.json", &mut formations);
        assert_eq!(formations["formation_count"], 2);
        assert!(formations.get("boss_formation_count").is_none());

        // Undone for an export: the root's counts, an added tree's default.
        let base = json!({"tree_count": 1, "entry_count": 2,
            "trees": [{"tree": 0, "entry_count": 2, "entries": [{"id": 0}, {"id": 1}]}]});
        let mut edited = json!({"tree_count": 2, "entry_count": 3, "trees": [
            {"tree": 0, "entry_count": 2, "entries": [{"id": 0}, {"id": 1}]},
            {"tree": 5, "entry_count": 1, "entries": [{"id": 0}]}]});
        underive_counts("dialogue/trees.json", &base, &mut edited);
        assert_eq!(
            (&edited["tree_count"], &edited["entry_count"]),
            (&json!(1), &json!(2))
        );
        assert_eq!(edited["trees"][1]["entry_count"], 0);
        // A count edited by hand is not a derived one: it stays for the diff.
        let mut forged = json!({"count": 9, "enemies": [{}]});
        underive_counts(
            "battle/enemies.json",
            &json!({"count": 1, "enemies": [{}]}),
            &mut forged,
        );
        assert_eq!(forged["count"], 9);
    }
}
