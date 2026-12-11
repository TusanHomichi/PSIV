//! E6 invariants on the PSIV consumer: `PackKind` replaces `replaces_base`
//! and the separate total-conversion path; shareability is preserved; the
//! descriptor is separate from the build `manifest.json`; vanilla saves stay
//! in `saves/`; art-only is decided from the files the loader used.

mod common;

use common::{ART, World, base_source, kinds, manifest, overlay_source, overlay_with};
use consumer_psiv::PRESENTATION;
use reborn_kit::{
    ErrorKind, MemorySource, PackKind, SaveCause, SaveScope, ShareError, ShareNotice, open_pack,
    save_dir, save_plan,
};
use serde_json::json;
use std::path::Path;

#[test]
fn art_only_packs_keep_vanilla_saves_even_when_they_retire_a_palette_redirect() {
    let mut w = World::new();
    let content = w
        .with_overlay(
            "hd-art",
            &[
                ("assets/maps/001.png", b"new art"),
                ("assets/portraits/hero.png", b"new face"),
            ],
        )
        .expect("loads");
    let plan = save_plan(&content, &PRESENTATION);
    assert_eq!(plan.scope, SaveScope::Vanilla);
    assert_eq!(
        plan.art_only
            .iter()
            .map(reborn_kit::PackId::as_str)
            .collect::<Vec<_>>(),
        ["hd-art"]
    );
    assert_eq!(
        save_dir(Path::new("/u/saves"), &plan.scope),
        Path::new("/u/saves")
    );
}

#[test]
fn any_data_change_isolates_saves_and_says_why() {
    type Files<'a> = Vec<(&'a str, &'a [u8])>;
    let cases: [(&str, Files<'_>, SaveCause); 3] = [
        (
            "cheap-tonic",
            vec![("patches/items.json", br#"{"1": {"price": 1}}"#)],
            SaveCause::Patch {
                target: rel("items.json"),
            },
        ),
        (
            "sneaky",
            vec![
                ("assets/maps/001.png", b"art"),
                ("assets/data/odd.bin", b"x"),
            ],
            SaveCause::Asset {
                target: rel("data/odd.bin"),
            },
        ),
        (
            "art-and-text",
            vec![
                ("assets/maps/001.png", b"art"),
                (
                    "patches/text/dialogue.json",
                    br#"{"1": {"lines": ["Hi."]}}"#,
                ),
            ],
            SaveCause::Patch {
                target: rel("text/dialogue.json"),
            },
        ),
    ];
    for (id, files, cause) in cases {
        let mut w = World::new();
        let content = w.with_overlay(id, &files).expect("loads");
        let plan = save_plan(&content, &PRESENTATION);
        assert_eq!(
            plan.scope,
            SaveScope::Profile {
                slug: id.to_owned()
            }
        );
        assert_eq!(plan.affecting[0].1, [cause], "{id}");
        assert_eq!(
            save_dir(Path::new("/u/saves"), &plan.scope),
            Path::new("/u/saves/mods").join(id),
            "never saves/mods/base"
        );
    }
}

#[test]
fn a_game_extension_that_changes_saves_isolates_an_art_only_pack() {
    let mut w = World::new();
    let base = w.open(base_source());
    let ext = json!({"game": {"psiv": {"entry_map": 1}}});
    let overlay = w.open(overlay_with(
        "new-start",
        &ext,
        &[("assets/maps/001.png", b"art")],
    ));
    let content = w.load(&[&base, &overlay]).expect("loads");
    let plan = save_plan(&content, &PRESENTATION);
    assert_eq!(plan.affecting[0].1, [SaveCause::GameExtension]);
}

#[test]
fn non_base_roots_never_share_the_vanilla_folder() {
    let mut w = World::new();
    let mut sandbox = base_source();
    sandbox.insert("mod.json", manifest("starter", "sandbox", &json!({})));
    let root = w.open(sandbox);
    let content = w.load(&[&root]).expect("loads");
    let plan = save_plan(&content, &PRESENTATION);
    assert_eq!(
        plan.scope,
        SaveScope::Profile {
            slug: "starter".into()
        }
    );
    assert_eq!(
        plan.affecting[0].1,
        [SaveCause::Root {
            kind: PackKind::Sandbox
        }]
    );
}

#[test]
fn the_descriptor_is_mod_json_and_never_the_build_manifest() {
    let mut w = World::new();
    let base = w.open(base_source());
    let content = w.load(&[&base]).expect("both files coexist");
    assert_eq!(
        content
            .table(&w.tables.build_manifest)
            .expect("manifest")
            .len(),
        1
    );

    let only_build_manifest =
        MemorySource::new("mods/stray").with("manifest.json", r#"{"maps": []}"#);
    let err = open_pack::<consumer_psiv::PsivExt>(Box::new(only_build_manifest), &mut w.sources)
        .expect_err("no descriptor");
    assert!(matches!(err.kind, ErrorKind::MissingManifest));

    let confused = MemorySource::new("mods/confused").with(
        "mod.json",
        manifest("confused", "overlay", &json!({"maps": []})),
    );
    let err = open_pack::<consumer_psiv::PsivExt>(Box::new(confused), &mut w.sources)
        .expect_err("unknown field");
    assert_eq!(err.pointer(), "/maps");

    let report = World::new()
        .with_overlay(
            "rehash",
            &[(
                "patches/manifest.json",
                br#"{"1": {"source_sha1": "beef"}}"#,
            )],
        )
        .err()
        .expect("read-only");
    assert!(
        matches!(
            kinds(&report)[..],
            [ErrorKind::ReadOnlyField {
                table: "build_manifest",
                ..
            }]
        ),
        "{report}"
    );
}

#[test]
fn total_conversions_are_roots_by_kind_not_a_flag() {
    let mut w = World::new();
    let mut tc = base_source();
    tc.insert(
        "mod.json",
        manifest("other-world", "total_conversion", &json!({})),
    );
    let root = w.open(tc);
    let art = w.open(overlay_source("art", &[("assets/maps/001.png", b"art")]));
    let content = w
        .load(&[&root, &art])
        .expect("an overlay applies over a TC like over base");
    assert_eq!(content.packs[0].kind, PackKind::TotalConversion);

    let legacy = MemorySource::new("mods/old-tc").with(
        "mod.json",
        manifest("old-tc", "overlay", &json!({"replaces_base": true})),
    );
    let err = open_pack::<consumer_psiv::PsivExt>(Box::new(legacy), &mut w.sources)
        .expect_err("flag is gone");
    assert_eq!(err.pointer(), "/replaces_base");

    let overlay_with_tables = w.open(overlay_source("loose", &[("items.json", b"[]")]));
    let base = w.open(base_source());
    let report = w
        .load(&[&base, &overlay_with_tables])
        .err()
        .expect("overlays use patches/");
    assert!(
        matches!(
            kinds(&report)[..],
            [ErrorKind::UnexpectedFile {
                kind: PackKind::Overlay,
                ..
            }]
        ),
        "{report}"
    );
}

#[test]
fn shareability_guard_is_preserved() {
    let (schema, _) = consumer_psiv::schema();
    let mut w = World::new();
    let base = w.open(base_source());
    let root_content = w.load(&[&base]).expect("base");

    let err = reborn_kit::ensure_shareable(&schema, &base, &base, &root_content, &mut w.sources)
        .expect_err("base");
    assert!(matches!(err, ShareError::BaseKind { .. }));

    let copy = w.open(overlay_source("copy", &[("assets/maps/001.png", ART)]));
    let Err(ShareError::Leaks(leaks)) =
        reborn_kit::ensure_shareable(&schema, &copy, &base, &root_content, &mut w.sources)
    else {
        panic!("identical copy must be refused")
    };
    assert_eq!(
        leaks,
        [ShareNotice::IdenticalRootAsset {
            path: rel("maps/001.png")
        }]
    );

    let tags = br#"{"0": {"tags": ["ring", "starter", "shiny"]}}"#;
    let edit = w.open(overlay_source(
        "edit",
        &[
            ("assets/maps/001.png", b"original art"),
            ("patches/items.json", tags),
        ],
    ));
    let notes = reborn_kit::ensure_shareable(&schema, &edit, &base, &root_content, &mut w.sources)
        .expect("notes only");
    assert_eq!(notes.len(), 2);
    assert!(notes.contains(&ShareNotice::ReplacedRootAsset {
        path: rel("maps/001.png")
    }));
    assert!(notes.iter().any(|n| matches!(n, ShareNotice::WholeRootArray { table: "items", pointer, .. } if pointer.to_string() == "/tags")));
}

fn rel(s: &str) -> reborn_kit::RelPath {
    reborn_kit::RelPath::parse(s).expect("path")
}
