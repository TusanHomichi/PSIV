//! E9 on the PSIV consumer: v1 and v2 files migrate to the unified layout
//! with explicit mod entries; nothing is written until the first save.
//! The fixtures are invented values in the shape of PSIV's v1 schema (git
//! `743c48ac^`) and v2 schema (today).

use consumer_psiv::settings::PsivSettings;
use reborn_kit::settings::{Damage, load};
use reborn_kit::{
    Candidate, KnownPack, MigrationContext, ModEntry, ModInfo, Notice, PackId, PackKind,
    Persistence, PlanStatus, ResolveInput, Strategy, resolve,
};
use std::fs;

const V1: &str = include_str!("fixtures/settings_v1.json");
const V2: &str = include_str!("fixtures/settings_v2.json");

fn id(s: &str) -> PackId {
    PackId::new(s).expect("id")
}

fn known(raw: &str, kind: PackKind, enabled_by_default: bool) -> KnownPack {
    KnownPack {
        id: id(raw),
        kind,
        path: format!("mods/{raw}").into(),
        enabled_by_default,
    }
}

fn context() -> MigrationContext {
    MigrationContext {
        packs: vec![
            known("base", PackKind::Base, true),
            known("bigger-shops", PackKind::Overlay, true),
            known("quiet-start", PackKind::Overlay, true),
            known("loud-bells", PackKind::Overlay, true),
            known("off-by-default", PackKind::Overlay, false),
            known("other-world", PackKind::TotalConversion, false),
        ],
    }
}

fn entries(list: &[(&str, bool)]) -> Vec<ModEntry> {
    list.iter()
        .map(|(raw, enabled)| ModEntry {
            id: id(raw),
            enabled: *enabled,
        })
        .collect()
}

fn write(text: &str) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("settings.json");
    fs::write(&path, text).expect("write");
    (dir, path)
}

#[test]
fn v1_migrates_through_v2_and_keeps_the_original_on_first_save() {
    let (dir, path) = write(V1);
    let mut loaded = load::<PsivSettings>(&path, &context());
    assert!(matches!(
        loaded.notices[..],
        [Notice::Migrated { from: 1, to: 3, .. }]
    ));
    let s = &loaded.settings;
    assert_eq!(s.game.graphics.aspect_mode, "widescreen");
    assert_eq!(s.game.graphics.ui_scale_pct, 100, "v2 default added");
    assert_eq!(
        s.mods.entries,
        entries(&[
            ("bigger-shops", true),
            ("quiet-start", true),
            ("loud-bells", false),
            ("off-by-default", false),
            ("other-world", false),
        ])
    );
    assert_eq!(
        fs::read_to_string(&path).expect("read"),
        V1,
        "loading never writes"
    );

    let settings = loaded.settings.clone();
    let Persistence::Writable(file) = &mut loaded.persistence else {
        panic!("writable")
    };
    file.save(&settings).expect("save");
    assert_eq!(
        fs::read_to_string(dir.path().join("settings.json.v1.bak")).expect("bak"),
        V1
    );
    let again = load::<PsivSettings>(&path, &context());
    assert!(again.notices.is_empty());
    assert_eq!(again.settings, settings);
}

#[test]
fn v2_migrates_with_explicit_entries_for_every_known_pack() {
    let (_dir, path) = write(V2);
    let loaded = load::<PsivSettings>(&path, &context());
    assert_eq!(loaded.settings.game.audio.master_pct, 90);
    assert_eq!(
        loaded.settings.mods.entries,
        entries(&[
            ("loud-bells", false),
            ("bigger-shops", true),
            ("off-by-default", false),
            ("other-world", false),
            ("quiet-start", true),
        ])
    );
}

#[test]
fn migrated_entries_resolve_without_new_pack_surprises() {
    let (_dir, path) = write(V2);
    let loaded = load::<PsivSettings>(&path, &context());
    let infos: Vec<ModInfo> = context()
        .packs
        .iter()
        .map(|p| ModInfo {
            id: p.id.clone(),
            version: semver::Version::new(1, 0, 0),
            kind: p.kind,
            relations: reborn_kit::Relations::default(),
            source: p.path.display().to_string(),
        })
        .collect();
    let (root, mods) = infos.split_first().expect("base first");
    let candidates: Vec<Candidate> = mods.iter().cloned().map(Candidate::Valid).collect();
    let input = ResolveInput {
        default_root: Some(root),
        candidates: &candidates,
        entries: &loaded.settings.mods.entries,
    };
    let plan = resolve(&input, Strategy::MinimalDisplacement);
    assert_eq!(plan.status, PlanStatus::Ready);
    assert!(
        plan.adjustments.is_empty(),
        "every discovered pack has an explicit entry: {:?}",
        plan.adjustments
    );
    let order: Vec<&str> = plan.load_order.iter().map(PackId::as_str).collect();
    assert_eq!(order, ["base", "bigger-shops", "quiet-start"]);
}

#[test]
fn contradictory_and_unknown_legacy_content_is_set_aside_not_guessed() {
    let contradictory = V2.replace(r#""enabled": []"#, r#""enabled": ["loud-bells"]"#);
    let (dir, path) = write(&contradictory);
    let loaded = load::<PsivSettings>(&path, &context());
    let [
        Notice::Damaged {
            damage: Damage::Migration(_),
            kept_as,
        },
    ] = &loaded.notices[..]
    else {
        panic!("{:?}", loaded.notices)
    };
    assert_eq!(fs::read_to_string(kept_as).expect("kept"), contradictory);
    assert!(!path.exists());
    drop(dir);

    let unknown = V1.replace(r#""muted": false"#, r#""muted": false, "volume_boost": 3"#);
    let (_dir, path) = write(&unknown);
    let loaded = load::<PsivSettings>(&path, &context());
    let [
        Notice::Damaged {
            damage: Damage::Layout(e),
            ..
        },
    ] = &loaded.notices[..]
    else {
        panic!("{:?}", loaded.notices)
    };
    assert_eq!(e.pointer.to_string(), "/audio/volume_boost");
}

#[test]
fn a_newer_file_is_locked_and_untouched() {
    let newer = r#"{"format_version": 4, "mods": {"entries": []}, "game": {}, "cloud": true}"#;
    let (dir, path) = write(newer);
    let loaded = load::<PsivSettings>(&path, &context());
    assert!(matches!(loaded.persistence, Persistence::Locked(_)));
    assert_eq!(fs::read_to_string(&path).expect("read"), newer);
    assert_eq!(fs::read_dir(dir.path()).expect("dir").count(), 1);
}
