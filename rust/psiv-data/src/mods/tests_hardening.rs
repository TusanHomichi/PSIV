//! Regression tests for overlay hardening: ID-keyed edits that rewrite their
//! own key, `assets/` JSON that would skip patch validation, redirect paths in
//! another spelling, profile sidecars of another format, multi-byte profile
//! slugs, dialogue shorthand edge cases and the shop/equipment cross-check.

use super::overlay_tests::write_synthetic_pack;
use super::*;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT_ID: AtomicUsize = AtomicUsize::new(1);

fn scratch(label: &str) -> PathBuf {
    let n = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "psiv-mods-hardening-{label}-{}-{n}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(root: &Path, rel: &str, bytes: &[u8]) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn new_mod(root: &Path, id: &str, order: i32) -> PathBuf {
    let dir = root.join("mods").join(id);
    let mut manifest = ModManifest::new(id, id, "1.0.0");
    manifest.order = order;
    init_mod_dir(&dir, &manifest).unwrap();
    dir
}

fn loaded(dir: &Path) -> DiscoveredMod {
    load_mod(dir).unwrap()
}

#[test]
fn an_id_keyed_edit_cannot_rewrite_its_own_key() {
    let base = json!({"enemies": [{"id": 10, "hp": 25}, {"id": 11, "hp": 18}]});

    // Repeating the record's own key is harmless and stays allowed.
    let mut same = base.clone();
    apply_json_patch(
        &mut same,
        &json!({"enemies": {"10": {"id": 10, "hp": 30}}}),
        "battle/enemies.json",
    )
    .unwrap();
    assert_eq!(same["enemies"][0], json!({"id": 10, "hp": 30}));

    // A new key, another record's key, or a whole-record replacement would
    // detach the edit from the id it was applied under.
    for patch in [
        json!({"enemies": {"10": {"id": 12}}}),
        json!({"enemies": {"10": {"id": 11, "hp": 1}}}),
        json!({"enemies": {"10": 5}}),
    ] {
        let mut applied = base.clone();
        let err = apply_json_patch(&mut applied, &patch, "battle/enemies.json")
            .expect_err("rewriting a record's key must fail closed");
        assert!(err.contains("enemies.10") && err.contains("`id`"), "{err}");
    }
}

#[test]
fn mod_assets_cannot_shadow_or_feed_patched_json() {
    let root = scratch("asset-json");
    let base = root.join("runtime-pack");
    write_synthetic_pack(&base);

    // A base table replaced through assets/ would skip patch validation.
    let shadow = new_mod(&root, "shadow", 10);
    let mut enemies: Value =
        serde_json::from_slice(&fs::read(base.join("battle/enemies.json")).unwrap()).unwrap();
    enemies["enemies"][0]["hp"] = json!(99);
    write(
        &shadow,
        "assets/battle/enemies.json",
        enemies.to_string().as_bytes(),
    );
    let err = PackOverlay::load(&base, &[loaded(&shadow)])
        .expect_err("a base JSON table cannot be replaced through assets/");
    assert_eq!(err.mod_id, "shadow");
    assert_eq!(err.file, "assets/battle/enemies.json");
    assert!(err.detail.contains("patches/"), "{err}");

    // A table-shaped path the base lacks has no baseline to validate against.
    let fresh_map = new_mod(&root, "fresh-map", 10);
    write(&fresh_map, "assets/maps/0FF_Nowhere.json", b"{}");
    let err = PackOverlay::load(&base, &[loaded(&fresh_map)])
        .expect_err("a pack table path cannot be supplied through assets/");
    assert_eq!(err.file, "assets/maps/0FF_Nowhere.json");

    // A brand-new JSON outside the tables (what `diff_packs` exports) loads...
    let notes = new_mod(&root, "notes", 10);
    write(&notes, "assets/extra/notes.json", br#"{"note": 1}"#);
    let overlay = PackOverlay::load(&base, &[loaded(&notes)]).unwrap();
    assert_eq!(overlay.replaced_assets(), ["extra/notes.json"]);

    // ...but a later mod cannot patch it: patches apply over the base pack.
    let patcher = new_mod(&root, "patcher", 20);
    write(&patcher, "patches/extra/notes.json", br#"{"note": 2}"#);
    let err = PackOverlay::load(&base, &[loaded(&notes), loaded(&patcher)])
        .expect_err("a mod asset cannot be patched");
    assert_eq!(err.mod_id, "patcher");
    assert_eq!(err.file, "patches/extra/notes.json");

    // And the other order: an asset cannot replace a file an earlier mod patched.
    let tweak = new_mod(&root, "tweak", 5);
    write(
        &tweak,
        "patches/battle/enemies.json",
        br#"{"enemies":{"10":{"hp":50}}}"#,
    );
    let err = PackOverlay::load(&base, &[loaded(&tweak), loaded(&shadow)])
        .expect_err("an asset cannot clobber a patched table");
    assert_eq!(err.mod_id, "shadow");

    // Every path is supplied one way: patched in memory or as an asset.
    let art = new_mod(&root, "art", 30);
    write(&art, "assets/maps/010_Piata.png", b"png");
    let overlay = PackOverlay::load(&base, &[loaded(&tweak), loaded(&notes), loaded(&art)])
        .expect("disjoint patches and assets load");
    for patched in overlay.patched_files() {
        assert!(
            overlay.asset_layer(patched).is_none(),
            "{patched} is both patched and an asset"
        );
    }
    assert_eq!(overlay.patched_files(), ["battle/enemies.json"]);
    assert_eq!(
        overlay.replaced_assets(),
        ["extra/notes.json", "maps/010_Piata.png"]
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn map_redirect_staleness_normalizes_both_paths() {
    let root = scratch("redirect-paths");
    let base = root.join("runtime-pack");
    write_synthetic_pack(&base);

    let png_only = new_mod(&root, "png-only", 10);
    write(&png_only, "assets/maps/010_Piata.png", b"png");
    let overlay = PackOverlay::load(&base, &[loaded(&png_only)]).unwrap();
    for (image, index) in [
        ("maps/010_Piata.png", "maps/010_Piata_indices.png"),
        ("./maps//010_Piata.png", "maps/010_Piata_indices.png"),
        ("maps\\010_Piata.png", "maps/./010_Piata_indices.png"),
    ] {
        assert!(overlay.map_redirect_is_stale(image, index), "{image}");
    }
    // A path that cannot name a pack file is never a stale redirect, even one
    // a lenient reading would resolve to the replaced image.
    for image in ["maps\\x\\..\\010_Piata.png", "/maps/010_Piata.png"] {
        assert!(
            !overlay.map_redirect_is_stale(image, "maps/010_Piata_indices.png"),
            "{image}"
        );
    }

    let both = new_mod(&root, "both", 10);
    write(&both, "assets/maps/010_Piata.png", b"png");
    write(&both, "assets/maps/010_Piata_indices.png", b"idx");
    let overlay = PackOverlay::load(&base, &[loaded(&both)]).unwrap();
    assert!(!overlay.map_redirect_is_stale("maps/010_Piata.png", "./maps/010_Piata_indices.png"));
    assert!(!overlay.map_redirect_is_stale("maps//010_Piata.png", "maps\\010_Piata_indices.png"));

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_profile_sidecar_from_another_format_version_is_refused() {
    let dir = scratch("profile-version");
    let mut profile = ModProfile::from_manifests(&[ModManifest::new("a", "A", "1")]);
    profile.format_version = MOD_PROFILE_FORMAT_VERSION + 1;
    profile.write_to_dir(&dir).unwrap();
    let err = ModProfile::read_from_dir(&dir).expect_err("a newer sidecar is not ours to read");
    assert_eq!(err.file, MOD_PROFILE_FILE);
    assert!(err.detail.contains("format_version"), "{err}");

    profile.format_version = MOD_PROFILE_FORMAT_VERSION;
    profile.write_to_dir(&dir).unwrap();
    assert_eq!(ModProfile::read_from_dir(&dir).unwrap(), Some(profile));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_hashed_profile_slug_never_splits_a_multibyte_id() {
    // 'a' then two-byte characters: byte 16 falls inside the eighth 'é'.
    let id = format!("a{}", "é".repeat(30));
    let many = [
        ModManifest::new(id, "x", "1"),
        ModManifest::new("b", "b", "1"),
    ];
    let slug = mod_save_profile_slug(&many).expect("two mods");
    let (prefix, _) = slug.split_once('~').expect("hashed form");
    assert_eq!(prefix, format!("a{}", "é".repeat(7)));

    // ASCII ids keep byte-identical slugs: the slug names the save directory.
    let ascii = [
        ModManifest::new("abcdefghijklmnopqrstuvwxyz", "x", "1"),
        ModManifest::new("second-mod-with-a-long-id", "y", "1"),
    ];
    let slug = mod_save_profile_slug(&ascii).expect("two mods");
    assert!(slug.starts_with("abcdefghijklmnop~2mods~"), "{slug}");
}

fn one_entry_trees() -> Value {
    json!({
        "trees": [{
            "tree": 1,
            "entries": [{
                "id": 0,
                "text": "Hi there",
                "segments": [{"text": "Hi there"}],
                "pages": [{"lines": ["Hi there"], "end": "end"}]
            }]
        }]
    })
}

fn entry_patch(entry: Value) -> Value {
    json!({"trees": {"1": {"entries": {"0": entry}}}})
}

#[test]
fn dialogue_shorthands_refuse_empty_matches_mixed_forms_and_empty_pages() {
    for (patch, needle) in [
        (json!({"replace": [["", "x"]]}), "empty"),
        (
            json!({"replace": [["Hi", "Yo"]], "lines": ["Yo there"]}),
            "both",
        ),
        (json!({"lines": [[]]}), "lines[0]"),
        (json!({"lines": [["One"], []]}), "lines[1]"),
    ] {
        let mut trees = one_entry_trees();
        let err = apply_json_patch(
            &mut trees,
            &entry_patch(patch.clone()),
            "dialogue/trees.json",
        )
        .expect_err("malformed shorthand must fail closed");
        assert!(err.contains(needle), "{patch}: {err}");
        assert_eq!(trees, one_entry_trees(), "{patch}: nothing applied");
    }

    let mut trees = one_entry_trees();
    apply_json_patch(
        &mut trees,
        &entry_patch(json!({"replace": [["Hi", "Yo"]]})),
        "dialogue/trees.json",
    )
    .unwrap();
    assert_eq!(trees["trees"][0]["entries"][0]["text"], "Yo there");
}

fn shops_json(item_id: u8) -> Value {
    json!({
        "counters": [{"id": 0, "map_id": 16, "kind": "shop", "x_cell": 1, "y_cell": 1,
                      "shop_inventory_index": 0, "portrait": "0xAA"}],
        "inventories": [{"index": 0, "items": [
            {"item_id": item_id, "buy_price": 20, "display_name": "MONOMATE", "symbol": "Monomate",
             "description": "Restores HP."}
        ]}],
        "inns": []
    })
}

#[test]
fn a_shop_item_must_name_an_equipment_record() {
    let root = scratch("shop-items");
    let base = root.join("runtime-pack");
    write_synthetic_pack(&base);
    write(&base, "shops.json", shops_json(125).to_string().as_bytes());

    let good = new_mod(&root, "good-price", 10);
    write(
        &good,
        "patches/shops.json",
        br#"{"inventories": {"0": {"items": [
            {"item_id": 125, "buy_price": 5, "display_name": "MONOMATE", "symbol": "Monomate",
             "description": "Restores HP."}
        ]}}}"#,
    );
    PackOverlay::load(&base, &[loaded(&good)]).expect("a known item loads");

    let bad = new_mod(&root, "bad-item", 10);
    write(
        &bad,
        "patches/shops.json",
        br#"{"inventories": {"0": {"items": [
            {"item_id": 250, "buy_price": 5, "display_name": "NOTHING", "symbol": "Nothing",
             "description": "Nothing."}
        ]}}}"#,
    );
    let err = PackOverlay::load(&base, &[loaded(&bad)])
        .expect_err("a shop selling an item with no record must fail closed");
    assert_eq!(err.mod_id, "bad-item");
    assert_eq!(err.file, "shops.json");
    assert!(err.detail.contains("250"), "{err}");

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn layout_variant_collision_rows_stay_numeric_nibbles() {
    let base = json!({"layout_variants": [{
        "png": "maps/v.png",
        "collision": {"width_cells": 2, "height_cells": 1, "rows": [[0, 1]]}
    }]});
    let edit =
        |rows: Value| json!({"layout_variants": {"maps/v.png": {"collision": {"rows": rows}}}});

    let mut map = base.clone();
    apply_json_patch(
        &mut map,
        &edit(json!({"cells": [[0, 1, 15]]})),
        "maps/010_Piata.json",
    )
    .unwrap();
    assert_eq!(
        map["layout_variants"][0]["collision"]["rows"],
        json!([[0, 15]])
    );

    // `VariantCollision.rows` is numbers: the base grid's hex-string form, or a
    // value past a nibble, would only fail later, at load.
    for rows in [
        json!(["0f"]),
        json!([[0, 16]]),
        json!({"cells": [[0, 0, 16]]}),
    ] {
        let mut map = base.clone();
        let err = apply_json_patch(&mut map, &edit(rows.clone()), "maps/010_Piata.json")
            .expect_err("a variant row the loader cannot read must fail closed");
        assert!(err.contains("layout_variants"), "{rows}: {err}");
    }
    let mut edited = base.clone();
    edited["layout_variants"][0]["collision"]["rows"] = json!(["0f"]);
    diff_json(&base, &edited, "maps/010_Piata.json")
        .expect_err("a hex-string variant row cannot be exported");
}

#[test]
fn the_title_palette_cycle_is_a_registered_patchable_table() {
    let schemas = generate_mod_schemas();
    let schema = schemas
        .get("patches/title/palette_cycle.schema.json")
        .expect("the title palette cycle has a patch schema");
    assert!(schema.contains("press_start"), "{schema}");

    let mut base = json!({
        "frames": {"100": {}},
        "press_start": {"main_frame_offset": 93, "step_frames": 4, "cram_words": [1]}
    });
    let err = apply_json_patch(
        &mut base,
        &json!({"press_start": {"step_frame": 8}}),
        "title/palette_cycle.json",
    )
    .expect_err("a misspelt press_start field must fail closed");
    assert!(err.contains("step_frame"), "{err}");
}

#[test]
fn diff_refuses_to_export_a_table_the_overlay_would_refuse() {
    let root = scratch("diff-table");
    let base = root.join("runtime-pack");
    write_synthetic_pack(&base);
    // The edited pack is the base plus new files.
    let edited = root.join("edited");
    write_synthetic_pack(&edited);
    let out = root.join("mods").join("exported");
    write(&edited, "maps/0FF_Nowhere.json", b"{}");
    let manifest = ModManifest::new("exported", "Exported", "1.0.0");
    let err = diff_packs(&base, &edited, &out, &manifest)
        .expect_err("a new table-shaped file cannot be exported as an asset");
    assert_eq!(err.file, "maps/0FF_Nowhere.json");
    assert!(err.detail.contains("pack table"), "{err}");

    // New JSON outside the tables still exports, and the export loads.
    fs::remove_file(edited.join("maps/0FF_Nowhere.json")).unwrap();
    write(&edited, "extra/notes.json", br#"{"note": 1}"#);
    let summary = diff_packs(&base, &edited, &out, &manifest).unwrap();
    assert_eq!(summary.assets, ["extra/notes.json"]);
    PackOverlay::load(&base, &[loaded(&out)]).expect("the exported mod loads");

    let _ = fs::remove_dir_all(&root);
}
