use super::*;
use kit_pack::{ModProfileDiff, init_mod_dir};
use psiv_data::mods::ModManifest;
use std::fs;

#[test]
fn broken_mod_error_view_formats_fields_and_resolves_disable_target() {
    let mods_dir = psiv_testkit::scratch_dir("mod-ui-error-view");
    let bad_dir = mods_dir.join("tough-zoran");
    init_mod_dir(
        &bad_dir,
        &ModManifest::new("tough-zoran", "Tough Zoran", "1.0.0"),
    )
    .unwrap();

    let source = ModSourceMode::Directory {
        mods_dir: mods_dir.to_path_buf(),
    };
    let error = ModError::new(
        "tough-zoran",
        "battle/enemies.json",
        "invalid value: integer `70000`, expected u16",
    );
    let view = ModErrorView::from_error(&source, &error);
    assert_eq!(view.mod_label, "tough-zoran");
    assert_eq!(view.file_label, "battle/enemies.json");
    assert!(view.detail.contains("70000"), "{}", view.detail);
    assert_eq!(
        view.disable_target,
        Some(DisableTarget {
            mod_id: "tough-zoran".to_owned(),
            mod_dir: bad_dir.clone(),
        })
    );
    assert_eq!(
        view.disable_button_label.as_deref(),
        Some("Disable `tough-zoran` & Retry")
    );
    assert!(view.recovery_hint.contains("PSIV_MODS=none"));
    assert!(view.recovery_hint.contains(&mods_dir.display().to_string()));

    // Negative control 1: explicit PSIV_MODS override must NOT offer a disable button.
    let explicit = ModSourceMode::ExplicitPaths {
        paths: vec![bad_dir.clone()],
    };
    let explicit_view = ModErrorView::from_error(&explicit, &error);
    assert_eq!(explicit_view.disable_target, None);
    assert_eq!(explicit_view.disable_button_label, None);
    assert!(explicit_view.recovery_hint.contains("PSIV_MODS"));

    // Negative control 2: duplicate mod IDs must NOT guess which folder to disable.
    init_mod_dir(
        &mods_dir.join("tough-zoran-dup"),
        &ModManifest::new("tough-zoran", "Tough Zoran", "1.0.0"),
    )
    .unwrap();
    let dup_view = ModErrorView::from_error(&source, &error);
    assert_eq!(dup_view.disable_target, None);

    // Negative control 3: unparseable mod.json cannot be auto-disabled.
    let syntax_dir = mods_dir.join("syntax-err");
    fs::create_dir_all(&syntax_dir).unwrap();
    fs::write(syntax_dir.join("mod.json"), "{broken").unwrap();
    let syntax_err = ModError::new(
        syntax_dir.display().to_string(),
        "mod.json",
        "invalid JSON: key must be a string",
    );
    let syntax_view = ModErrorView::from_error(&source, &syntax_err);
    assert_eq!(syntax_view.disable_target, None);

    // Mod with `"enabled": false` in mod.json enabled via settings.json still gets Disable & Retry.
    let settings_dir = mods_dir.join("settings-enabled");
    let mut settings_manifest = ModManifest::new("settings-enabled", "Settings Enabled", "1.0.0");
    settings_manifest.enabled = false;
    init_mod_dir(&settings_dir, &settings_manifest).unwrap();
    let settings_err = ModError::new(
        "settings-enabled",
        "battle/enemies.json",
        "invalid value: integer `70000`, expected u16",
    );
    let without_settings = ModErrorView::from_error(&source, &settings_err);
    assert_eq!(without_settings.disable_target, None);

    let user_mods = ModUserSettings {
        enabled: vec!["settings-enabled".to_owned()],
        disabled: Vec::new(),
        load_order: Vec::new(),
    };
    let with_settings = ModErrorView::from_error_with_settings(&source, &settings_err, &user_mods);
    assert_eq!(
        with_settings.disable_target,
        Some(DisableTarget {
            mod_id: "settings-enabled".to_owned(),
            mod_dir: settings_dir,
        })
    );
    assert_eq!(
        with_settings.disable_button_label.as_deref(),
        Some("Disable `settings-enabled` & Retry")
    );
}

#[test]
fn vanilla_title_visibility_shows_nothing_while_modded_and_notices_appear() {
    let dir_source = ModSourceMode::Directory {
        mods_dir: PathBuf::from("/tmp/nonexistent-mods"),
    };
    let env_none = ModSourceMode::DisabledByEnv {
        raw: "none".to_owned(),
    };
    let ignored = ModSourceMode::IgnoredForSession {
        underlying: IgnoredModSource::Directory {
            mods_dir: PathBuf::from("/tmp/nonexistent-mods"),
        },
    };
    let mod_a = ModManifest::new("hard-mode", "Hard Mode", "1.0.0");

    // Negative control: pure vanilla run has zero overlay elements on every title phase.
    let vanilla_state = ModTitleState::new(dir_source.clone(), Vec::new(), None);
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
    let active_menu = title_hud_visibility(
        TitlePhase::Menu,
        std::slice::from_ref(&mod_a),
        1,
        &dir_source,
        None,
        false,
    );
    assert!(active_menu.show_active_mods_banner);
    assert!(active_menu.show_mods_button);
    assert!(!active_menu.show_save_notice);

    for quiet_phase in [TitlePhase::Sega, TitlePhase::Reveal, TitlePhase::SoundTest] {
        let quiet = title_hud_visibility(
            quiet_phase,
            std::slice::from_ref(&mod_a),
            1,
            &dir_source,
            None,
            false,
        );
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

    let m1 = ModManifest::new("alpha", "Alpha", "1.0.0");
    let m2 = ModManifest::new("beta", "Beta", "2.1.0");
    let m3 = ModManifest::new("gamma", "Gamma", "0.9.0");
    let m4 = ModManifest::new("delta", "Delta", "3.0.0");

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
fn mod_list_and_toggle_persist_directory_mods_and_refuse_read_only_overrides() {
    let mods_dir = psiv_testkit::scratch_dir("mod-ui-list-toggle");
    let mut m1 = ModManifest::new("alpha", "Alpha", "1.0.0");
    m1.order = 10;
    let mut m2 = ModManifest::new("beta", "Beta", "1.2.0");
    m2.order = 20;
    m2.enabled = false;
    init_mod_dir(&mods_dir.join("alpha"), &m1).unwrap();
    init_mod_dir(&mods_dir.join("beta"), &m2).unwrap();

    fs::create_dir_all(mods_dir.join("broken")).unwrap();
    fs::write(mods_dir.join("broken/mod.json"), "{bad").unwrap();

    let dir_source = ModSourceMode::Directory {
        mods_dir: mods_dir.to_path_buf(),
    };
    let list = build_mod_list(&dir_source, std::slice::from_ref(&m1), false);
    assert_eq!(list.rows.len(), 3);
    assert_eq!(list.rows[0].status, ModRowStatus::Active);
    assert_eq!(list.rows[0].load_slot, Some(1));
    assert_eq!(list.rows[0].next_enabled, Some(false));
    assert_eq!(list.rows[1].status, ModRowStatus::Disabled);
    assert_eq!(list.rows[1].load_slot, None);
    assert_eq!(list.rows[1].next_enabled, Some(true));
    assert_eq!(list.rows[2].status, ModRowStatus::Invalid);
    assert_eq!(list.rows[2].toggle_dir, None);
    assert!(!list.can_reload);

    // Toggle beta on and alpha off in mod.json.
    let beta_on = toggle_mod_in_source(&dir_source, &mods_dir.join("beta"), true).unwrap();
    assert!(beta_on.enabled);
    let alpha_off = toggle_mod_in_source(&dir_source, &mods_dir.join("alpha"), false).unwrap();
    assert!(!alpha_off.enabled);

    let after = build_mod_list(&dir_source, std::slice::from_ref(&m1), true);
    assert!(after.can_reload);
    assert_eq!(after.rows[0].id, "alpha");
    assert_eq!(after.rows[0].status, ModRowStatus::DisabledPendingReload);
    assert_eq!(after.rows[1].id, "beta");
    assert_eq!(after.rows[1].status, ModRowStatus::EnabledPendingReload);

    // Negative controls: ExplicitPaths and DisabledByEnv are read-only and refuse toggling.
    let explicit = ModSourceMode::ExplicitPaths {
        paths: vec![mods_dir.join("alpha")],
    };
    let explicit_list = build_mod_list(&explicit, std::slice::from_ref(&m1), false);
    assert!(explicit_list.read_only_note.is_some());
    assert_eq!(explicit_list.rows.len(), 1);
    assert_eq!(explicit_list.rows[0].toggle_dir, None);
    assert!(toggle_mod_in_source(&explicit, &mods_dir.join("alpha"), false).is_err());

    let env_none = ModSourceMode::DisabledByEnv {
        raw: "none".to_owned(),
    };
    assert!(toggle_mod_in_source(&env_none, &mods_dir.join("alpha"), true).is_err());

    // Negative control: bypassed ExplicitPaths stays read-only, lists the explicit paths
    // (not unrelated mods/ entries), allows reload, and refuses toggling.
    let bypassed_explicit = ModSourceMode::IgnoredForSession {
        underlying: IgnoredModSource::ExplicitPaths {
            paths: vec![mods_dir.join("broken"), mods_dir.join("beta")],
        },
    };
    let bypassed_list = build_mod_list(&bypassed_explicit, &[], false);
    assert!(bypassed_list.read_only_note.is_some());
    assert!(bypassed_list.can_reload);
    assert_eq!(bypassed_list.rows.len(), 2);
    assert_eq!(bypassed_list.rows[0].status, ModRowStatus::Invalid);
    assert_eq!(bypassed_list.rows[0].toggle_dir, None);
    assert_eq!(bypassed_list.rows[1].id, "beta");
    assert_eq!(bypassed_list.rows[1].status, ModRowStatus::Bypassed);
    assert_eq!(bypassed_list.rows[1].toggle_dir, None);
    assert!(toggle_mod_in_source(&bypassed_explicit, &mods_dir.join("beta"), false).is_err());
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
}

#[test]
fn settings_backed_mod_list_exposes_total_conversion_dependencies_and_reorder() {
    let mods_dir = psiv_testkit::scratch_dir("mod-ui-settings-order");
    let mut m1 = ModManifest::new("alpha", "Alpha", "1.0.0");
    m1.order = 10;
    m1.dependencies = vec!["core-lib".to_owned()];
    let mut m2 = ModManifest::new("beta", "Beta", "1.0.0");
    m2.order = 20;
    m2.replaces_base = true;
    m2.enabled = false;
    init_mod_dir(&mods_dir.join("alpha"), &m1).unwrap();
    init_mod_dir(&mods_dir.join("beta"), &m2).unwrap();

    let source = ModSourceMode::Directory {
        mods_dir: mods_dir.to_path_buf(),
    };
    let mut user_mods = ModUserSettings::default();
    apply_mod_toggle_to_user_settings(&mut user_mods, "beta", true);
    assert!(apply_mod_move_to_user_settings(
        &mut user_mods,
        &["alpha".to_owned(), "beta".to_owned()],
        "beta",
        -1
    ));

    let view = build_mod_list_with_settings(&source, std::slice::from_ref(&m1), &user_mods, true);
    assert_eq!(view.rows.len(), 2);
    assert_eq!(view.rows[0].id, "beta");
    assert!(view.rows[0].replaces_base);
    assert!(!view.rows[0].can_move_up);
    assert!(view.rows[0].can_move_down);
    assert_eq!(view.rows[0].status, ModRowStatus::EnabledPendingReload);
    assert_eq!(view.rows[1].id, "alpha");
    assert_eq!(view.rows[1].dependencies, vec!["core-lib".to_owned()]);
    assert!(view.rows[1].can_move_up);
    assert!(!view.rows[1].can_move_down);
}

#[test]
fn prevalidation_failure_preserves_existing_settings_json_and_success_persists() {
    let scratch = psiv_testkit::scratch_dir("mod-ui-prevalidate");
    let sandbox_pack = psiv_testkit::sandbox_pack();
    let mods_dir = scratch.join("mods");
    let settings_path = scratch.join("settings.json");

    // Seed an existing valid settings.json on disk.
    let mut initial_settings = psiv_data::PlayerSettings::default();
    initial_settings.mods.enabled = vec!["good-mod".to_owned()];
    initial_settings.save_to_path(&settings_path).unwrap();
    let original_bytes = fs::read(&settings_path).unwrap();

    // Install one valid mod and one broken mod (invalid scene NPC index).
    crate::test_support::install_mod(&mods_dir, "good-mod", 10, &[]);
    crate::test_support::install_mod(
        &mods_dir,
        "broken-mod",
        20,
        &[(
            "scenes/bad.script",
            b"scene 0x0001\nname \"bad_npc\"\ntarget_map 0x010\nset_npc_dialogue 99 0\nend\n",
        )],
    );

    let source = ModSourceMode::Directory {
        mods_dir: mods_dir.clone(),
    };

    // Draft enabling broken-mod fails pre-validation and MUST leave settings.json untouched.
    let broken_draft = ModUserSettings {
        enabled: vec!["good-mod".to_owned(), "broken-mod".to_owned()],
        disabled: Vec::new(),
        load_order: vec!["good-mod".to_owned(), "broken-mod".to_owned()],
    };
    let err = manager_state::prevalidate_and_persist_draft(
        &sandbox_pack,
        &source,
        &broken_draft,
        Some(&settings_path),
    )
    .expect_err("broken mod draft must fail pre-validation");
    assert!(err.contains("broken-mod"), "{err}");
    assert_eq!(
        fs::read(&settings_path).unwrap(),
        original_bytes,
        "settings.json must remain byte-identical on pre-validation failure"
    );

    // Valid draft disabling broken-mod passes pre-validation and persists cleanly.
    let valid_draft = ModUserSettings {
        enabled: vec!["good-mod".to_owned()],
        disabled: vec!["broken-mod".to_owned()],
        load_order: vec!["good-mod".to_owned(), "broken-mod".to_owned()],
    };
    let saved = manager_state::prevalidate_and_persist_draft(
        &sandbox_pack,
        &source,
        &valid_draft,
        Some(&settings_path),
    )
    .expect("valid draft must pass pre-validation");
    assert!(saved);
    let persisted = psiv_data::PlayerSettings::load_or_default(&settings_path).unwrap();
    assert_eq!(persisted.mods, valid_draft.sanitized());
}

#[test]
fn reordered_badge_auto_sort_advisories_and_save_profile_display() {
    let scratch = psiv_testkit::scratch_dir("mod-ui-reordered-advisories");
    let mods_dir = scratch.join("mods");

    let mut core = ModManifest::new("core-lib", "Core Lib", "1.0.0");
    core.order = 10;
    let mut addon = ModManifest::new("addon-pack", "Addon Pack", "1.0.0");
    addon.order = 20;
    addon.dependencies = vec!["core-lib".to_owned()];

    init_mod_dir(&mods_dir.join("core-lib"), &core).unwrap();
    init_mod_dir(&mods_dir.join("addon-pack"), &addon).unwrap();
    fs::write(mods_dir.join("core-lib/assets/shared.png"), b"core").unwrap();
    fs::write(mods_dir.join("addon-pack/assets/shared.png"), b"addon").unwrap();

    let source = ModSourceMode::Directory {
        mods_dir: mods_dir.clone(),
    };
    let active_mods = vec![core.clone(), addon.clone()];
    let save_dir = scratch.join("saves/mods/core-lib+addon-pack");

    // Matching active order: both ACTIVE, non-blocking overwrite warning, no reload needed.
    let matched = build_mod_list_with_profile(
        &source,
        &active_mods,
        &ModUserSettings::default(),
        false,
        Some(&save_dir),
    );
    assert!(!matched.can_reload);
    assert!(matched.can_auto_sort);
    assert!(matched.can_rescan);
    assert_eq!(matched.rows[0].status, ModRowStatus::Active);
    assert_eq!(matched.rows[1].status, ModRowStatus::Active);
    assert!(!matched.has_blocking_advisories);
    assert!(
        matched
            .advisory_summary
            .as_deref()
            .is_some_and(|s| s.contains("1 file overwrite warning")),
        "{:?}",
        matched.advisory_summary
    );
    assert_eq!(matched.rows[1].advisories.len(), 1);
    assert_eq!(
        manager_state::format_advisory_badge(matched.rows[1].advisories[0].kind),
        "[OVERWRITE]"
    );
    assert!(
        matched
            .save_profile_label
            .contains("Save Profile: core-lib+addon-pack"),
        "{}",
        matched.save_profile_label
    );

    // Reorder draft to [addon-pack, core-lib]: both rows get REORDERED (reload) + blocking advisory.
    let mut draft = ModUserSettings {
        enabled: Vec::new(),
        disabled: Vec::new(),
        load_order: vec!["addon-pack".to_owned(), "core-lib".to_owned()],
    };
    let reordered =
        build_mod_list_with_profile(&source, &active_mods, &draft, false, Some(&save_dir));
    assert!(reordered.can_reload);
    assert_eq!(reordered.rows[0].id, "addon-pack");
    assert_eq!(
        reordered.rows[0].status,
        ModRowStatus::ReorderedPendingReload
    );
    assert_eq!(reordered.rows[0].status.badge_text(), "REORDERED (reload)");
    assert_eq!(reordered.rows[1].id, "core-lib");
    assert_eq!(
        reordered.rows[1].status,
        ModRowStatus::ReorderedPendingReload
    );
    assert!(reordered.has_blocking_advisories);
    assert!(
        reordered
            .advisory_summary
            .as_deref()
            .is_some_and(|s| s.contains("1 blocking issue")),
        "{:?}",
        reordered.advisory_summary
    );
    assert!(
        reordered
            .save_profile_label
            .contains("->  addon-pack+core-lib (on reload)"),
        "{}",
        reordered.save_profile_label
    );

    // Auto-sort restores [core-lib, addon-pack] and resolves the blocking dependency advisory.
    let sorted = manager_state::auto_sort_draft_settings(&source, &mut draft).expect("auto-sort");
    assert_eq!(sorted, vec!["core-lib", "addon-pack"]);
    let fixed = build_mod_list_with_profile(&source, &active_mods, &draft, false, Some(&save_dir));
    assert!(!fixed.has_blocking_advisories);
    assert_eq!(fixed.rows[0].id, "core-lib");
    assert_eq!(fixed.rows[0].status, ModRowStatus::Active);

    // Save profile label displays vanilla clearly when no mods are active.
    let vanilla_label = manager_state::format_save_profile_label(&[], &[], None);
    assert_eq!(vanilla_label, "Save Profile: vanilla");
    let vanilla_to_mod = manager_state::format_save_profile_label(&[], &[core], None);
    assert_eq!(
        vanilla_to_mod,
        "Save Profile: vanilla  ->  core-lib (on reload)"
    );
}
