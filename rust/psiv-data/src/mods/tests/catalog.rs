//! Discovery and load order against the player's saved entries.

use super::*;
use kit_pack::resolver::{Adjustment, PlanStatus, RowState};

#[test]
fn incomplete_scan_preserves_entries_through_resolution_and_a_complete_rescan() {
    let (_scratch, base, mods) = synthetic("catalog-scan-recovery");
    let saved = entries(&[("off", false), ("gone", true), ("on", true)]);
    // This also exercises privileged runners that can read mode-000 directories.
    fs::remove_dir(&mods).unwrap();
    fs::write(&mods, b"not a directory").unwrap();
    let selection = Selection::Folder(mods.clone());
    let unavailable = ModCatalog::scan(&base, &selection).unwrap();
    let plan = unavailable.plan(&saved);
    assert!(unavailable.migration_scan().gap().is_some());
    assert!(has_unreadable_packs(&plan));
    assert_eq!(plan.entries, saved.entries);
    assert_eq!(ids(&plan.load_order), ["psiv"]);
    assert_eq!(effective_entries(&saved, &plan), saved);
    assert!(entries_to_save(&plan, &ModSettings::default()).is_err());
    for entry in &saved.entries {
        assert!(plan.adjustments.contains(&Adjustment::UnverifiedEntryKept {
            id: entry.id.clone()
        }));
    }
    assert_eq!(plan.adjustments.len(), saved.entries.len());

    fs::remove_file(&mods).unwrap();
    fs::create_dir(&mods).unwrap();
    init_mod(&mods, "off", &json!({}));
    init_mod(&mods, "on", &json!({}));
    let restored = ModCatalog::scan(&base, &selection).unwrap();
    assert!(restored.migration_scan().gap().is_none());
    let verified = restored.plan(&ModSettings {
        root: None,
        entries: plan.entries,
    });
    assert_eq!(ids(&verified.load_order), ["psiv", "on"]);
    assert_eq!(
        verified.adjustments,
        [Adjustment::StaleEntryDropped {
            id: kit_pack::PackId::new("gone").unwrap()
        }]
    );
    let draft = effective_entries(&saved, &verified);
    assert_eq!(draft, entries(&[("off", false), ("on", true)]));
    assert_eq!(entries_to_save(&verified, &draft).unwrap(), draft);
}

#[test]
fn new_mods_start_enabled_and_saved_entries_keep_their_order_and_choices() {
    let (_scratch, base, mods) = synthetic("catalog-entries");
    init_mod(&mods, "alpha", &json!({}));
    init_mod(&mods, "beta", &json!({}));
    init_mod(&mods, "gamma", &json!({}));
    fs::create_dir_all(mods.join("_private")).unwrap();
    fs::create_dir_all(mods.join("not-a-pack")).unwrap();

    let catalog = ModCatalog::scan(&base, &Selection::Folder(mods.clone())).unwrap();
    assert_eq!(catalog.mods().count(), 3);
    assert!(catalog.unreadable().is_empty());

    // Nothing saved yet: every new pack is enabled and reported.
    let plan = catalog.plan(&ModSettings::default());
    assert_eq!(plan.status, PlanStatus::Ready);
    assert!(!has_unreadable_packs(&plan));
    assert_eq!(ids(&plan.load_order), ["psiv", "alpha", "beta", "gamma"]);
    let enabled: Vec<&str> = plan
        .adjustments
        .iter()
        .filter_map(|a| match a {
            Adjustment::NewModEnabled { id } => Some(id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(enabled, ["alpha", "beta", "gamma"]);

    // Saved entries win: order kept, a disabled pack stays off, a stale
    // entry is dropped and reported.
    let saved = entries(&[
        ("gamma", true),
        ("gone", true),
        ("alpha", false),
        ("beta", true),
    ]);
    let plan = catalog.plan(&saved);
    assert_eq!(plan.status, PlanStatus::Ready);
    assert_eq!(ids(&plan.load_order), ["psiv", "gamma", "beta"]);
    assert!(plan.adjustments.contains(&Adjustment::StaleEntryDropped {
        id: kit_pack::PackId::new("gone").unwrap()
    }));
    let alpha = plan
        .rows
        .iter()
        .find(|r| r.id.as_ref().is_some_and(|id| id.as_str() == "alpha"))
        .unwrap();
    assert_eq!(alpha.state, RowState::Disabled);

    let (overlay, _) = boot(&base, &mods, &saved).unwrap();
    let active: Vec<&str> = overlay
        .active_packs()
        .iter()
        .map(|p| p.id.as_str())
        .collect();
    assert_eq!(active, ["gamma", "beta"]);
}

#[test]
fn a_pre_kit_mod_json_fails_closed_with_its_migration_hint_and_blocks_nothing() {
    let (_scratch, base, mods) = synthetic("catalog-legacy");
    init_mod(&mods, "fine", &json!({}));
    let legacy = mods.join("old-mod");
    write_json(
        &legacy,
        MOD_MANIFEST_FILE,
        &json!({
            "format_version": 1,
            "id": "old-mod",
            "name": "Old",
            "version": "1.0.0",
            "order": 10,
            "enabled": true
        }),
    );
    let catalog = ModCatalog::scan(&base, &Selection::Folder(mods.clone())).unwrap();
    let [bad] = catalog.unreadable() else {
        panic!("{:?}", catalog.unreadable());
    };
    assert_eq!(bad.error.mod_id, "old-mod");
    assert_eq!(bad.error.file, MOD_MANIFEST_FILE);
    assert!(bad.error.detail.contains("help: "), "{}", bad.error);

    // The broken pack never loads and never stops the others.
    let plan = catalog.plan(&ModSettings::default());
    assert_eq!(plan.status, PlanStatus::Ready);
    assert_eq!(ids(&plan.load_order), ["psiv", "fine"]);
    assert_eq!(plan.invalid.len(), 1);
    boot(&base, &mods, &ModSettings::default()).unwrap();

    // Each pre-kit key names its replacement.
    for (key, value, hint) in [
        ("format_version", json!(1), "write `\"schema_version\": 1`"),
        ("order", json!(10), "load_after"),
        ("enabled", json!(false), "new mods start enabled"),
        ("dependencies", json!(["x"]), "requires"),
        ("replaces_base", json!(true), "total_conversion"),
        ("entry_map", json!(16), "game"),
        ("author", json!("me"), "authors"),
    ] {
        let dir = scratch_dir(&format!("catalog-legacy-{key}"));
        let mut manifest = super::super::test_fixtures::overlay_json("m", &json!({}));
        manifest[key] = value;
        write_json(&dir.join("m"), MOD_MANIFEST_FILE, &manifest);
        let catalog = ModCatalog::scan(&base, &Selection::Folder(dir.to_path_buf())).unwrap();
        let [bad] = catalog.unreadable() else {
            panic!("{key}: {:?}", catalog.unreadable());
        };
        assert!(bad.error.detail.contains(hint), "{key}: {}", bad.error);
    }
}

#[test]
fn a_broken_order_refuses_to_load_and_offers_the_suggested_order() {
    let (_scratch, base, mods) = synthetic("catalog-reorder");
    init_mod(&mods, "core", &json!({}));
    init_mod(&mods, "addon", &json!({"load_after": ["core"]}));
    let catalog = ModCatalog::scan(&base, &Selection::Folder(mods.clone())).unwrap();
    let saved = entries(&[("addon", true), ("core", true)]);
    let plan = catalog.plan(&saved);
    assert_eq!(plan.status, PlanStatus::NeedsReorder);
    let suggestion = plan.suggestion.as_ref().expect("a one-click fix");
    let order: Vec<&str> = suggestion.entries.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(order, ["core", "addon"]);

    let err = boot(&base, &mods, &saved).expect_err("a broken order never loads");
    assert!(err.detail.contains("suggested order"), "{err}");

    let fixed = ModSettings {
        root: None,
        entries: suggestion.entries.clone(),
    };
    let (overlay, _) = boot(&base, &mods, &fixed).unwrap();
    let active: Vec<&str> = overlay
        .active_packs()
        .iter()
        .map(|p| p.id.as_str())
        .collect();
    assert_eq!(active, ["core", "addon"]);
}

#[test]
fn an_unmet_requirement_or_a_conflict_blocks_with_its_reason() {
    let (_scratch, base, mods) = synthetic("catalog-blocked");
    init_mod(&mods, "needs", &json!({"requires": {"absent": "*"}}));
    let err = boot(&base, &mods, &ModSettings::default()).expect_err("unmet requirement");
    assert_eq!(err.mod_id, "needs");
    assert!(err.detail.contains("requires `absent`"), "{err}");
    assert!(err.detail.contains("not installed"), "{err}");

    init_mod(&mods, "absent", &json!({"conflicts": {"needs": "*"}}));
    let err = boot(&base, &mods, &ModSettings::default()).expect_err("conflict");
    assert!(err.detail.contains("conflicts with `needs`"), "{err}");

    // Disabling the conflicting pack is not enough for the one that needs it.
    let saved = entries(&[("absent", false), ("needs", true)]);
    let err = boot(&base, &mods, &saved).expect_err("disabled requirement");
    assert!(err.detail.contains("not enabled"), "{err}");
}

#[test]
fn an_explicit_list_loads_in_its_order_and_refuses_anything_that_is_no_pack() {
    let (_scratch, base, mods) = synthetic("catalog-explicit");
    let b = init_mod(&mods, "bravo", &json!({}));
    let a = init_mod(&mods, "alpha", &json!({}));
    let (overlay, _) = load_paths(&base, &[b.clone(), a.clone()]).unwrap();
    let active: Vec<&str> = overlay
        .active_packs()
        .iter()
        .map(|p| p.id.as_str())
        .collect();
    assert_eq!(active, ["bravo", "alpha"]);

    let empty = mods.join("empty");
    fs::create_dir_all(&empty).unwrap();
    for bad in [empty, mods.join("missing")] {
        let err = load_paths(&base, &[a.clone(), bad.clone()]).expect_err("not a pack");
        assert!(
            err.to_string().contains(&bad.display().to_string()),
            "{err}"
        );
    }
}

#[test]
fn the_root_must_be_a_root_pack_with_a_descriptor() {
    let (_scratch, base, mods) = synthetic("catalog-root");
    let overlay_dir = init_mod(&mods, "not-root", &json!({}));
    let err = ModCatalog::scan(&overlay_dir, &Selection::Paths(Vec::new())).unwrap_err();
    assert!(err.detail.contains("is an overlay"), "{err}");

    fs::remove_file(base.join(MOD_MANIFEST_FILE)).unwrap();
    let err = ModCatalog::scan(&base, &Selection::Folder(mods)).unwrap_err();
    assert_eq!(err.file, MOD_MANIFEST_FILE);
}

#[test]
fn both_shipped_root_ids_are_reserved_even_when_the_other_root_is_installed() {
    for (kind, id) in [(PackKind::Base, "sandbox"), (PackKind::Sandbox, "psiv")] {
        let (_scratch, base, mods) = synthetic("reserved-root");
        write_json(&base, MOD_MANIFEST_FILE, &root_manifest(kind));
        let candidate = init_mod(&mods, id, &json!({}));
        for selection in [Selection::Folder(mods), Selection::Paths(vec![candidate])] {
            let catalog = ModCatalog::scan(&base, &selection).unwrap();
            let plan = catalog.plan(&ModSettings::default());
            assert!(
                plan.errors.iter().any(|error| matches!(error,
                    kit_pack::resolver::PlanError::DuplicateId { id: duplicate, .. }
                        if duplicate.as_str() == id
                )),
                "{plan:?}"
            );
            assert!(catalog.load_validated(&plan).is_err());
        }
    }
}

#[test]
fn a_missing_mods_folder_is_an_empty_one_that_saves_normally() {
    let (_scratch, base, mods) = synthetic("catalog-missing");
    fs::remove_dir_all(&mods).unwrap();
    let saved = entries(&[("gone", true)]);
    let catalog = ModCatalog::scan(&base, &Selection::Folder(mods.clone())).unwrap();
    assert_eq!(catalog.mods().count(), 0);
    assert!(
        catalog.unreadable().is_empty(),
        "{:?}",
        catalog.unreadable()
    );
    assert_eq!(catalog.migration_scan().gap(), None);
    let plan = catalog.plan(&saved);
    assert_eq!(plan.status, PlanStatus::Ready, "{plan:?}");
    assert!(!has_unreadable_packs(&plan));
    assert_eq!(ids(&plan.load_order), ["psiv"]);
    entries_to_save(&plan, &effective_entries(&saved, &plan)).expect("a fresh install saves");
}

/// A mods folder reached through a link whose target is gone (the folder
/// itself, or a parent on its path) may hold packs the saved list names:
/// the scan is incomplete, not empty, so the list stays as saved and a
/// legacy `settings.json` is kept as it is. A folder that is truly absent,
/// under a real parent or a working link, is the control: empty, saved
/// normally, and the legacy file migrates.
#[cfg(unix)]
#[test]
fn a_mods_folder_behind_a_broken_link_is_unreadable_and_a_missing_one_is_empty() {
    use kit_settings::{LockReason, Store};
    let (scratch, base, _mods) = synthetic("catalog-mods-link");
    let broken = scratch.join("broken-link");
    std::os::unix::fs::symlink(scratch.join("moved-away"), &broken).unwrap();
    let real = scratch.join("real");
    fs::create_dir_all(&real).unwrap();
    let working = scratch.join("working-link");
    std::os::unix::fs::symlink(&real, &working).unwrap();
    let saved = entries(&[("kept", true)]);
    let legacy = json!({
        "format_version": 2,
        "mods": {"enabled": ["kept"], "disabled": [], "load_order": []}
    })
    .to_string();
    let settings = scratch.join("settings.json");
    let open_legacy = |catalog: &ModCatalog| {
        fs::write(&settings, &legacy).unwrap();
        Store::<crate::PlayerSettings>::open(&settings, catalog.migration_scan().input())
    };

    for folder in [broken.clone(), broken.join("mods")] {
        let at = folder.display();
        let catalog = ModCatalog::scan(&base, &Selection::Folder(folder.clone())).unwrap();
        let [bad] = catalog.unreadable() else {
            panic!("{at}: {:?}", catalog.unreadable());
        };
        assert!(
            bad.error
                .detail
                .contains("could not be read and was skipped"),
            "{at}: {}",
            bad.error
        );
        assert!(catalog.migration_scan().gap().is_some(), "{at}");
        let plan = catalog.plan(&saved);
        assert!(has_unreadable_packs(&plan), "{at}");
        assert_eq!(effective_entries(&saved, &plan), saved, "{at}");
        assert!(entries_to_save(&plan, &entries(&[])).is_err(), "{at}");
        let store = open_legacy(&catalog);
        let Store::Locked(locked) = &store else {
            panic!("{at}: a migration on an incomplete scan must lock: {store:?}");
        };
        assert!(
            matches!(locked.reason(), LockReason::IncompleteContext { .. }),
            "{at}: {:?}",
            locked.reason()
        );
        assert_eq!(fs::read_to_string(&settings).unwrap(), legacy, "{at}");
    }

    for folder in [
        scratch.join("absent"),
        scratch.join("absent").join("mods"),
        real.join("mods"),
        working.join("mods"),
    ] {
        let at = folder.display();
        let catalog = ModCatalog::scan(&base, &Selection::Folder(folder.clone())).unwrap();
        assert!(
            catalog.unreadable().is_empty(),
            "{at}: {:?}",
            catalog.unreadable()
        );
        assert_eq!(catalog.migration_scan().gap(), None, "{at}");
        let plan = catalog.plan(&saved);
        assert!(!has_unreadable_packs(&plan), "{at}");
        entries_to_save(&plan, &effective_entries(&saved, &plan))
            .unwrap_or_else(|e| panic!("{at}: {e}"));
        assert!(matches!(open_legacy(&catalog), Store::Writable(_)), "{at}");
    }
}

#[cfg(unix)]
/// Runs `f` with `path` at mode 000, or returns `None` when this user can
/// read it anyway (root in a container).
fn with_mode_000<T>(path: &Path, f: impl FnOnce() -> T) -> Option<T> {
    use std::os::unix::fs::PermissionsExt;
    let before = fs::metadata(path).unwrap().permissions();
    fs::set_permissions(path, fs::Permissions::from_mode(0o000)).unwrap();
    let readable = if path.is_dir() {
        fs::read_dir(path).is_ok()
    } else {
        fs::read(path).is_ok()
    };
    let out = (!readable).then(f);
    fs::set_permissions(path, before).unwrap();
    if readable {
        eprintln!("this user reads mode-000 files; skipping");
    }
    out
}

#[cfg(unix)]
#[test]
fn an_unreadable_mods_folder_keeps_saved_entries_and_refuses_a_new_list() {
    let (_scratch, base, mods) = synthetic("catalog-unreadable");
    init_mod(&mods, "kept", &json!({}));
    init_mod(&mods, "off", &json!({}));
    let saved = entries(&[("off", false), ("kept", true)]);
    let Some(catalog) = with_mode_000(&mods, || {
        ModCatalog::scan(&base, &Selection::Folder(mods.clone())).unwrap()
    }) else {
        return;
    };
    assert_eq!(catalog.mods().count(), 0);
    let [bad] = catalog.unreadable() else {
        panic!("{:?}", catalog.unreadable());
    };
    assert!(
        bad.error
            .detail
            .contains("could not be read and was skipped"),
        "{}",
        bad.error
    );
    let scan = catalog.migration_scan();
    let gap = scan
        .gap()
        .expect("a migration would miss the folder's packs");
    assert!(
        gap.contains("could not read") && gap.contains(&mods.display().to_string()),
        "{gap}"
    );
    let plan = catalog.plan(&saved);
    assert!(has_unreadable_packs(&plan));
    assert_eq!(effective_entries(&saved, &plan), saved);
    let err = entries_to_save(&plan, &entries(&[])).expect_err("never rewrite unseen entries");
    assert!(err.detail.contains("stays as saved"), "{err}");
}

#[cfg(unix)]
#[test]
fn an_unreadable_mod_json_keeps_a_disabled_mod_off_and_refuses_a_new_list() {
    let (_scratch, base, mods) = synthetic("catalog-unreadable-json");
    init_mod(&mods, "on", &json!({}));
    let off = init_mod(&mods, "off", &json!({}));
    let saved = entries(&[("off", false), ("on", true)]);
    let Some((catalog, plan)) = with_mode_000(&off.join(MOD_MANIFEST_FILE), || {
        let catalog = ModCatalog::scan(&base, &Selection::Folder(mods.clone())).unwrap();
        let plan = catalog.plan(&saved);
        (catalog, plan)
    }) else {
        return;
    };
    let [bad] = catalog.unreadable() else {
        panic!("{:?}", catalog.unreadable());
    };
    assert!(
        bad.error
            .detail
            .contains("could not be read and was skipped"),
        "{}",
        bad.error
    );
    assert!(catalog.migration_scan().gap().is_some());
    // The resolver cannot know `off` is the unreadable pack, so it drops
    // the entry; the saved list stays, `off` still switched off.
    assert!(has_unreadable_packs(&plan));
    assert_eq!(ids(&plan.load_order), ["psiv", "on"]);
    assert_eq!(effective_entries(&saved, &plan), saved);
    assert!(entries_to_save(&plan, &saved).is_err());

    // Readable again, nothing was lost: `off` is still off.
    let catalog = ModCatalog::scan(&base, &Selection::Folder(mods.clone())).unwrap();
    let plan = catalog.plan(&saved);
    assert!(!has_unreadable_packs(&plan));
    assert_eq!(effective_entries(&saved, &plan), saved);
    assert_eq!(ids(&plan.load_order), ["psiv", "on"]);
}

#[cfg(unix)]
#[test]
fn an_unreadable_mod_folder_is_reported_and_keeps_saved_entries() {
    let (_scratch, base, mods) = synthetic("catalog-unreadable-folder");
    init_mod(&mods, "on", &json!({}));
    let locked = init_mod(&mods, "locked", &json!({}));
    let saved = entries(&[("locked", true), ("on", true)]);
    let Some((catalog, plan)) = with_mode_000(&locked, || {
        let catalog = ModCatalog::scan(&base, &Selection::Folder(mods.clone())).unwrap();
        let plan = catalog.plan(&saved);
        (catalog, plan)
    }) else {
        return;
    };
    // Not a folder that holds no pack: one the game could not look into.
    let [bad] = catalog.unreadable() else {
        panic!("{:?}", catalog.unreadable());
    };
    assert!(
        bad.error
            .detail
            .contains("could not be read and was skipped"),
        "{}",
        bad.error
    );
    assert!(catalog.migration_scan().gap().is_some());
    assert!(has_unreadable_packs(&plan));
    assert_eq!(ids(&plan.load_order), ["psiv", "on"]);
    assert_eq!(effective_entries(&saved, &plan), saved);
    assert!(entries_to_save(&plan, &saved).is_err());
}

/// A legacy `settings.json` met while `mods/` cannot be read: migrating it
/// against the packs the scan did see would drop the unseen ones' places
/// for good. The file is kept as it is and saving is locked until a scan
/// sees every pack; then it migrates as it would have.
#[cfg(unix)]
#[test]
fn a_legacy_settings_file_waits_for_a_complete_scan_to_migrate() {
    use kit_settings::{LockReason, Store};
    let (scratch, base, mods) = synthetic("catalog-migrate-unreadable");
    init_mod(&mods, "alpha", &json!({}));
    init_mod(&mods, "zeta", &json!({}));
    let legacy = json!({
        "format_version": 2,
        "mods": {"enabled": ["zeta"], "disabled": [], "load_order": []}
    })
    .to_string();
    let path = scratch.join("settings.json");
    fs::write(&path, &legacy).unwrap();
    // What the same file migrates to with every pack in view.
    let full = ModCatalog::scan(&base, &Selection::Folder(mods.clone())).unwrap();
    let copy = scratch.join("direct.json");
    fs::write(&copy, &legacy).unwrap();
    let direct = Store::<crate::PlayerSettings>::open(&copy, full.migration_scan().input());
    let direct_order = full.plan(&direct.settings().mods).load_order;

    let Some(()) = with_mode_000(&mods, || {
        let blind = ModCatalog::scan(&base, &Selection::Folder(mods.clone())).unwrap();
        let mut store = Store::<crate::PlayerSettings>::open(&path, blind.migration_scan().input());
        let Store::Locked(locked) = &store else {
            panic!("a migration on an incomplete scan must lock: {store:?}");
        };
        assert!(
            matches!(locked.reason(), LockReason::IncompleteContext { .. }),
            "{:?}",
            locked.reason()
        );
        store.edit(|s| s.game.audio.muted = true);
        let _ = store.save_if_dirty();
    }) else {
        return;
    };
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        legacy,
        "the old file is kept"
    );

    let reopened = Store::<crate::PlayerSettings>::open(&path, full.migration_scan().input());
    assert!(matches!(reopened, Store::Writable(_)));
    assert_eq!(
        full.plan(&reopened.settings().mods).load_order,
        direct_order
    );
}

/// A link in the mods folder whose target is gone may have been a pack the
/// saved list names: the scan is incomplete, as for a folder it could not
/// read.
#[cfg(unix)]
#[test]
fn a_dangling_link_in_the_mods_folder_is_unreadable_and_keeps_saved_entries() {
    let (_scratch, base, mods) = synthetic("catalog-dangling-pack");
    init_mod(&mods, "on", &json!({}));
    std::os::unix::fs::symlink(mods.join("moved-away"), mods.join("linked")).unwrap();
    let saved = entries(&[("linked", true), ("on", true)]);
    let catalog = ModCatalog::scan(&base, &Selection::Folder(mods.clone())).unwrap();
    let [bad] = catalog.unreadable() else {
        panic!("{:?}", catalog.unreadable());
    };
    assert!(
        bad.error
            .detail
            .contains("could not be read and was skipped"),
        "{}",
        bad.error
    );
    assert!(catalog.migration_scan().gap().is_some());
    let plan = catalog.plan(&saved);
    assert!(has_unreadable_packs(&plan));
    assert_eq!(ids(&plan.load_order), ["psiv", "on"]);
    assert_eq!(effective_entries(&saved, &plan), saved);
    assert!(entries_to_save(&plan, &saved).is_err());
}

#[test]
fn a_malformed_or_linked_mod_json_is_an_invalid_pack_not_an_unreadable_one() {
    let (_scratch, base, mods) = synthetic("catalog-malformed");
    init_mod(&mods, "on", &json!({}));
    let broken = mods.join("broken");
    fs::create_dir_all(&broken).unwrap();
    fs::write(broken.join(MOD_MANIFEST_FILE), b"{ not json").unwrap();
    #[cfg(unix)]
    {
        let linked = mods.join("linked");
        fs::create_dir_all(&linked).unwrap();
        std::os::unix::fs::symlink(
            mods.join("on").join(MOD_MANIFEST_FILE),
            linked.join(MOD_MANIFEST_FILE),
        )
        .unwrap();
        // A descriptor link is refused as a link even when its target is gone.
        let dangling = mods.join("dangling");
        fs::create_dir_all(&dangling).unwrap();
        std::os::unix::fs::symlink(
            mods.join("nowhere").join(MOD_MANIFEST_FILE),
            dangling.join(MOD_MANIFEST_FILE),
        )
        .unwrap();
    }
    let links = if cfg!(unix) { 2 } else { 0 };
    let saved = entries(&[("gone", false), ("on", true)]);
    let catalog = ModCatalog::scan(&base, &Selection::Folder(mods.clone())).unwrap();
    assert_eq!(catalog.unreadable().len(), 1 + links);
    for bad in catalog.unreadable() {
        assert!(
            !bad.error.detail.contains("could not be read"),
            "{}",
            bad.error
        );
    }
    assert_eq!(
        catalog
            .unreadable()
            .iter()
            .filter(|u| u.error.detail.contains("symlink"))
            .count(),
        links,
        "{:?}",
        catalog.unreadable()
    );
    // All invalid packs are reported and the list stays editable: an entry no pack
    // claims is dropped as stale.
    assert_eq!(catalog.migration_scan().gap(), None);
    let plan = catalog.plan(&saved);
    assert!(!has_unreadable_packs(&plan));
    assert_eq!(effective_entries(&saved, &plan), entries(&[("on", true)]));
    assert!(entries_to_save(&plan, &saved).is_ok());
}

#[test]
fn a_broken_copy_keeps_the_saved_choice_without_claiming_an_active_slot() {
    let (_scratch, base, mods) = synthetic("catalog-broken-copy");
    let broken = mods.join("spare");
    let manifest = super::super::test_fixtures::overlay_json("sample", &json!({"unexpected":true}));
    write_json(&broken, MOD_MANIFEST_FILE, &manifest);
    for healthy in [false, true] {
        if healthy {
            init_mod(&mods, "sample", &json!({}));
        }
        let catalog = ModCatalog::scan(&base, &Selection::Folder(mods.clone())).unwrap();
        assert_eq!(catalog.unreadable().len(), 1);
        for enabled in [false, true] {
            let saved = entries(&[("sample", enabled)]);
            let plan = catalog.plan(&saved);
            assert_eq!(plan.status, PlanStatus::Ready);
            assert_eq!(plan.entries, saved.entries);
            let broken_row = plan
                .rows
                .iter()
                .find(|row| row.state == RowState::Invalid)
                .unwrap();
            assert_eq!(broken_row.id.as_ref().unwrap().as_str(), "sample");
            assert_eq!(Path::new(&broken_row.source), broken);
            assert_eq!(broken_row.enabled, enabled);
            let (overlay, _) = boot(&base, &mods, &saved).unwrap();
            if healthy && enabled {
                assert_eq!(ids(&plan.load_order), ["psiv", "sample"]);
                assert_eq!(overlay.active_packs()[0].dir, mods.join("sample"));
            } else {
                assert_eq!(ids(&plan.load_order), ["psiv"]);
                assert!(overlay.active_packs().is_empty());
            }
        }
    }
}

#[test]
fn load_validated_rejects_stale_ready_plan_when_rescanned_pack_relations_no_longer_hold() {
    let (_scratch, base, mods) = synthetic("catalog-stale-plan");
    let alpha = init_mod(&mods, "alpha", &json!({}));
    let beta = init_mod(&mods, "beta", &json!({}));

    let saved = entries(&[("alpha", true), ("beta", true)]);
    let initial = ModCatalog::scan(&base, &Selection::Folder(mods.clone())).unwrap();
    let stale_plan = initial.plan(&saved);
    assert_eq!(stale_plan.status, PlanStatus::Ready);
    assert_eq!(ids(&stale_plan.load_order), ["psiv", "alpha", "beta"]);

    // Case 1: rescanned `alpha` now requires an absent dependency.
    write_json(
        &alpha,
        MOD_MANIFEST_FILE,
        &super::super::test_fixtures::overlay_json("alpha", &json!({"requires": {"absent": "*"}})),
    );
    let rescanned_missing = ModCatalog::scan(&base, &Selection::Folder(mods.clone())).unwrap();
    assert!(
        rescanned_missing.load_validated(&stale_plan).is_err(),
        "stale Ready plan must be refused when a rescanned overlay adds an unmet requirement"
    );

    // Case 2: rescanned `beta` now declares a conflict with `alpha`.
    write_json(
        &alpha,
        MOD_MANIFEST_FILE,
        &super::super::test_fixtures::overlay_json("alpha", &json!({})),
    );
    write_json(
        &beta,
        MOD_MANIFEST_FILE,
        &super::super::test_fixtures::overlay_json("beta", &json!({"conflicts": {"alpha": "*"}})),
    );
    let rescanned_conflict = ModCatalog::scan(&base, &Selection::Folder(mods.clone())).unwrap();
    assert!(
        rescanned_conflict.load_validated(&stale_plan).is_err(),
        "stale Ready plan must be refused when a rescanned overlay introduces a conflict"
    );
}

#[test]
fn direct_catalog_api_rejects_explicit_root_alias_in_plan_and_load_validated() {
    let (_scratch, base, _mods) = synthetic("catalog-explicit-root-alias");
    // Build a valid standalone Ready plan first to prove load_validated also
    // refuses an explicit-root-alias catalog even if handed a Ready plan.
    let clean = ModCatalog::scan(&base, &Selection::Paths(Vec::new())).unwrap();
    let ready_plan = clean.plan(&ModSettings::default());
    assert_eq!(ready_plan.status, PlanStatus::Ready);

    let aliased = ModCatalog::scan(&base, &Selection::Paths(vec![base.clone()])).unwrap();
    let plan = aliased.plan(&ModSettings::default());
    assert_eq!(plan.status, PlanStatus::Blocked, "{plan:?}");
    assert!(
        plan.errors.iter().any(|err| matches!(
            err,
            kit_pack::resolver::PlanError::DuplicateId { id, .. } if id.as_str() == "psiv"
        )),
        "expected DuplicateId on root id, got: {plan:?}"
    );
    let err = aliased
        .load_validated(&plan)
        .expect_err("direct scan -> plan -> load_validated must reject explicit root alias");
    assert!(
        err.detail.contains("duplicates the installed root"),
        "{err}"
    );

    // Even if a caller passes a Ready plan, load_validated still fails closed.
    let aliased_again = ModCatalog::scan(&base, &Selection::Paths(vec![base.clone()])).unwrap();
    let err = aliased_again
        .load_validated(&ready_plan)
        .expect_err("load_validated must reject explicit root alias even with a Ready plan");
    assert!(
        err.detail.contains("duplicates the installed root"),
        "{err}"
    );
}

#[test]
fn load_validated_rejects_stale_empty_plan_for_explicit_overlay_selection() {
    let (_scratch, base, mods) = synthetic("catalog-explicit-stale-omission");
    let alpha = init_mod(&mods, "alpha", &json!({}));

    let empty = ModCatalog::scan(&base, &Selection::Paths(Vec::new())).unwrap();
    let empty_plan = empty.plan(&ModSettings::default());
    assert_eq!(empty_plan.status, PlanStatus::Ready);
    assert_eq!(ids(&empty_plan.load_order), ["psiv"]);

    let with_overlay = ModCatalog::scan(&base, &Selection::Paths(vec![alpha])).unwrap();
    let err = with_overlay
        .load_validated(&empty_plan)
        .expect_err("stale empty explicit plan must not silently omit explicit overlays");
    assert!(
        err.detail
            .contains("does not match the explicit mod selection"),
        "{err}"
    );
}
