use super::manager_state::{ManagerModel, ModsRequest};
use super::*;
use crate::install::{IgnoredModSource, Install};
use crate::mod_boot::{ModBootFailure, boot, folder_catalog};
use crate::settings_store::{SettingsLocation, SettingsStore};
use crate::test_support::{install_mod, install_mod_with, sandbox_with_mods};
use kit_pack::ModEntry;
use psiv_data::mods::{LegacyProfile, ModError, ModProfileDiff, PsivExt};
use serde_json::json;
use std::fs;

const BAD_SCENE: &[u8] =
    b"scene 0x0001\nname \"bad_npc\"\ntarget_map 0x010\nset_npc_dialogue 99 0\nend\n";

fn entries(list: &[(&str, bool)]) -> ModSettings {
    ModSettings {
        root: None,
        entries: list
            .iter()
            .map(|(id, enabled)| ModEntry {
                id: PackId::new(id).unwrap(),
                enabled: *enabled,
            })
            .collect(),
    }
}

fn active(id: &str, name: &str, version: &str) -> ActivePack {
    ActivePack {
        id: PackId::new(id).unwrap(),
        name: name.to_owned(),
        version: version.to_owned(),
        kind: PackKind::Overlay,
        dir: PathBuf::from("/mods").join(id),
        ext: PsivExt::default(),
    }
}

fn folder(mods_dir: &Path) -> ModSourceMode {
    ModSourceMode::Directory {
        mods_dir: mods_dir.to_path_buf(),
    }
}

/// The title state of a run that booted the folder with `saved`.
fn booted(install: &Install, base: &Path, mods_dir: &Path, saved: &ModSettings) -> ModTitleState {
    let source = folder(mods_dir);
    let run = boot(source.clone(), folder_catalog(install, base), base, saved)
        .unwrap_or_else(|f| panic!("{}", f.error));
    ModTitleState::new(source, base, &run.overlay, saved.clone(), true)
}

fn row<'a>(view: &'a ModListView, id: &str) -> &'a ModListRow {
    view.rows
        .iter()
        .find(|r| r.id == id)
        .unwrap_or_else(|| panic!("no row {id}: {:?}", view.rows))
}

fn store_at(path: &Path) -> SettingsStore {
    let location = SettingsLocation {
        path: Some(path.to_path_buf()),
        verification_neutral: false,
    };
    SettingsStore::open(location, &psiv_data::mods::MigrationScan::default())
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

#[test]
fn a_failed_boot_names_the_mod_and_offers_fixes_only_where_settings_are_written() {
    let mods_dir = PathBuf::from("/games/psiv/mods");
    let failure = ModBootFailure {
        source: folder(&mods_dir),
        error: ModError::new(
            "tough-zoran",
            "patches/battle/enemies.json",
            "invalid value: integer `70000`, expected u16",
        ),
        suggestion: Some(entries(&[("a", true), ("tough-zoran", true)])),
        disable: Some((
            PackId::new("tough-zoran").unwrap(),
            entries(&[("tough-zoran", false)]),
        )),
    };
    let view = ModErrorView::from_failure(&failure, true);
    assert_eq!(view.mod_label, "tough-zoran");
    assert_eq!(view.file_label, "patches/battle/enemies.json");
    assert!(view.detail.contains("70000"), "{}", view.detail);
    let (label, off) = view
        .disable
        .clone()
        .expect("the named mod can be switched off");
    assert_eq!(label, "Disable `tough-zoran` & Retry");
    assert_eq!(off, entries(&[("tough-zoran", false)]));
    assert_eq!(view.suggestion, failure.suggestion);
    assert!(view.recovery_hint.contains("PSIV_MODS=none"));
    assert!(view.recovery_hint.contains(&mods_dir.display().to_string()));

    // Negative control: a run that never writes settings.json offers neither.
    let neutral = ModErrorView::from_failure(&failure, false);
    assert_eq!((neutral.disable, neutral.suggestion), (None, None));

    // An explicit PSIV_MODS list says where it came from.
    let explicit = ModBootFailure {
        source: ModSourceMode::ExplicitPaths {
            paths: vec![mods_dir.join("tough-zoran")],
        },
        suggestion: None,
        disable: None,
        ..failure
    };
    let explicit_view = ModErrorView::from_failure(&explicit, true);
    assert_eq!(explicit_view.disable, None);
    assert!(explicit_view.recovery_hint.contains("PSIV_MODS"));
}

#[test]
fn vanilla_title_visibility_shows_nothing_while_modded_and_notices_appear() {
    let dir_source = folder(Path::new("/tmp/nonexistent-mods"));
    let env_none = ModSourceMode::DisabledByEnv {
        raw: "none".to_owned(),
    };
    let ignored = ModSourceMode::IgnoredForSession {
        underlying: IgnoredModSource::Directory {
            mods_dir: PathBuf::from("/tmp/nonexistent-mods"),
        },
    };
    let mod_a = active("hard-mode", "Hard Mode", "1.0.0");

    // Negative control: pure vanilla run has zero overlay elements on every title phase.
    let vanilla_state = ModTitleState {
        source: dir_source.clone(),
        base_pack: PathBuf::from("/pack"),
        active: Vec::new(),
        loaded: Vec::new(),
        discovered_count: 0,
        save_notice: None,
        saved: ModSettings::default(),
        save_dir: None,
        settings_writable: true,
    };
    assert!(!vanilla_state.needs_title_overlay());
    for phase in [
        TitlePhase::Sega,
        TitlePhase::Reveal,
        TitlePhase::PressStart,
        TitlePhase::Menu,
        TitlePhase::Slots,
        TitlePhase::EraseSlots,
        TitlePhase::EraseConfirm,
        TitlePhase::SoundTest,
    ] {
        let vis = title_hud_visibility(phase, &[], 0, &dir_source, None, false);
        assert_eq!(vis, TitleHudVisibility::default(), "phase {phase:?}");
    }

    // Negative control: PSIV_MODS=none stays strictly vanilla even if discovered_count > 0.
    let none_vis = title_hud_visibility(TitlePhase::Menu, &[], 3, &env_none, None, false);
    assert_eq!(none_vis, TitleHudVisibility::default());

    // Active mods show banner + Mods button during interactive phases, never during Sega/Reveal/SoundTest.
    let one = std::slice::from_ref(&mod_a);
    let active_menu = title_hud_visibility(TitlePhase::Menu, one, 1, &dir_source, None, false);
    assert!(active_menu.show_active_mods_banner);
    assert!(active_menu.show_mods_button);
    assert!(!active_menu.show_save_notice);
    for quiet_phase in [TitlePhase::Sega, TitlePhase::Reveal, TitlePhase::SoundTest] {
        let quiet = title_hud_visibility(quiet_phase, one, 1, &dir_source, None, false);
        assert_eq!(quiet, TitleHudVisibility::default(), "{quiet_phase:?}");
    }

    // Disabled-only mods in mods/ or session bypass expose the Mods button without an active banner.
    let disabled_only = title_hud_visibility(TitlePhase::Menu, &[], 2, &dir_source, None, false);
    assert!(!disabled_only.show_active_mods_banner);
    assert!(disabled_only.show_mods_button);
    let bypassed = title_hud_visibility(TitlePhase::PressStart, &[], 0, &ignored, None, false);
    assert!(!bypassed.show_active_mods_banner);
    assert!(bypassed.show_mods_button);

    // Save-profile notice is shown until dismissed.
    let notice = SaveProfileNotice::Diff(ModProfileDiff {
        added: vec!["hard-mode".to_owned()],
        ..ModProfileDiff::default()
    });
    let with_notice =
        title_hud_visibility(TitlePhase::Slots, &[], 0, &dir_source, Some(&notice), false);
    assert!(with_notice.show_save_notice);
    let dismissed =
        title_hud_visibility(TitlePhase::Slots, &[], 0, &dir_source, Some(&notice), true);
    assert!(!dismissed.show_save_notice);
}

#[test]
fn active_mods_banner_formats_load_order_and_truncates_gracefully() {
    // Negative control: empty active list produces None.
    assert_eq!(format_active_mods_banner(&[]), None);

    let m1 = active("alpha", "Alpha", "1.0.0");
    let m2 = active("beta", "Beta", "2.1.0");
    let m3 = active("gamma", "Gamma", "0.9.0");
    let m4 = active("delta", "Delta", "3.0.0");

    assert_eq!(
        format_active_mods_banner(std::slice::from_ref(&m1)).as_deref(),
        Some("1 MOD ACTIVE: Alpha v1.0.0")
    );
    assert_eq!(
        format_active_mods_banner(&[m1.clone(), m2.clone()]).as_deref(),
        Some("2 MODS ACTIVE: Alpha v1.0.0, Beta v2.1.0")
    );
    assert_eq!(
        format_active_mods_banner(&[m1, m2, m3, m4]).as_deref(),
        Some("4 MODS ACTIVE: Alpha v1.0.0, Beta v2.1.0, Gamma v0.9.0 (+1 more)")
    );
}

#[test]
fn locked_settings_keep_the_mod_list_read_only() {
    let (scratch, install, base, mods) = sandbox_with_mods("mod-ui-locked", &[]);
    install_mod(&mods, "alpha", &[]);
    let path = scratch.join("settings.json");
    fs::write(&path, r#"{"format_version": 999}"#).unwrap();
    let store = store_at(&path);
    let source = folder(&mods);
    let run = boot(
        source.clone(),
        folder_catalog(&install, &base),
        &base,
        store.mods(),
    )
    .unwrap_or_else(|f| panic!("{}", f.error));
    let state = ModTitleState::from_store(source, &base, &run.overlay, &store);
    let model = ManagerModel::scan(&state);
    let view = model.view();
    assert!(view.read_only_note.is_some());
    assert!(row(&view, "alpha").toggle.is_none());
    assert!(!view.can_reload && !view.can_suggest);
    assert!(model.prevalidate().is_err());
}

#[test]
fn the_mods_screen_edits_a_draft_of_the_folder_and_lists_read_only_overrides() {
    let (_scratch, install, base, mods) = sandbox_with_mods("mod-ui-list-toggle", &[]);
    install_mod(&mods, "alpha", &[]);
    install_mod(&mods, "beta", &[]);
    fs::create_dir_all(mods.join("broken")).unwrap();
    fs::write(mods.join("broken/mod.json"), "{bad").unwrap();
    let manifests_before = fs::read(mods.join("beta/mod.json")).unwrap();

    let saved = entries(&[("alpha", true), ("beta", false)]);
    let state = booted(&install, &base, &mods, &saved);
    assert_eq!(state.discovered_count, 3);
    let mut model = ManagerModel::scan(&state);
    let list = model.view();
    assert_eq!(list.rows.len(), 3);
    let alpha = row(&list, "alpha");
    assert_eq!(
        (alpha.status, alpha.load_slot, alpha.toggle),
        (ModRowStatus::Active, Some(1), Some(false))
    );
    let beta = row(&list, "beta");
    assert_eq!(
        (beta.status, beta.load_slot, beta.toggle),
        (ModRowStatus::Disabled, None, Some(true))
    );
    let broken = list
        .rows
        .iter()
        .find(|r| r.status == ModRowStatus::Invalid)
        .expect("the broken pack is listed");
    assert_eq!(broken.toggle, None);
    assert!(broken.description.is_some(), "it says why");
    assert!(!list.can_reload);

    // Switching edits only the draft: no mod.json is ever written.
    model.toggle(&PackId::new("beta").unwrap(), true);
    model.toggle(&PackId::new("alpha").unwrap(), false);
    let after = model.view();
    assert!(after.can_reload);
    assert_eq!(
        row(&after, "alpha").status,
        ModRowStatus::DisabledPendingReload
    );
    assert_eq!(
        row(&after, "beta").status,
        ModRowStatus::EnabledPendingReload
    );
    assert_eq!(
        fs::read(mods.join("beta/mod.json")).unwrap(),
        manifests_before
    );

    // Negative controls: PSIV_MODS lists are read-only.
    let explicit = ModTitleState {
        source: ModSourceMode::ExplicitPaths {
            paths: vec![mods.join("alpha")],
        },
        ..state.clone()
    };
    let explicit_list = ManagerModel::scan(&explicit).view();
    assert!(explicit_list.read_only_note.is_some());
    assert_eq!(explicit_list.rows.len(), 1);
    assert_eq!(explicit_list.rows[0].toggle, None);
    assert!(!explicit_list.can_reload);

    // A bypassed list stays read-only, lists only its paths, and may reload.
    let bypassed = ModTitleState {
        source: ModSourceMode::IgnoredForSession {
            underlying: IgnoredModSource::ExplicitPaths {
                paths: vec![mods.join("broken"), mods.join("beta")],
            },
        },
        ..state
    };
    let bypassed_model = ManagerModel::scan(&bypassed);
    let bypassed_list = bypassed_model.view();
    assert!(bypassed_list.read_only_note.is_some());
    assert!(bypassed_list.can_reload);
    assert_eq!(bypassed_list.rows.len(), 2);
    assert_eq!(row(&bypassed_list, "beta").status, ModRowStatus::Bypassed);
    assert!(bypassed_list.rows.iter().all(|r| r.toggle.is_none()));
    assert_eq!(bypassed_model.prevalidate().unwrap(), ModsRequest::Reload);
    let locked = ManagerModel::scan(&ModTitleState {
        settings_writable: false,
        ..bypassed
    });
    assert!(locked.view().can_reload);
    assert_eq!(locked.prevalidate().unwrap(), ModsRequest::Reload);
}

#[test]
fn save_profile_notice_formats_diffs_and_rejects_empty_diff() {
    // Negative control: empty diff produces no notice.
    assert_eq!(
        format_save_profile_notice(&SaveProfileNotice::Diff(ModProfileDiff::default())),
        None
    );

    let diff = SaveProfileNotice::Diff(ModProfileDiff {
        added: vec!["new-mod".to_owned()],
        removed: vec!["old-mod".to_owned()],
        version_changes: vec![("hard-mode".into(), "1.0.0".into(), "1.2.0".into())],
        order_changed: true,
    });
    let view = format_save_profile_notice(&diff).expect("non-empty diff");
    assert!(
        view.title.contains("Save profile differs"),
        "{}",
        view.title
    );
    let joined = view.details.join(" | ");
    assert!(joined.contains("Added: new-mod"), "{joined}");
    assert!(joined.contains("Removed: old-mod"), "{joined}");
    assert!(joined.contains("Load order changed"), "{joined}");
    assert!(joined.contains("hard-mode (1.0.0 -> 1.2.0)"), "{joined}");

    let unreadable =
        format_save_profile_notice(&SaveProfileNotice::Unreadable("invalid JSON".to_owned()))
            .expect("unreadable notice");
    assert!(unreadable.title.contains("could not be read"));
    assert_eq!(unreadable.details, vec!["invalid JSON"]);

    let moved = format_save_profile_notice(&SaveProfileNotice::Moved(LegacyProfile {
        dir: PathBuf::from("/saves/mods/art+data"),
        now: PathBuf::from("/saves/mods/data"),
    }))
    .expect("moved notice");
    assert!(
        moved.details[0].contains("/saves/mods/art+data")
            && moved.details[0].contains("/saves/mods/data:"),
        "{moved:?}"
    );
}

#[test]
fn rows_show_a_total_conversion_requirements_problems_and_moves() {
    let (_scratch, install, base, mods) = sandbox_with_mods("mod-ui-settings-order", &[]);
    install_mod_with(
        &mods,
        "alpha",
        &json!({"requires": {"core-lib": "^1"}}),
        &[],
    );
    install_mod_with(&mods, "beta", &json!({"kind": "total_conversion"}), &[]);
    install_mod(&mods, "gamma", &[]);
    let saved = entries(&[("alpha", false), ("gamma", true)]);
    let state = booted(&install, &base, &mods, &saved);
    let mut model = ManagerModel::scan(&state);
    assert_eq!(
        model
            .draft
            .entries
            .last()
            .map(|e| (e.id.as_str(), e.enabled)),
        Some(("beta", false)),
        "a new total conversion is listed, switched off"
    );
    let first = model.view();
    assert!(row(&first, "beta").total_conversion);
    assert_eq!(row(&first, "alpha").requires, ["core-lib"]);
    assert!(
        first.problem.is_none(),
        "alpha is off, so its requirement does not matter"
    );

    model.toggle(&PackId::new("alpha").unwrap(), true);
    let blocked = model.view();
    let problem = blocked
        .problem
        .clone()
        .expect("a missing requirement blocks the list");
    assert!(problem.contains("core-lib"), "{problem}");
    assert!(
        row(&blocked, "alpha")
            .problems
            .iter()
            .any(|p| p.contains("core-lib")),
        "{:?}",
        row(&blocked, "alpha")
    );
    assert_eq!(row(&blocked, "gamma").status, ModRowStatus::Waiting);
    model.toggle(&PackId::new("alpha").unwrap(), false);

    // Moving reorders the draft entries; only switchable rows move.
    let rows = model.view().rows;
    let movable: Vec<&ModListRow> = rows.iter().filter(|r| r.toggle.is_some()).collect();
    assert!(!movable[0].can_move_up && movable[0].can_move_down);
    assert!(movable[movable.len() - 1].can_move_up);
    assert!(model.move_entry(&PackId::new("gamma").unwrap(), -1));
    assert_eq!(model.draft.entries[0].id.as_str(), "gamma");
    assert!(
        !model.move_entry(&PackId::new("gamma").unwrap(), -1),
        "already first"
    );
}

#[test]
fn apply_validates_like_the_next_boot_and_leaves_settings_to_field() {
    let (scratch, install, base, mods) = sandbox_with_mods("mod-ui-prevalidate", &[]);
    install_mod(&mods, "good-mod", &[]);
    install_mod(&mods, "broken-mod", &[("scenes/bad.script", BAD_SCENE)]);
    let settings_path = scratch.join("settings.json");
    let mut store = store_at(&settings_path);
    let saved = entries(&[("good-mod", true), ("broken-mod", false)]);
    store.replace_mods(saved.clone()).unwrap();
    let original = fs::read(&settings_path).unwrap();

    let state = booted(&install, &base, &mods, &saved);
    let mut model = ManagerModel::scan(&state);
    model.toggle(&PackId::new("broken-mod").unwrap(), true);
    let err = model
        .prevalidate()
        .expect_err("the broken scene fails as the boot would");
    assert_eq!(err.mod_id, "broken-mod");
    assert_eq!(
        fs::read(&settings_path).unwrap(),
        original,
        "settings.json stays byte-identical when validation fails"
    );

    model.toggle(&PackId::new("broken-mod").unwrap(), false);
    assert!(model.move_entry(&PackId::new("broken-mod").unwrap(), -1));
    let ModsRequest::Save(entries_out) = model.prevalidate().expect("a valid draft") else {
        panic!("the folder's list is saved");
    };
    assert_eq!(
        entries_out,
        entries(&[("broken-mod", false), ("good-mod", true)])
    );
    assert_eq!(
        fs::read(&settings_path).unwrap(),
        original,
        "Field saves, not the screen"
    );
    store.replace_mods(entries_out.clone()).unwrap();
    assert_eq!(store_at(&settings_path).mods(), &entries_out);
}

#[test]
fn a_broken_order_offers_the_suggestion_that_fixes_it() {
    let (_scratch, install, base, mods) = sandbox_with_mods("mod-ui-reordered", &[]);
    install_mod(&mods, "core-lib", &[]);
    install_mod_with(
        &mods,
        "addon-pack",
        &json!({"requires": {"core-lib": "^1"}}),
        &[],
    );
    let saved = ModSettings::default();
    let state = booted(&install, &base, &mods, &saved)
        .with_saves(Some(PathBuf::from("/saves/mods/core-lib+addon-pack")), None);
    assert_eq!(
        state.loaded.iter().map(PackId::as_str).collect::<Vec<_>>(),
        ["sandbox", "core-lib", "addon-pack"]
    );
    let mut model = ManagerModel::scan(&state);
    let matched = model.view();
    assert!(!matched.can_reload && !matched.can_suggest && matched.can_rescan);
    assert!(
        matched
            .rows
            .iter()
            .all(|r| r.status == ModRowStatus::Active)
    );
    assert!(matched.problem.is_none());
    assert!(
        matched
            .save_profile_label
            .contains("/saves/mods/core-lib+addon-pack"),
        "{}",
        matched.save_profile_label
    );

    assert!(model.move_entry(&PackId::new("addon-pack").unwrap(), -1));
    let reordered = model.view();
    assert!(reordered.can_reload && reordered.can_suggest);
    let problem = reordered.problem.clone().expect("the order breaks a rule");
    assert!(problem.contains("breaks a rule"), "{problem}");
    assert!(
        reordered
            .rows
            .iter()
            .all(|r| r.status == ModRowStatus::Waiting)
    );
    assert!(model.prevalidate().is_err(), "a broken order never saves");

    assert!(model.apply_suggestion());
    let fixed = model.view();
    assert!(fixed.problem.is_none());
    assert_eq!(fixed.rows[0].id, "core-lib");
    assert!(fixed.rows.iter().all(|r| r.status == ModRowStatus::Active));
}

#[cfg(unix)]
#[test]
fn an_unreadable_mods_folder_mod_folder_or_descriptor_keeps_the_list_read_only_and_settings_untouched()
 {
    let (scratch, install, base, mods) = sandbox_with_mods("mod-ui-unreadable", &[]);
    install_mod(&mods, "on", &[]);
    let off = install_mod(&mods, "off", &[]);
    let settings_path = scratch.join("settings.json");
    let mut store = store_at(&settings_path);
    let saved = entries(&[("off", false), ("on", true)]);
    store.replace_mods(saved.clone()).unwrap();
    let original = fs::read(&settings_path).unwrap();
    let state = booted(&install, &base, &mods, &saved);

    let check = |what: &str| {
        let mut model = ManagerModel::scan(&state);
        let view = model.view();
        let note = view.read_only_note.clone().unwrap_or_default();
        assert!(
            note.contains("could not be read and was skipped"),
            "{what}: {note}"
        );
        assert!(view.rows.iter().all(|r| r.toggle.is_none()), "{what}");
        assert!(!view.can_reload && !view.can_suggest, "{what}");
        assert_eq!(
            model.draft, saved,
            "{what}: the saved entries stay as they are"
        );
        model.toggle(&PackId::new("on").unwrap(), false);
        let err = model
            .prevalidate()
            .expect_err("never rewrite unseen entries");
        assert!(err.detail.contains("stays as saved"), "{what}: {err}");
    };
    if with_mode_000(&mods, || check("an unreadable mods folder")).is_none() {
        return;
    }
    with_mode_000(&off.join("mod.json"), || {
        check("an unreadable mod.json of a disabled mod");
    });
    with_mode_000(&off, || check("an unreadable folder of a disabled mod"));
    assert_eq!(fs::read(&settings_path).unwrap(), original);
}

#[test]
fn a_broken_copy_has_its_own_label_and_never_borrows_a_siblings_requirements() {
    let (_scratch, install, base, mods) = sandbox_with_mods("mod-ui-broken-copy", &[]);
    install_mod(&mods, "support", &[]);
    install_mod_with(
        &mods,
        "sample",
        &json!({"name":"Good copy","requires":{"support":"*"}}),
        &[],
    );
    install_mod_with(
        &mods,
        "spare",
        &json!({"id":"sample","unexpected":true}),
        &[],
    );
    let saved = entries(&[("support", true), ("sample", true)]);
    let state = booted(&install, &base, &mods, &saved);
    let view = ManagerModel::scan(&state).view();
    let good = view
        .rows
        .iter()
        .find(|r| r.id == "sample" && r.status == ModRowStatus::Active)
        .unwrap();
    assert_eq!(good.name, "Good copy");
    assert_eq!(good.requires, ["support"]);
    assert_eq!(good.toggle, Some(false));
    let bad = view
        .rows
        .iter()
        .find(|r| r.status == ModRowStatus::Invalid)
        .unwrap();
    assert_eq!(bad.id, "sample");
    assert_eq!(bad.name, "spare");
    assert!(bad.requires.is_empty());
    assert!(bad.description.is_some());
    assert_eq!(bad.load_slot, None);
    assert_eq!(bad.toggle, None);

    let mut nav = ModListNav::default();
    let mut keys = vec![good.key.clone(), bad.key.clone()];
    assert_eq!(nav.sync_rows(&keys), Some(0));
    assert!(nav.move_selection(1, &keys));
    assert_eq!(nav.sync_rows(&keys), Some(1));
    keys.reverse();
    assert_eq!(nav.sync_rows(&keys), Some(0));
    nav.track_action("sample", RowFocusKind::Toggle);
    assert_eq!(nav.sync_rows(&keys), Some(1));
}

#[test]
fn folders_claiming_a_reserved_id_keep_their_own_records_and_focus() {
    let (_scratch, install, base, mods) = sandbox_with_mods("mod-ui-duplicates", &[]);
    let state = booted(&install, &base, &mods, &entries(&[]));
    install_mod_with(
        &mods,
        "psiv",
        &json!({"name":"Original", "description":"first"}),
        &[],
    );
    install_mod_with(
        &mods,
        "sample-copy",
        &json!({"id":"psiv","name":"Second","description":"copy","requires":{"other":"*"}}),
        &[],
    );
    let view = ManagerModel::scan(&state).view();
    let [first, other] = view.rows.as_slice() else {
        panic!("expected duplicate rows, got {:?}", view.rows)
    };
    for row in [first, other] {
        assert_eq!(row.status, ModRowStatus::Duplicate);
        assert_eq!(row.id, "psiv");
        assert_eq!(row.toggle, None);
        assert_eq!(row.load_slot, None);
    }
    let (a, b) = if first.name == "Original" {
        (first, other)
    } else {
        (other, first)
    };
    assert_eq!(a.name, "Original");
    assert_eq!(a.description.as_deref(), Some("first"));
    assert!(a.requires.is_empty());
    assert_eq!(b.name, "Second");
    assert_eq!(b.description.as_deref(), Some("copy"));
    assert_eq!(b.requires, ["other"]);
    let mut nav = ModListNav::default();
    let mut keys = vec![a.key.clone(), b.key.clone()];
    assert_eq!(nav.sync_rows(&keys), Some(0));
    keys.reverse();
    assert_eq!(nav.sync_rows(&keys), Some(1));
}

#[test]
fn invalid_folder_does_not_inherit_the_valid_packs_dependency_errors() {
    let (_scratch, install, base, mods) = sandbox_with_mods("mod-ui-problems", &[]);
    let state = booted(&install, &base, &mods, &entries(&[]));
    install_mod_with(&mods, "sample", &json!({"requires":{"missing":"*"}}), &[]);
    install_mod_with(
        &mods,
        "broken",
        &json!({"id":"sample","unexpected":true}),
        &[],
    );
    let view = ManagerModel::scan(&state).view();
    let bad = view
        .rows
        .iter()
        .find(|r| r.status == ModRowStatus::Invalid)
        .unwrap();
    let good = view
        .rows
        .iter()
        .find(|r| r.status != ModRowStatus::Invalid)
        .unwrap();
    assert_eq!(good.problems.len(), 1);
    assert!(
        bad.problems.is_empty(),
        "a broken copy inherited a valid copy's dependency error"
    );
}

#[test]
fn mod_list_nav_restores_focus_and_follows_reordered_mod_rows() {
    let mut nav = ModListNav::default();
    let pack = |id: &str| RowKey::Pack(id.to_owned());
    let rows = ["alpha", "beta", "gamma"].map(pack);
    assert_eq!(nav.sync_rows(&rows), Some(0));
    assert!(nav.move_selection(1, &rows) && nav.selected_index() == 1);
    assert!(nav.move_selection(-1, &rows) && nav.selected_index() == 0);
    assert!(nav.move_selection(-1, &rows) && nav.selected_index() == 2);

    nav.track_action("gamma", RowFocusKind::MoveUp);
    let moved = ["alpha", "gamma", "beta"].map(pack);
    assert_eq!(nav.sync_rows(&moved), Some(1));
    assert_eq!(nav.focus_kind(), RowFocusKind::MoveUp);

    nav.track_action("gamma", RowFocusKind::Toggle);
    assert_eq!(nav.sync_rows(&moved), Some(1));
    assert_eq!(nav.focus_kind(), RowFocusKind::Toggle);

    assert!(nav.select_index(2, &moved));
    assert_eq!(nav.selected_index(), 2);
    assert!(!nav.select_index(9, &moved));
    assert_eq!(nav.selected_index(), 2);
    assert!(!nav.select_index(0, &[]));

    assert_eq!(nav.sync_rows(&[pack("alpha")]), Some(0));
    assert_eq!(nav.sync_rows(&[]), None);
    assert_eq!(nav.selected_index(), 0);
}

#[test]
fn unconfigured_source_preserves_vanilla_title_and_renders_read_only_empty_manager() {
    let (_scratch, _install, base, _mods) = sandbox_with_mods("mod-ui-unconfigured", &[]);
    let state = ModTitleState {
        source: ModSourceMode::Unconfigured,
        base_pack: base,
        active: Vec::new(),
        loaded: Vec::new(),
        discovered_count: 5,
        save_notice: None,
        saved: ModSettings::default(),
        save_dir: None,
        settings_writable: true,
    };
    assert!(!state.needs_title_overlay());
    for phase in [
        TitlePhase::PressStart,
        TitlePhase::Menu,
        TitlePhase::Slots,
        TitlePhase::SoundTest,
    ] {
        assert_eq!(
            title_hud_visibility(phase, &[], 5, &state.source, None, false),
            TitleHudVisibility::default()
        );
    }

    let model = ManagerModel::scan(&state);
    let view = model.view();
    assert!(view.rows.is_empty());
    assert!(!view.can_reload && !view.can_suggest && !view.can_rescan);
    assert!(view.source_summary.contains("No mod folder configured"));
    assert!(
        view.read_only_note
            .as_deref()
            .is_some_and(|n| n.contains("--mods-dir"))
    );
    assert_eq!(model.prevalidate().unwrap(), ModsRequest::Reload);
}

#[test]
fn format_row_title_formats_slot_version_id_and_total_conversion_badge() {
    let active_row = ModListRow {
        key: RowKey::Pack("alpha".to_owned()),
        load_slot: Some(1),
        id: "alpha".to_owned(),
        name: "Alpha".to_owned(),
        version: "1.2.0".to_owned(),
        description: None,
        total_conversion: false,
        requires: Vec::new(),
        problems: Vec::new(),
        status: ModRowStatus::Active,
        toggle: Some(false),
        can_move_up: false,
        can_move_down: false,
    };
    assert_eq!(format_row_title(&active_row), "#1  Alpha v1.2.0  [alpha]");

    let tc_row = ModListRow {
        key: RowKey::Folder("/mods/broken".to_owned()),
        load_slot: None,
        id: "tc-pack".to_owned(),
        name: "Total Mod".to_owned(),
        version: String::new(),
        description: None,
        total_conversion: true,
        requires: Vec::new(),
        problems: Vec::new(),
        status: ModRowStatus::Disabled,
        toggle: Some(true),
        can_move_up: false,
        can_move_down: false,
    };
    assert_eq!(
        format_row_title(&tc_row),
        "--  Total Mod  [tc-pack]  [TOTAL CONVERSION]"
    );
}
