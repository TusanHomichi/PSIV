//! The published schemas: exactly what this build generates, and, checked
//! by an independent Draft 2020-12 validator, accepting what the game's own
//! decoders accept on the same inputs.

use super::super::test_fixtures::{docs_schemas_dir, write_mod_patch};
use super::*;
use crate::mods::ext::parse_manifest;
use crate::mods::schema_gen::{
    MOD_PROFILE_SCHEMA_FILE, MOD_SCHEMA_FILE, SCENE_SCHEMA_FILE, check_mod_schemas,
    generate_mod_schemas,
};
use crate::settings::{PlayerSettings, SETTINGS_SCHEMA_FILE};
use kit_settings::{MigrationContext, Store};
use serde_json::Value;

/// The Draft 2020-12 validator for the generated schema `rel`.
pub(super) fn validator(rel: &str) -> jsonschema::Validator {
    let schemas = generate_mod_schemas();
    let text = schemas
        .get(rel)
        .unwrap_or_else(|| panic!("no schema {rel}"));
    let schema: Value = serde_json::from_str(text).unwrap();
    jsonschema::draft202012::new(&schema).unwrap_or_else(|e| panic!("{rel}: {e}"))
}

#[test]
fn the_published_schemas_are_what_this_build_generates() {
    if let Err(problems) = check_mod_schemas(&docs_schemas_dir()) {
        panic!("{}", problems.join("\n"));
    }
    let schemas = generate_mod_schemas();
    assert!(
        !schemas.contains_key("patches/manifest.schema.json"),
        "the build record takes no patch"
    );
    for (rel, text) in &schemas {
        let schema: Value = serde_json::from_str(text).unwrap();
        jsonschema::draft202012::new(&schema).unwrap_or_else(|e| panic!("{rel}: {e}"));
    }
}

#[test]
fn the_mod_json_schema_and_the_parser_agree() {
    let schema = validator(MOD_SCHEMA_FILE);
    let overlay = |extra: Value| super::super::test_fixtures::overlay_json("m", &extra);
    let cases = [
        overlay(json!({})),
        overlay(json!({"requires": {"psiv": "^1"}, "load_after": ["other"]})),
        overlay(json!({"authors": ["A"], "description": "d"})),
        overlay(json!({"game": {"psiv": {"entry_map": 16, "entry_spawn": 1}}})),
        overlay(json!({"game": {"psiv": {"entry_map": 16}}})),
        overlay(json!({"game": {"psiv": {"entry_spawn": 1}}})),
        overlay(json!({"game": {"psiv": {"entry_map": null, "entry_spawn": 1}}})),
        overlay(json!({"game": {"psiv": {"entry_map": 70000}}})),
        overlay(json!({"game": {"other": {}}})),
        overlay(json!({"game": {"psiv": []}})),
        overlay(json!({"game": {"psiv": [16, 1]}})),
        overlay(json!({"format_version": 1})),
        overlay(json!({"enabled": true})),
        overlay(json!({"kind": "plugin"})),
        overlay(json!({"id": "Not An Id"})),
        overlay(json!({"version": "one"})),
        overlay(json!({"kind": "total_conversion"})),
    ];
    for case in cases {
        let parsed = parse_manifest(&case);
        assert_eq!(
            schema.is_valid(&case),
            parsed.is_ok(),
            "{case}: parser says {parsed:?}"
        );
    }
}

#[test]
fn the_settings_schema_and_the_store_agree() {
    let schema = validator(SETTINGS_SCHEMA_FILE);
    let current = |game: Value| json!({"format_version": 3, "mods": {"entries": []}, "game": game});
    let cases = [
        current(json!({})),
        current(json!({"audio": {"master_pct": 40, "fm_pct": 100}})),
        current(json!({"audio": {"fm_pct": 101}})),
        current(json!({"graphics": {"ui_scale_pct": 125, "monitor_index": 3}})),
        current(json!({"graphics": {"ui_scale_pct": 110}})),
        current(json!({"graphics": {"monitor_index": 16}})),
        current(json!({"input": {"bindings": {"fly": {}}}})),
        current(json!({"surprise": true})),
        current(json!([])),
        current(json!({"audio": []})),
        current(json!({"graphics": []})),
        current(json!({"input": []})),
        json!({"format_version": 3, "mods": [], "game": {}}),
        json!({"format_version": 3, "mods": {"entries": [["a", false]]}, "game": {}}),
        json!({"format_version": 3, "mods": {"entries": [{"id": "a", "enabled": false}]}, "game": {}}),
        json!({"format_version": 3, "mods": {"entries": [{"id": "Not An Id", "enabled": true}]}, "game": {}}),
    ];
    for (i, case) in cases.into_iter().enumerate() {
        let dir = scratch_dir(&format!("schema-settings-{i}"));
        let path = dir.join("settings.json");
        fs::write(&path, case.to_string()).unwrap();
        let store = Store::<PlayerSettings>::open(&path, &MigrationContext::default());
        let accepted = match &store {
            Store::Writable(inner) => inner.notices().is_empty(),
            Store::Locked(_) => false,
        };
        assert_eq!(schema.is_valid(&case), accepted, "{case}: {store:?}");
    }
}

#[test]
fn patch_schemas_and_the_loader_agree_on_dialogue_shorthands() {
    let schema = validator("patches/dialogue/trees.schema.json");
    let entry = |patch: Value| json!({"trees": {"1": {"entries": patch}}});
    let cases = [
        entry(json!({"1": {"replace": [["Original", "Changed"]]}})),
        entry(json!({"0": {"lines": [["One"], ["Two"]], "keep_portrait": false}})),
        entry(json!({"1": {"lines": ["Solo"]}})),
        entry(json!({"$add": {"2": {"lines": ["Brand new."]}}})),
        entry(json!({"1": {"replace": [["Original", "x"]], "lines": ["y"]}})),
        entry(json!({"1": {"keep_portrait": true}})),
        entry(json!({"1": {"replace": [["", "x"]]}})),
        entry(json!({"1": {"replace": [["Original"]]}})),
        entry(json!({"1": {"lines": []}})),
        entry(json!({"1": {"lines": ["y"], "text": "y"}})),
        entry(json!({"$add": {"2": {"replace": [["a", "b"]]}}})),
        entry(json!({"1": {"say": "hi"}})),
    ];
    for (i, case) in cases.into_iter().enumerate() {
        let (_scratch, base, mods) = synthetic(&format!("schema-dialogue-{i}"));
        let m = init_mod(&mods, "m", &json!({}));
        write_mod_patch(&m, "dialogue/trees.json", &case);
        let loaded = boot(&base, &mods, &entries(&[("m", true)]));
        assert_eq!(
            schema.is_valid(&case),
            loaded.is_ok(),
            "{case}: loader says {:?}",
            loaded.err()
        );
    }
}

#[test]
fn the_profile_and_scene_schemas_accept_what_their_types_read() {
    let profile = validator(MOD_PROFILE_SCHEMA_FILE);
    let good = json!({"format_version": 1, "mods": [{"id": "a", "name": "A", "version": "1.0.0"}]});
    for (case, ok) in [
        (good.clone(), true),
        (json!({"format_version": 2, "mods": []}), false),
        (json!({"format_version": 1, "mods": [{"id": "a"}]}), false),
        (json!({"format_version": 1, "mods": [], "extra": 1}), false),
    ] {
        assert_eq!(profile.is_valid(&case), ok, "{case}");
        let decoded = serde_json::from_value::<ModProfile>(case.clone())
            .is_ok_and(|p| p.format_version == MOD_PROFILE_FORMAT_VERSION);
        assert_eq!(decoded, ok, "{case}");
    }

    let scene = validator(SCENE_SCHEMA_FILE);
    let program = json!({
        "format_version": crate::DATA_SCENE_FORMAT_VERSION,
        "name": "Welcome",
        "event_id": 8,
        "ops": [{"op": "play_sound", "id": 226}]
    });
    let decoded = serde_json::from_value::<crate::DataSceneProgram>(program.clone());
    assert!(decoded.is_ok(), "{decoded:?}");
    assert!(scene.is_valid(&program));
    let mut blank = program.clone();
    blank["name"] = json!(" ");
    assert!(!scene.is_valid(&blank));
}
