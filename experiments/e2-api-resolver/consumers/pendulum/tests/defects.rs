//! The seven Pendulum defects, each caught fail-closed by the kit.

mod common;

use common::{World, base_files, base_source, kinds, manifest, overlay_source, write_dir};
use consumer_pendulum::{PendulumExt, mount};
use reborn_kit::json::DecodeErrorKind;
use reborn_kit::{
    DiscoveryEntry, ErrorKind, IgnoredReason, MemorySource, PlanError, PlanStatus, SourceMap,
    Strategy, check, discover_mods, open_pack,
};
use serde_json::json;

/// Defect 1: `{"_delete": false}` was a silent no-op. The kit's operator is
/// `$delete`, which must be exactly `true`; the old key is an unknown field.
#[test]
fn defect_1_delete_false_is_rejected_not_ignored() {
    let report = World::new()
        .with_overlay(
            "oops",
            &[(
                "patches/dialogue/market.json",
                r#"{"market.greet": {"$delete": false}}"#,
            )],
        )
        .err()
        .expect("must fail");
    assert!(
        matches!(kinds(&report)[..], [ErrorKind::DeleteMarkerNotTrue]),
        "{report}"
    );
    assert_eq!(report.errors[0].pointer(), "/market.greet/$delete");

    for legacy in [
        r#"{"market.greet": {"_delete": false}}"#,
        r#"{"market.greet": {"_delete": true}}"#,
    ] {
        let report = World::new()
            .with_overlay("old", &[("patches/dialogue/market.json", legacy)])
            .err()
            .expect("must fail");
        let [ErrorKind::Decode(DecodeErrorKind::UnknownField { field, .. })] = &kinds(&report)[..]
        else {
            panic!("{report}")
        };
        assert_eq!(field, "_delete");
    }
}

/// Defect 2: Discovery dropped invalid descriptors and duplicate ids silently.
#[test]
fn defect_2_discovery_reports_every_folder_and_duplicate() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mods = dir.path().join("mods");
    write_dir(
        &mods.join("good"),
        &[("mod.json", manifest("good", "overlay", &json!({})))],
    );
    write_dir(
        &mods.join("broken"),
        &[("mod.json", "{ not json".to_owned())],
    );
    write_dir(
        &mods.join("legacy"),
        &[("pack.json", json!({"id": "legacy"}).to_string())],
    );
    write_dir(
        &mods.join("twin-a"),
        &[("mod.json", manifest("twin", "overlay", &json!({})))],
    );
    write_dir(
        &mods.join("twin-b"),
        &[("mod.json", manifest("twin", "overlay", &json!({})))],
    );
    write_dir(
        &mods.join("art-only-folder"),
        &[("readme.txt", "no descriptor".to_owned())],
    );
    write_dir(&mods, &[("notes.txt", "stray".to_owned())]);

    let mut sources = SourceMap::new();
    let entries = discover_mods::<PendulumExt>(&mods, &[], &mut sources).expect("scan");
    assert_eq!(entries.len(), 7, "every entry is accounted for");
    let legacy = entries.iter().find_map(|e| match e {
        DiscoveryEntry::Invalid { label, error } if label.ends_with("legacy") => Some(&error.kind),
        _ => None,
    });
    assert!(matches!(legacy, Some(ErrorKind::LegacyManifest { .. })));
    let ignored = entries
        .iter()
        .filter(|e| matches!(e, DiscoveryEntry::Ignored { .. }))
        .count();
    assert_eq!(ignored, 2);

    let (schema, _) = consumer_pendulum::schema();
    let root = open_pack::<PendulumExt>(Box::new(base_source()), &mut sources).expect("base");
    let mounted = mount(
        &schema,
        &root,
        &mods,
        &[],
        Strategy::MinimalDisplacement,
        &mut sources,
    )
    .expect("mount");
    assert_eq!(mounted.plan.status, PlanStatus::Blocked);
    assert!(mounted.content.is_none());
    let errors = &mounted.plan.errors;
    assert!(errors.iter().any(|e| matches!(e, PlanError::DuplicateId { id, sources } if id.as_str() == "twin" && sources.len() == 2)));
    assert_eq!(
        errors
            .iter()
            .filter(|e| matches!(e, PlanError::InvalidPack { .. }))
            .count(),
        2
    );
    assert!(
        mounted
            .ignored
            .iter()
            .any(|(_, r)| *r == IgnoredReason::NoDescriptor)
    );
}

/// Defect 3: Diagnostics located keys by substring search. The kit's locations
/// are the parsed tokens: a decoy value spelling the key earlier in the
/// file does not move the reported position.
#[test]
fn defect_3_locations_are_structural_not_textual() {
    let patch =
        "{\n  \"market.greet\": {\n    \"text\": \"colour\",\n    \"colour\": \"red\"\n  }\n}\n";
    let mut w = World::new();
    let report = w
        .with_overlay("decoy", &[("patches/dialogue/market.json", patch)])
        .err()
        .expect("unknown field");
    assert_eq!(report.errors[0].pointer(), "/dialogue/market.greet/colour");
    let rendered = report.render(&w.sources);
    assert!(
        rendered.contains("patches/dialogue/market.json:4:5"),
        "{rendered}"
    );

    let npc = "{\n  \"id\": \"cara\",\n  \"name\": \"faction\",\n  \"faction\": \"nobody\"\n}\n";
    let mut w = World::new();
    let report = w
        .with_overlay("dangling", &[("patches/npcs/cara.json", &json!({"cara": {"$add": serde_json::from_str::<serde_json::Value>(npc).expect("json")}}).to_string())])
        .err()
        .expect("dangling");
    assert!(
        matches!(
            kinds(&report)[..],
            [ErrorKind::DanglingReference {
                target: "factions",
                ..
            }]
        ),
        "{report}"
    );

    let mut root = base_source();
    root.insert("npcs/cara.json", npc);
    let mut w = World::new();
    let base = w.open(root);
    let report = w.load(&[&base]).err().expect("dangling in root");
    let rendered = report.render(&w.sources);
    assert!(
        rendered.contains("npcs/cara.json:4:"),
        "points at the field, not the decoy on line 3: {rendered}"
    );
}

/// Defect 4: `ContentStack::mount` and `validate_packs` were two code paths that
/// could disagree. There is one loader; `check` is `load` without content.
#[test]
fn defect_4_one_loader_for_mounting_and_checking() {
    let bad = [
        (
            "patches/dialogue/market.json",
            r#"{"market.greet": {"speaker": "nobody"}}"#,
        ),
        (
            "patches/factions.json",
            r#"{"wardens": {"hostile": "yes"}}"#,
        ),
    ];
    let mut w = World::new();
    let base = w.open(base_source());
    let overlay = w.open(overlay_source("bad", &bad));
    let loaded = w.load(&[&base, &overlay]).err().expect("load fails");
    let checked = check(&w.schema, &[&base, &overlay], &mut w.sources);
    assert_eq!(loaded.render(&w.sources), checked.render(&w.sources));
    assert_eq!(checked.errors.len(), 2);
    for ((_, path), n) in w.sources.parse_counts() {
        let expected = if path.as_str() == "mod.json" { 1 } else { 2 };
        assert_eq!(
            *n, expected,
            "{path:?}: descriptors parse once on open, tables once per run"
        );
    }
}

/// Defect 5: Records were keyed by file stem in one place and inner id in
/// another, so a same-id record under another file name overwrote silently.
#[test]
fn defect_5_same_id_under_different_file_names_is_a_duplicate() {
    let mut root = base_source();
    root.insert(
        "npcs/ada-copy.json",
        json!({"id": "ada", "name": "Other Ada", "faction": "wardens"}).to_string(),
    );
    let mut w = World::new();
    let base = w.open(root);
    let report = w.load(&[&base]).err().expect("duplicate");
    let [
        ErrorKind::DuplicateRecord {
            table: "npcs",
            first,
            ..
        },
    ] = &kinds(&report)[..]
    else {
        panic!("{report}")
    };
    let first_file = w
        .sources
        .file(first.file)
        .expect("file")
        .path
        .as_str()
        .to_owned();
    assert!(first_file.starts_with("npcs/ada"), "{first_file}");

    let mut root = base_source();
    root.insert(
        "dialogue/more.json",
        json!({"market.greet": {"speaker": "brun", "text": "Mine now."}}).to_string(),
    );
    let mut w = World::new();
    let base = w.open(root);
    let report = w.load(&[&base]).err().expect("merged dir duplicate");
    assert!(
        matches!(
            kinds(&report)[..],
            [ErrorKind::DuplicateRecord {
                table: "dialogue",
                ..
            }]
        ),
        "{report}"
    );

    let add_existing =
        r#"{"ada": {"$add": {"id": "ada", "name": "Ada II", "faction": "wardens"}}}"#;
    let report = World::new()
        .with_overlay("again", &[("patches/npcs/x.json", add_existing)])
        .err()
        .expect("add");
    assert!(
        matches!(
            kinds(&report)[..],
            [ErrorKind::AddExisting { table: "npcs", .. }]
        ),
        "{report}"
    );

    let twice = [
        (
            "patches/dialogue/a.json",
            r#"{"docks.warn": {"text": "A"}}"#,
        ),
        (
            "patches/dialogue/b.json",
            r#"{"docks.warn": {"text": "B"}}"#,
        ),
    ];
    let report = World::new()
        .with_overlay("twice", &twice)
        .err()
        .expect("twice");
    assert!(
        matches!(
            kinds(&report)[..],
            [ErrorKind::DuplicateRecord {
                table: "dialogue",
                ..
            }]
        ),
        "{report}"
    );
}

/// Defect 6: `mod.json` accepted any field.
#[test]
fn defect_6_unknown_manifest_fields_are_rejected() {
    let cases = [
        (
            manifest("p", "overlay", &json!({"priority": 3})),
            "/priority",
        ),
        (
            manifest(
                "p",
                "overlay",
                &json!({"game": {"pendulum": {"era": "dusk", "tint": 1}}}),
            ),
            "/game/pendulum/tint",
        ),
    ];
    for (text, pointer) in cases {
        let err = open_pack::<PendulumExt>(
            Box::new(MemorySource::new("mods/p").with("mod.json", text)),
            &mut SourceMap::new(),
        )
        .expect_err("rejected");
        assert_eq!(err.pointer(), pointer);
    }
    let other_game = manifest("p", "overlay", &json!({"game": {"another": {}}}));
    let err = open_pack::<PendulumExt>(
        Box::new(MemorySource::new("mods/p").with("mod.json", other_game)),
        &mut SourceMap::new(),
    )
    .expect_err("wrong game");
    assert!(matches!(err.kind, ErrorKind::WrongGame { .. }), "{err}");
}

/// Defect 7: `schema_version` defaulted to 1 and was never compared.
#[test]
fn defect_7_schema_version_is_required_and_checked() {
    let open = |text: String| {
        open_pack::<PendulumExt>(
            Box::new(MemorySource::new("mods/p").with("mod.json", text)),
            &mut SourceMap::new(),
        )
        .expect_err("rejected")
        .kind
    };
    let newer = manifest(
        "p",
        "overlay",
        &json!({"schema_version": 2, "future_field": true}),
    );
    assert!(matches!(
        open(newer),
        ErrorKind::UnsupportedSchemaVersion { found: Some(2), .. }
    ));
    let stringly = manifest("p", "overlay", &json!({"schema_version": "1"}));
    assert!(matches!(
        open(stringly),
        ErrorKind::UnsupportedSchemaVersion { found: None, .. }
    ));
    let missing =
        json!({"id": "p", "name": "p", "version": "1.0.0", "kind": "overlay"}).to_string();
    assert!(matches!(
        open(missing),
        ErrorKind::Decode(DecodeErrorKind::MissingField { .. })
    ));
    let _ = base_files();
}
