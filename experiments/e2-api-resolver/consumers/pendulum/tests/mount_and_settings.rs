//! The whole Pendulum mod flow through the kit: discovery, resolution and
//! loading in one call, and `pack_order` settings migrated to entries.
//! The settings fixture is invented values in the shape of Pendulum's v1
//! `PlayerSettings` schema.

mod common;

use common::{base_source, manifest, write_dir};
use consumer_pendulum::settings::PendulumSettings;
use consumer_pendulum::{PendulumExt, mount};
use reborn_kit::settings::load as load_settings;
use reborn_kit::{
    KnownPack, MigrationContext, ModEntry, Notice, PackId, PackKind, PlanStatus, RecordKey,
    SourceMap, Strategy, open_pack,
};
use serde_json::json;
use std::fs;

const V1: &str = include_str!("fixtures/settings_v1.json");

fn id(s: &str) -> PackId {
    PackId::new(s).expect("id")
}

fn mods_dir() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    let mods = dir.path().join("mods");
    write_dir(
        &mods.join("night-market"),
        &[
            (
                "mod.json",
                manifest(
                    "night-market",
                    "overlay",
                    &json!({"load_after": ["lantern-quest"]}),
                ),
            ),
            (
                "patches/dialogue/market.json",
                json!({"market.greet": {"text": "Lanterns, two for one!"}}).to_string(),
            ),
        ],
    );
    write_dir(
        &mods.join("lantern-quest"),
        &[
            ("mod.json", manifest("lantern-quest", "overlay", &json!({}))),
            (
                "patches/dialogue/market.json",
                json!({"market.greet": {"text": "Have you seen my lantern?"}}).to_string(),
            ),
        ],
    );
    dir
}

#[test]
fn new_packs_mount_enabled_in_rule_order() {
    let dir = mods_dir();
    let (schema, tables) = consumer_pendulum::schema();
    let mut sources = SourceMap::new();
    let root = open_pack::<PendulumExt>(Box::new(base_source()), &mut sources).expect("base");
    let mounted = mount(
        &schema,
        &root,
        &dir.path().join("mods"),
        &[],
        Strategy::MinimalDisplacement,
        &mut sources,
    )
    .expect("mount");
    assert_eq!(
        mounted.plan.status,
        PlanStatus::Ready,
        "{:?}",
        mounted.plan.errors
    );
    let order: Vec<&str> = mounted.plan.load_order.iter().map(PackId::as_str).collect();
    assert_eq!(order, ["base_sim", "lantern-quest", "night-market"]);
    let content = mounted.content.expect("content");
    let line = &content.table(&tables.dialogue).expect("dialogue")[&RecordKey::str("market.greet")];
    assert_eq!(line.text, "Lanterns, two for one!");
}

#[test]
fn a_player_order_against_the_rules_is_refused_with_a_suggestion() {
    let dir = mods_dir();
    let (schema, _) = consumer_pendulum::schema();
    let mut sources = SourceMap::new();
    let root = open_pack::<PendulumExt>(Box::new(base_source()), &mut sources).expect("base");
    let entries = vec![
        ModEntry {
            id: id("night-market"),
            enabled: true,
        },
        ModEntry {
            id: id("lantern-quest"),
            enabled: true,
        },
    ];
    let mods = dir.path().join("mods");
    let mounted = mount(
        &schema,
        &root,
        &mods,
        &entries,
        Strategy::MinimalDisplacement,
        &mut sources,
    )
    .expect("mount");
    assert_eq!(mounted.plan.status, PlanStatus::NeedsReorder);
    assert!(
        mounted.content.is_none(),
        "nothing loads until the player accepts"
    );
    let suggestion = mounted.plan.suggestion.expect("one-click fix");
    let again = mount(
        &schema,
        &root,
        &mods,
        &suggestion.entries,
        Strategy::MinimalDisplacement,
        &mut sources,
    )
    .expect("mount");
    assert_eq!(again.plan.status, PlanStatus::Ready);
    assert!(again.content.is_some());
}

fn context() -> MigrationContext {
    let known = |raw: &str, kind, path: &str| KnownPack {
        id: id(raw),
        kind,
        path: path.into(),
        enabled_by_default: true,
    };
    MigrationContext {
        packs: vec![
            known("base_sim", PackKind::Base, "packs/base_sim"),
            known("sandbox", PackKind::Sandbox, "packs/sandbox"),
            known("lantern-quest", PackKind::Overlay, "packs/lantern-quest"),
            known("night-market", PackKind::Overlay, "mods/night-market"),
            known("unused-pack", PackKind::Overlay, "mods/unused-pack"),
        ],
    }
}

#[test]
fn pack_order_becomes_a_root_and_explicit_entries() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("settings.json");
    fs::write(&path, V1).expect("write");
    let loaded = load_settings::<PendulumSettings>(&path, &context());
    let [
        Notice::Migrated {
            from: 1,
            to: 2,
            dropped,
        },
    ] = &loaded.notices[..]
    else {
        panic!("{:?}", loaded.notices)
    };
    assert_eq!(
        dropped.iter().map(ToString::to_string).collect::<Vec<_>>(),
        ["/launcher_seen"],
        "reported, not silent"
    );
    let mods = &loaded.settings.mods;
    assert_eq!(mods.root, Some(id("base_sim")));
    assert_eq!(
        mods.entries,
        [
            ModEntry {
                id: id("lantern-quest"),
                enabled: true
            },
            ModEntry {
                id: id("night-market"),
                enabled: true
            },
            ModEntry {
                id: id("unused-pack"),
                enabled: false
            },
        ]
    );
    assert!(loaded.settings.game.graphics.fullscreen);
    assert_eq!(fs::read_to_string(&path).expect("read"), V1);
}

#[test]
fn unresolvable_or_repeated_pack_order_is_set_aside() {
    for bad in [
        V1.replace("packs/lantern-quest", "packs/deleted-pack"),
        V1.replace("\"night-market\"]", "\"lantern-quest\"]"),
        V1.replace("\"base_sim\", ", ""),
    ] {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("settings.json");
        fs::write(&path, &bad).expect("write");
        let loaded = load_settings::<PendulumSettings>(&path, &context());
        assert!(
            matches!(loaded.notices[..], [Notice::Damaged { .. }]),
            "{bad}: {:?}",
            loaded.notices
        );
        assert!(!path.exists());
    }
}

#[test]
fn a_file_without_any_version_is_pendulum_v1() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("settings.json");
    fs::write(&path, r#"{"pack_order": ["sandbox"]}"#).expect("write");
    let loaded = load_settings::<PendulumSettings>(&path, &context());
    assert!(matches!(
        loaded.notices[..],
        [Notice::Migrated { from: 1, .. }]
    ));
    assert_eq!(loaded.settings.mods.root, Some(id("sandbox")));
}
