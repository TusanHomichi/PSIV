//! Sparse keyed patches, `$add`/`$delete`, derived counts, cell grids and
//! their reverse diff, against [`super::TEST_SPEC`].

use super::engine;
use serde_json::{Value, json};

fn items() -> Value {
    json!({
        "item_count": 2,
        "items": [
            {"id": 1, "name": "Rope", "price": 10},
            {"id": 2, "name": "Lamp", "price": 25}
        ]
    })
}

#[test]
fn keyed_patch_edits_one_record_by_key() {
    let mut base = items();
    engine()
        .apply_json_patch(
            &mut base,
            &json!({"items": {"2": {"price": 30}}}),
            "items.json",
        )
        .unwrap();
    assert_eq!(
        base["items"][1],
        json!({"id": 2, "name": "Lamp", "price": 30})
    );
    assert_eq!(base["items"][0]["price"], json!(10));
}

#[test]
fn keyed_patch_rejects_unknown_keys_and_fields_without_typed_tables() {
    let mut base = items();
    let err = engine()
        .apply_json_patch(
            &mut base,
            &json!({"items": {"9": {"price": 1}}}),
            "items.json",
        )
        .expect_err("a missing record key must fail");
    assert!(err.contains('9'), "{err}");

    let err = engine()
        .apply_json_patch(
            &mut base,
            &json!({"items": {"1": {"weight": 1}}}),
            "items.json",
        )
        .expect_err("a field the base record lacks must fail");
    assert!(err.contains("weight"), "{err}");
    assert_eq!(base, items(), "a failed patch leaves no partial edit");
}

#[test]
fn add_and_delete_resize_the_table_and_reconcile_its_count() {
    let mut base = items();
    engine()
        .apply_json_patch(
            &mut base,
            &json!({"items": {
                "$add": [{"id": 3, "name": "Map", "price": 5}],
                "$delete": [1]
            }}),
            "items.json",
        )
        .unwrap();
    let ids: Vec<&Value> = base["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| &r["id"])
        .collect();
    assert_eq!(ids, [&json!(2), &json!(3)]);
    assert_eq!(base["item_count"], json!(2));

    let err = engine()
        .apply_json_patch(
            &mut base,
            &json!({"items": {"$add": [{"id": 2, "name": "Dup", "price": 1}]}}),
            "items.json",
        )
        .expect_err("adding an existing key must fail");
    assert!(err.contains('2'), "{err}");
}

#[test]
fn dense_tables_reject_non_tail_deletes_and_allow_contiguous_tail_deletes() {
    let lines = || {
        json!({"lines": [
            {"id": 0, "text": "Zero"},
            {"id": 1, "text": "One"},
            {"id": 2, "text": "Two"}
        ]})
    };
    let mut base = lines();
    let err = engine()
        .apply_json_patch(&mut base, &json!({"lines": {"$delete": [0]}}), "lines.json")
        .expect_err("non-tail dense delete must fail");
    assert!(err.contains("dense/positional"), "{err}");
    assert!(err.contains("contiguous tail"), "{err}");

    engine()
        .apply_json_patch(
            &mut base,
            &json!({"lines": {"$delete": [1, 2]}}),
            "lines.json",
        )
        .unwrap();
    assert_eq!(base["lines"].as_array().unwrap().len(), 1);
}

#[test]
fn diff_exports_a_sparse_patch_that_round_trips() {
    let base = items();
    let mut edited = items();
    edited["items"][1]["price"] = json!(99);
    edited["items"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id": 3, "name": "Map", "price": 5}));
    edited["item_count"] = json!(3);

    let patch = engine()
        .diff_json(&base, &edited, "items.json")
        .unwrap()
        .expect("edits produce a patch");
    assert_eq!(patch["items"]["2"], json!({"price": 99}));
    assert!(
        patch.get("item_count").is_none(),
        "a count matching the reconciled length is derived, not exported: {patch}"
    );

    let mut reapplied = items();
    engine()
        .apply_json_patch(&mut reapplied, &patch, "items.json")
        .unwrap();
    assert_eq!(reapplied, edited);
    assert_eq!(
        engine().diff_json(&base, &base, "items.json").unwrap(),
        None
    );
}

#[test]
fn cell_grid_patches_set_cells_and_reject_out_of_domain_values() {
    let room = || json!({"floor": [[0, 1, 2], [3, 4, 5]], "doors": []});
    let mut base = room();
    engine()
        .apply_json_patch(
            &mut base,
            &json!({"floor": {"cells": [[1, 2, 15]]}}),
            "rooms/hall.json",
        )
        .unwrap();
    assert_eq!(base["floor"], json!([[0, 1, 2], [3, 4, 15]]));

    let mut base = room();
    let err = engine()
        .apply_json_patch(
            &mut base,
            &json!({"floor": {"cells": [[0, 0, 16]]}}),
            "rooms/hall.json",
        )
        .expect_err("16 exceeds a 4-bit cell");
    assert!(err.contains("4-bit cell (0..=15)"), "{err}");

    let edited = json!({"floor": [[0, 1, 2], [3, 9, 5]], "doors": []});
    let patch = engine()
        .diff_json(&room(), &edited, "rooms/hall.json")
        .unwrap()
        .unwrap();
    assert_eq!(patch, json!({"floor": {"cells": [[1, 1, 9]]}}));
}
