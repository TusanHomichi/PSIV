//! Overlay layering, manifest parsing, and load-order overrides for the test
//! game.

use super::{Scratch, TestManifest, engine, write};
use kit_pack::{
    LoadOrderOverrides, Manifest, Overlay, discover_enabled_mods_with_overrides, init_mod_dir,
    load_mod,
};
use serde_json::{Value, json};
use std::path::Path;

fn write_base(base: &Path) {
    write(base, "index.json", "{\"rooms\": []}\n");
    write(
        base,
        "items.json",
        "{\"item_count\": 1, \"items\": [{\"id\": 1, \"name\": \"Rope\", \"price\": 10}]}\n",
    );
    write(base, "art/rope.png", "base");
}

fn new_mod(root: &Path, id: &str, order: i32) {
    let mut manifest = TestManifest::new(id, id, "1.0.0");
    manifest.order = order;
    init_mod_dir(root, &manifest).unwrap();
}

#[test]
fn overlay_patches_tables_in_memory_and_latest_mod_asset_wins() {
    let dir = Scratch::new("overlay-layers");
    let base = dir.join("base");
    write_base(&base);
    let mods_dir = dir.join("mods");
    new_mod(&mods_dir.join("a"), "a", 10);
    write(
        &mods_dir.join("a"),
        "patches/items.json",
        "{\"items\": {\"1\": {\"price\": 12}}}",
    );
    write(&mods_dir.join("a"), "assets/art/rope.png", "a");
    new_mod(&mods_dir.join("b"), "b", 20);
    write(&mods_dir.join("b"), "assets/art/rope.png", "b");

    let mods = discover_enabled_mods_with_overrides::<TestManifest>(
        &mods_dir,
        &LoadOrderOverrides::default(),
    )
    .unwrap();
    let overlay = Overlay::build(engine(), &base, &mods).unwrap();

    let items: Value = serde_json::from_str(&overlay.read_text("items.json").unwrap()).unwrap();
    assert_eq!(items["items"][0]["price"], json!(12));
    assert_eq!(overlay.patched_files(), ["items.json"]);
    assert_eq!(
        overlay.provenance().get("items.json").map(String::as_str),
        Some("a")
    );
    assert_eq!(overlay.read_asset_bytes("art/rope.png").unwrap(), b"b");
    assert_eq!(overlay.asset_layer("art/rope.png"), Some(1));
    assert_eq!(
        std::fs::read_to_string(base.join("items.json")).unwrap(),
        "{\"item_count\": 1, \"items\": [{\"id\": 1, \"name\": \"Rope\", \"price\": 10}]}\n",
        "the base pack is never written"
    );
}

#[test]
fn overlay_refuses_a_pack_manifest_patch_and_a_table_replaced_as_an_asset() {
    let dir = Scratch::new("overlay-refusals");
    let base = dir.join("base");
    write_base(&base);

    let manifest_mod = dir.join("m1");
    new_mod(&manifest_mod, "m1", 1);
    write(&manifest_mod, "patches/index.json", "{}");
    let mods = [load_mod::<TestManifest>(&manifest_mod).unwrap()];
    let err = Overlay::build(engine(), &base, &mods).unwrap_err();
    assert!(err.detail.contains("index.json cannot be patched"), "{err}");

    let asset_mod = dir.join("m2");
    new_mod(&asset_mod, "m2", 1);
    write(&asset_mod, "assets/items.json", "{}");
    let mods = [load_mod::<TestManifest>(&asset_mod).unwrap()];
    let err = Overlay::build(engine(), &base, &mods).unwrap_err();
    assert!(err.detail.contains("patches/items.json"), "{err}");
}

#[test]
fn total_conversion_is_isolated_from_the_base_pack() {
    let dir = Scratch::new("overlay-tc");
    let base = dir.join("base");
    write_base(&base);
    let tc = dir.join("tc");
    let mut manifest = TestManifest::new("tc", "TC", "1.0.0");
    manifest.replaces_base = true;
    init_mod_dir(&tc, &manifest).unwrap();
    write(&tc, "pack/index.json", "{\"rooms\": []}");

    let mods = [load_mod::<TestManifest>(&tc).unwrap()];
    let overlay = Overlay::build(engine(), &base, &mods).unwrap();
    assert!(overlay.is_isolated_from_base());
    assert!(overlay.has_total_conversion());
    assert!(overlay.is_file("index.json"));
    assert!(
        !overlay.is_file("items.json"),
        "base files are not inherited"
    );
}

#[test]
fn load_order_overrides_enable_disable_and_order_mods() {
    let dir = Scratch::new("load-order");
    new_mod(&dir.join("a"), "a", 10);
    new_mod(&dir.join("b"), "b", 20);
    let mut off = TestManifest::new("c", "c", "1.0.0");
    off.enabled = false;
    init_mod_dir(&dir.join("c"), &off).unwrap();

    let ids = |overrides: &LoadOrderOverrides| -> Vec<String> {
        discover_enabled_mods_with_overrides::<TestManifest>(&dir, overrides)
            .unwrap()
            .into_iter()
            .map(|m| m.manifest.id)
            .collect()
    };
    assert_eq!(ids(&LoadOrderOverrides::default()), ["a", "b"]);
    assert_eq!(
        ids(&LoadOrderOverrides {
            enabled: vec!["c".to_owned()],
            disabled: vec!["a".to_owned()],
            load_order: vec!["c".to_owned()],
        }),
        ["c", "b"]
    );
}

#[test]
fn manifest_rejects_unknown_fields_and_names_the_product_on_version_mismatch() {
    let dir = Scratch::new("manifest");
    let root = dir.join("m");
    write(
        &root,
        "mod.json",
        "{\"format_version\": 1, \"id\": \"m\", \"name\": \"M\", \"version\": \"1\", \"colour\": 1}",
    );
    let err = load_mod::<TestManifest>(&root).unwrap_err();
    assert!(err.detail.contains("colour"), "{err}");

    write(
        &root,
        "mod.json",
        "{\"format_version\": 1, \"id\": \"m\", \"name\": \"M\", \"version\": \"1\", \"pack_format_version\": 9}",
    );
    let err = load_mod::<TestManifest>(&root).unwrap_err();
    assert!(err.detail.contains("update TestGame"), "{err}");

    write(
        &root,
        "mod.json",
        "{\"format_version\": 1, \"id\": \"m\", \"name\": \"M\", \"version\": \"1\", \"entry_room\": 0}",
    );
    let err = load_mod::<TestManifest>(&root).unwrap_err();
    assert!(err.detail.contains("title room"), "{err}");

    write(
        &root,
        "mod.json",
        "{\"format_version\": 1, \"id\": \"m\", \"name\": \"M\", \"version\": \"1\", \"entry_room\": 4}",
    );
    let loaded = load_mod::<TestManifest>(&root).unwrap();
    assert_eq!(loaded.manifest.entry_room, Some(4));
    assert_eq!(
        loaded.manifest.pack_format_version(),
        3,
        "defaults to the current pack format"
    );
    assert!(TestManifest::KEYS.contains(&"entry_room"));
    let mut bad = loaded.manifest;
    bad.entry_room = Some(0);
    let err = bad.validate(&root.join("mod.json")).unwrap_err();
    assert!(err.detail.contains("title room"), "{err}");
}
