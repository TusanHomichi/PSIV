use super::*;

use bevy::window::{PresentMode, WindowMode as BevyWindowMode};
use psiv_data::settings::{BattleRngMode, TextSpeed};
use serde_json::json;

use crate::controls::default_sandbox_pack;
use crate::windowed::WindowMods;

fn unique_temp(label: &str) -> PathBuf {
    fs::canonicalize(std::env::temp_dir())
        .unwrap()
        .join(format!(
            "psiv-window-settings-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system clock")
                .as_nanos()
        ))
}

#[test]
fn settings_state_loads_v3_migrates_v2_isolates_newer_and_quarantines_damaged() {
    let root = unique_temp("store");
    fs::create_dir_all(&root).unwrap();
    let empty_scan = MigrationScan::default();

    // 1. Missing file: defaults, writable, never created until first real save.
    let missing_path = root.join("missing.json");
    let mut missing_state = SettingsState::open_for_window(
        Some(&missing_path),
        &empty_scan,
        SettingsModPolicy::RefuseEnabled,
    )
    .expect("open missing");
    assert!(!missing_state.from_file());
    assert!(missing_state.can_save());
    assert!(!missing_state.is_dirty());
    assert!(missing_state.load_notice().is_none());
    assert!(matches!(missing_state.save_if_dirty(), SaveOutcome::Clean));
    assert!(!missing_path.exists());

    // 2. Valid v3 with UTF-8 BOM and disabled mod entry loads, leaves disk untouched on no-op,
    //    and persists updates for a fresh reopen.
    let v3_path = root.join("v3.json");
    let v3_json = r#"{
        "format_version": 3,
        "mods": { "root": null, "entries": [{ "id": "unused-mod", "enabled": false }] },
        "game": {
            "graphics": { "aspect_mode": "retail4x3", "window_scale": 2, "reduce_flashes": true },
            "audio": { "muted": true, "master_pct": 55 },
            "gameplay": { "battle_rng_mode": "seeded", "battle_rng_seed": 123, "turbo_multiplier": 4, "always_turbo": true, "pause_on_unfocus": true, "text_speed": "instant" },
            "input": { "layout_preset": "genesis_abc", "deadzone_pct": 35 }
        }
    }"#;
    let mut with_bom = vec![0xEF, 0xBB, 0xBF];
    with_bom.extend_from_slice(v3_json.as_bytes());
    fs::write(&v3_path, &with_bom).unwrap();

    let mut v3_state = SettingsState::open_for_window(
        Some(&v3_path),
        &empty_scan,
        SettingsModPolicy::RefuseEnabled,
    )
    .expect("load v3");
    assert!(v3_state.from_file());
    assert!(v3_state.can_save());
    assert!(!v3_state.is_dirty());
    assert_eq!(
        v3_state.settings().graphics.aspect_mode,
        AspectMode::Retail4x3
    );
    assert_eq!(v3_state.settings().graphics.window_scale, 2);
    assert!(v3_state.settings().graphics.reduce_flashes);
    assert!(v3_state.settings().audio.muted);
    assert_eq!(v3_state.settings().audio.master_pct, 55);
    assert_eq!(
        v3_state.settings().gameplay.battle_rng_mode,
        BattleRngMode::Seeded
    );
    assert_eq!(v3_state.settings().gameplay.text_speed, TextSpeed::Instant);
    assert_eq!(v3_state.settings().input.deadzone_pct, 35);
    assert!(matches!(v3_state.save_if_dirty(), SaveOutcome::Clean));
    assert_eq!(
        fs::read(&v3_path).unwrap(),
        with_bom,
        "no-op must not rewrite file"
    );

    let mut updated_v3 = v3_state.settings().clone();
    updated_v3.audio.muted = false;
    updated_v3.graphics.window_scale = 5;
    v3_state.replace_game(updated_v3).expect("save v3 update");
    let reopened = SettingsState::open_for_window(
        Some(&v3_path),
        &empty_scan,
        SettingsModPolicy::RefuseEnabled,
    )
    .expect("reopen v3");
    assert!(!reopened.settings().audio.muted);
    assert_eq!(reopened.settings().graphics.window_scale, 5);

    // 3. Valid v2 migrates in memory (leaving disk bytes untouched until a real save creates .v2.bak).
    let pack = root.join("v2-pack");
    fs::create_dir_all(&pack).unwrap();
    let sandbox = default_sandbox_pack();
    fs::copy(sandbox.join("manifest.json"), pack.join("manifest.json")).unwrap();
    fs::copy(sandbox.join("mod.json"), pack.join("mod.json")).unwrap();
    let mods_dir = root.join("v2-mods");
    let demo_dir = mods_dir.join("demo");
    fs::create_dir_all(&demo_dir).unwrap();
    fs::write(
        demo_dir.join("mod.json"),
        serde_json::to_vec(&json!({
            "schema_version": 1,
            "id": "demo",
            "name": "Demo",
            "version": "1.0.0",
            "kind": "overlay"
        }))
        .unwrap(),
    )
    .unwrap();
    let prepared_v2 = PreparedWindowMods::prepare(
        &pack,
        &WindowMods::Folder(mods_dir),
        &root.join("v2-scratch"),
    )
    .unwrap();
    let v2_path = root.join("v2.json");
    let v2_bytes = br#"{"graphics": {"frame_pacing": "uncapped"}, "mods": {"disabled": ["demo"]}}"#;
    fs::write(&v2_path, v2_bytes).unwrap();
    let mut v2_state = SettingsState::open_for_window(
        Some(&v2_path),
        prepared_v2.migration_scan(),
        SettingsModPolicy::AllowEntries,
    )
    .expect("migrate v2");
    assert_eq!(
        v2_state.settings().graphics.frame_pacing,
        psiv_data::FramePacing::Uncapped
    );
    assert!(
        v2_state
            .load_notice()
            .is_some_and(|n| n.contains("upgraded from version 2")),
        "{:?}",
        v2_state.load_notice()
    );
    assert!(matches!(v2_state.save_if_dirty(), SaveOutcome::Clean));
    assert_eq!(
        fs::read(&v2_path).unwrap(),
        v2_bytes,
        "no-op save must leave v2 intact"
    );

    let mut migrated_edit = v2_state.settings().clone();
    migrated_edit.graphics.window_scale = 2;
    v2_state
        .replace_game(migrated_edit)
        .expect("save migrated v2");
    assert_eq!(fs::read(root.join("v2.json.v2.bak")).unwrap(), v2_bytes);
    let post_mig = SettingsState::open_for_window(
        Some(&v2_path),
        prepared_v2.migration_scan(),
        SettingsModPolicy::AllowEntries,
    )
    .unwrap();
    assert!(post_mig.load_notice().is_none());
    assert_eq!(post_mig.settings().graphics.window_scale, 2);
    assert_eq!(
        post_mig.settings().graphics.frame_pacing,
        psiv_data::FramePacing::Uncapped
    );

    // 4. Unscanned v2 migration locks saving and keeps the file untouched on disk.
    let v2_locked_path = root.join("v2_locked.json");
    fs::write(&v2_locked_path, v2_bytes).unwrap();
    let gap_scan = MigrationScan::unscanned("broken base pack");
    let mut v2_locked = SettingsState::open_for_window(
        Some(&v2_locked_path),
        &gap_scan,
        SettingsModPolicy::AllowEntries,
    )
    .expect("locked v2 stays readable");
    assert!(!v2_locked.can_save());
    assert!(
        v2_locked
            .persistence_notice()
            .is_some_and(|n| n.contains("broken base pack"))
    );
    let mut in_mem = v2_locked.settings().clone();
    in_mem.audio.muted = true;
    v2_locked
        .replace_game(in_mem)
        .expect_err("locked store refuses save");
    assert!(v2_locked.settings().audio.muted);
    assert_eq!(fs::read(&v2_locked_path).unwrap(), v2_bytes);

    // 5. Newer format_version stays untouched on disk, refuses save, and surfaces lock notices.
    let newer_path = root.join("newer.json");
    let newer_bytes = br#"{"format_version":999,"mods":{},"game":{"audio":{"muted":true}}}"#;
    fs::write(&newer_path, newer_bytes).unwrap();
    let mut newer_state = SettingsState::open_for_window(
        Some(&newer_path),
        &empty_scan,
        SettingsModPolicy::RefuseEnabled,
    )
    .expect("newer settings keep readable fields");
    assert!(!newer_state.can_save());
    assert!(newer_state.settings().audio.muted);
    assert!(
        newer_state
            .persistence_notice()
            .is_some_and(|n| n.contains("999"))
    );
    let mut newer_edit = newer_state.settings().clone();
    newer_edit.graphics.window_scale = 2;
    newer_state.edit_game(newer_edit);
    assert!(matches!(
        newer_state.save_if_dirty(),
        SaveOutcome::Locked(_)
    ));
    assert_eq!(fs::read(&newer_path).unwrap(), newer_bytes);

    // 6. Damaged files (syntax, dup key, out of range) are moved aside intact to .damaged and defaults used.
    for (name, body) in [
        ("bad_json", "{".as_bytes()),
        (
            "dup_key",
            br#"{"format_version":3,"format_version":3,"game":{}}"#,
        ),
        (
            "out_of_range",
            br#"{"format_version":3,"game":{"graphics":{"window_scale":99}}}"#,
        ),
    ] {
        let path = root.join(format!("{name}.json"));
        fs::write(&path, body).unwrap();
        let state = SettingsState::open_for_window(
            Some(&path),
            &empty_scan,
            SettingsModPolicy::RefuseEnabled,
        )
        .unwrap_or_else(|e| panic!("{name} damaged file should quarantine and boot: {e}"));
        assert!(state.can_save());
        assert!(!path.exists());
        assert_eq!(
            fs::read(root.join(format!("{name}.json.damaged"))).unwrap(),
            body
        );
        assert!(state.load_notice().is_some_and(|n| n.contains("damaged")));
        assert_eq!(*state.settings(), PlayerSettings::default());
    }

    // 7. Policy checks reject mods.root and enabled entries when disallowed without touching disk.
    let enabled_path = root.join("enabled_mod.json");
    let enabled_bytes =
        br#"{"format_version":3,"mods":{"entries":[{"id":"demo","enabled":true}]},"game":{}}"#;
    fs::write(&enabled_path, enabled_bytes).unwrap();
    let conflict_err = SettingsState::open_for_window(
        Some(&enabled_path),
        &empty_scan,
        SettingsModPolicy::RefuseEnabledConflictWithExplicitPaths,
    )
    .unwrap_err();
    assert!(conflict_err.contains("--mod"), "{conflict_err}");
    assert_eq!(fs::read(&enabled_path).unwrap(), enabled_bytes);

    let refuse_err = SettingsState::open_for_window(
        Some(&enabled_path),
        &empty_scan,
        SettingsModPolicy::RefuseEnabled,
    )
    .unwrap_err();
    assert!(refuse_err.contains("--mods-dir"), "{refuse_err}");

    let allowed = SettingsState::open_for_window(
        Some(&enabled_path),
        &empty_scan,
        SettingsModPolicy::AllowEntries,
    )
    .unwrap();
    assert_eq!(allowed.mods().entries.len(), 1);
    assert!(allowed.mods().entries[0].enabled);

    let custom_root_path = root.join("custom_root.json");
    let custom_root_bytes =
        br#"{"format_version":3,"mods":{"root":"custom-root","entries":[]},"game":{}}"#;
    fs::write(&custom_root_path, custom_root_bytes).unwrap();
    let custom_root_err = SettingsState::open_for_window(
        Some(&custom_root_path),
        &empty_scan,
        SettingsModPolicy::AllowEntries,
    )
    .unwrap_err();
    assert!(custom_root_err.contains("mods.root"), "{custom_root_err}");
    assert_eq!(fs::read(&custom_root_path).unwrap(), custom_root_bytes);

    // 8. Neutral state stays in memory and never touches disk.
    let mut neutral = SettingsState::neutral(preview_default_settings());
    assert!(neutral.is_verification_neutral());
    assert!(!neutral.can_save());
    assert!(neutral.path().is_none());
    assert!(matches!(neutral.save_if_dirty(), SaveOutcome::Clean));

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn settings_boundary_validation_blocks_pack_mod_scratch_and_escaping_symlinks() {
    let root = unique_temp("boundaries");
    fs::create_dir_all(&root).unwrap();
    let pack = root.join("pack");
    fs::create_dir_all(&pack).unwrap();
    let sandbox = default_sandbox_pack();
    fs::copy(sandbox.join("manifest.json"), pack.join("manifest.json")).unwrap();
    fs::copy(sandbox.join("mod.json"), pack.join("mod.json")).unwrap();

    let mods_dir = root.join("mods");
    let mod_dir = mods_dir.join("alpha");
    fs::create_dir_all(&mod_dir).unwrap();
    fs::write(
        mod_dir.join("mod.json"),
        serde_json::to_vec(&json!({
            "schema_version": 1,
            "id": "alpha",
            "name": "Alpha",
            "version": "1.0.0",
            "kind": "overlay"
        }))
        .unwrap(),
    )
    .unwrap();

    let scratch = root.join("scratch");
    let prepared =
        PreparedWindowMods::prepare(&pack, &WindowMods::Folder(mods_dir.clone()), &scratch)
            .unwrap();

    // Empty path, NUL byte, trailing separator/., directory, inside pack, inside mods_dir, inside scratch.
    assert!(validate_settings_path_boundaries(Path::new(""), &pack, &prepared, &scratch).is_err());
    #[cfg(unix)]
    {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        assert!(
            validate_settings_path_boundaries(
                Path::new(OsStr::from_bytes(b"bad\0.json")),
                &pack,
                &prepared,
                &scratch
            )
            .is_err()
        );
    }
    let trailing_base = root.join("trailing.json");
    assert!(
        validate_settings_path_boundaries(
            Path::new(&format!("{}/", trailing_base.display())),
            &pack,
            &prepared,
            &scratch
        )
        .is_err()
    );
    assert!(
        validate_settings_path_boundaries(
            Path::new(&format!("{}/.", trailing_base.display())),
            &pack,
            &prepared,
            &scratch
        )
        .is_err()
    );
    assert!(
        validate_settings_path_boundaries(
            Path::new(&format!("{}\\", trailing_base.display())),
            &pack,
            &prepared,
            &scratch
        )
        .is_err()
    );
    assert!(
        validate_settings_path_boundaries(
            Path::new(&format!("{}\\.", trailing_base.display())),
            &pack,
            &prepared,
            &scratch
        )
        .is_err()
    );

    // Use a non-verbatim root so `Path::join` retains `..` on Windows verbatim temp paths.
    let raw_root = std::env::temp_dir().join(root.file_name().unwrap());
    for base in [
        raw_root.join("pack"),
        raw_root.join("mods"),
        raw_root.join("scratch"),
    ] {
        let traversal = base
            .join("missing")
            .join("..")
            .join("..")
            .join("outside")
            .join("settings.json");
        assert!(
            traversal
                .components()
                .any(|c| matches!(c, Component::ParentDir)),
            "path must retain '..': {}",
            traversal.display()
        );
        assert!(validate_settings_path_boundaries(&traversal, &pack, &prepared, &scratch).is_err());
    }
    let raw_pack_traversal = if cfg!(windows) {
        PathBuf::from(format!(
            "{}\\missing\\..\\..\\outside\\settings.json",
            pack.display()
        ))
    } else {
        PathBuf::from(format!(
            "{}/missing/../../outside/settings.json",
            pack.display()
        ))
    };
    assert!(
        validate_settings_path_boundaries(&raw_pack_traversal, &pack, &prepared, &scratch).is_err()
    );
    assert!(validate_settings_path_boundaries(&root, &pack, &prepared, &scratch).is_err());
    assert!(
        validate_settings_path_boundaries(&pack.join("settings.json"), &pack, &prepared, &scratch)
            .is_err()
    );
    assert!(
        validate_settings_path_boundaries(&mods_dir.join("s.json"), &pack, &prepared, &scratch)
            .is_err()
    );
    assert!(
        validate_settings_path_boundaries(&scratch.join("s.json"), &pack, &prepared, &scratch)
            .is_err()
    );
    assert!(validate_settings_path_boundaries(&scratch, &pack, &prepared, &scratch).is_err());

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;

        // Dangling symlink pointing into pack or scratch (including trailing `/` and `/.`) is rejected.
        let into_pack = root.join("link-to-pack.json");
        symlink(pack.join("inside.json"), &into_pack).unwrap();
        assert!(validate_settings_path_boundaries(&into_pack, &pack, &prepared, &scratch).is_err());
        assert!(
            validate_settings_path_boundaries(
                Path::new(&format!("{}/", into_pack.display())),
                &pack,
                &prepared,
                &scratch
            )
            .is_err()
        );
        assert!(
            validate_settings_path_boundaries(
                Path::new(&format!("{}/.", into_pack.display())),
                &pack,
                &prepared,
                &scratch
            )
            .is_err()
        );

        let target_slash = root.join("target-slash.json");
        symlink("outside.json/", &target_slash).unwrap();
        assert!(
            validate_settings_path_boundaries(&target_slash, &pack, &prepared, &scratch).is_err()
        );
        let target_dot = root.join("target-dot.json");
        symlink("outside.json/.", &target_dot).unwrap();
        assert!(
            validate_settings_path_boundaries(&target_dot, &pack, &prepared, &scratch).is_err()
        );

        let into_scratch = root.join("link-to-scratch.json");
        symlink(scratch.join("inside.json"), &into_scratch).unwrap();
        assert!(
            validate_settings_path_boundaries(&into_scratch, &pack, &prepared, &scratch).is_err()
        );

        // Dangling intermediate directory symlinks targeting non-existent scratch/saves are rejected.
        let dir_to_scratch = root.join("dir-to-scratch");
        symlink(&scratch, &dir_to_scratch).unwrap();
        assert!(
            validate_settings_path_boundaries(
                &dir_to_scratch.join("settings.json"),
                &pack,
                &prepared,
                &scratch
            )
            .is_err()
        );
        let dir_to_saves = root.join("dir-to-saves");
        symlink(scratch.join("saves"), &dir_to_saves).unwrap();
        assert!(
            validate_settings_path_boundaries(
                &dir_to_saves.join("slot_1.sram"),
                &pack,
                &prepared,
                &scratch
            )
            .is_err()
        );
        let hop_a = root.join("hop-a");
        let hop_b = root.join("hop-b");
        symlink(&scratch, &hop_b).unwrap();
        symlink(&hop_b, &hop_a).unwrap();
        assert!(
            validate_settings_path_boundaries(
                &hop_a.join("nested/settings.json"),
                &pack,
                &prepared,
                &scratch
            )
            .is_err()
        );

        // Leaf symlink inside pack or existing scratch pointing outside is rejected without quarantine.
        let damaged_outside = root.join("damaged-outside.json");
        fs::write(&damaged_outside, b"{not-json").unwrap();
        let pack_leaf_link = pack.join("link.json");
        symlink(&damaged_outside, &pack_leaf_link).unwrap();
        assert!(
            validate_settings_path_boundaries(&pack_leaf_link, &pack, &prepared, &scratch).is_err()
        );
        let existing_scratch = root.join("existing-scratch");
        fs::create_dir_all(&existing_scratch).unwrap();
        let scratch_leaf_link = existing_scratch.join("link.json");
        symlink(&damaged_outside, &scratch_leaf_link).unwrap();
        assert!(
            validate_settings_path_boundaries(
                &scratch_leaf_link,
                &pack,
                &prepared,
                &existing_scratch
            )
            .is_err()
        );
        assert!(damaged_outside.exists());
        assert!(!root.join("damaged-outside.json.damaged").exists());

        // Shared ancestor symlink (macOS `/var -> /private/var` pattern) allows sibling settings.json.
        let alias_root = root.join("alias-root");
        let alias_parent = root.join("alias-target");
        let alias_pack = alias_parent.join("pack");
        let alias_mods = alias_parent.join("mods");
        let alias_mod_alpha = alias_mods.join("alpha");
        fs::create_dir_all(&alias_pack).unwrap();
        fs::create_dir_all(&alias_mod_alpha).unwrap();
        fs::copy(
            sandbox.join("manifest.json"),
            alias_pack.join("manifest.json"),
        )
        .unwrap();
        fs::copy(sandbox.join("mod.json"), alias_pack.join("mod.json")).unwrap();
        fs::copy(mod_dir.join("mod.json"), alias_mod_alpha.join("mod.json")).unwrap();
        symlink(&alias_parent, &alias_root).unwrap();
        let alias_prepared = PreparedWindowMods::prepare(
            &alias_root.join("pack"),
            &WindowMods::Folder(alias_root.join("mods")),
            &alias_root.join("scratch"),
        )
        .unwrap();
        validate_settings_path_boundaries(
            &alias_root.join("settings.json"),
            &alias_root.join("pack"),
            &alias_prepared,
            &alias_root.join("scratch"),
        )
        .expect("shared ancestor symlink allows sibling settings.json");
        let escape_dir = alias_pack.join("escape-dir");
        symlink(&root, &escape_dir).unwrap();
        assert!(
            validate_settings_path_boundaries(
                &alias_root.join("pack/escape-dir/settings.json"),
                &alias_root.join("pack"),
                &alias_prepared,
                &alias_root.join("scratch"),
            )
            .is_err()
        );
        let escape_leaf = alias_pack.join("escape-leaf.json");
        symlink(&damaged_outside, &escape_leaf).unwrap();
        assert!(
            validate_settings_path_boundaries(
                &alias_root.join("pack/escape-leaf.json"),
                &alias_root.join("pack"),
                &alias_prepared,
                &alias_root.join("scratch"),
            )
            .is_err()
        );

        // Symlink loop is refused before Store::open.
        let loop_a = root.join("loop-a.json");
        let loop_b = root.join("loop-b.json");
        symlink(&loop_b, &loop_a).unwrap();
        symlink(&loop_a, &loop_b).unwrap();
        assert!(validate_settings_path_boundaries(&loop_a, &pack, &prepared, &scratch).is_err());

        // Symlink targeting a valid regular file outside pack/mod/scratch succeeds and keeps link on save.
        let target = root.join("real-settings.json");
        fs::write(&target, br#"{"format_version":3,"game":{}}"#).unwrap();
        let link = root.join("link-settings.json");
        symlink(&target, &link).unwrap();
        validate_settings_path_boundaries(&link, &pack, &prepared, &scratch)
            .expect("sibling symlink outside boundaries allowed");
        let mut state = SettingsState::open_for_window(
            Some(&link),
            &MigrationScan::default(),
            SettingsModPolicy::AllowEntries,
        )
        .unwrap();
        let mut updated = state.settings().clone();
        updated.audio.muted = true;
        state.replace_game(updated).unwrap();
        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        let reread = SettingsState::open_for_window(
            Some(&target),
            &MigrationScan::default(),
            SettingsModPolicy::AllowEntries,
        )
        .unwrap();
        assert!(reread.settings().audio.muted);
    }

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn fullscreen_scale_edit_applies_on_return_to_windowed_and_lifecycle_flushes_dirty_edits() {
    use crate::windowed::WindowedExitReason;
    use crate::windowed::tests::build_non_gpu_windowed_app_with_settings;

    let root = unique_temp("fullscreen-scale-and-flush");
    fs::create_dir_all(&root).unwrap();
    let settings_path = root.join("settings.json");
    let mut initial = preview_default_settings();
    initial.graphics.window_scale = 2;

    let mut live_store = SettingsState::open_for_window(
        Some(&settings_path),
        &MigrationScan::default(),
        SettingsModPolicy::RefuseEnabled,
    )
    .unwrap();
    live_store.replace_game(initial.clone()).unwrap();

    let scratch = root.join("scratch");
    let max_frames = NonZeroU64::new(4);
    let max_steps = NonZeroU64::new(9);
    let (mut app, paths, outcome) = build_non_gpu_windowed_app_with_settings(
        &scratch,
        false,
        kit_bevy_host::AdapterPolicy::Auto,
        max_frames,
        max_steps,
        initial.clone(),
    );
    app.insert_resource(live_store);
    // Simulate startup `--scale 4` override while settings store `window_scale = 2`.
    app.world_mut()
        .query_filtered::<&mut Window, With<PrimaryWindow>>()
        .single_mut(app.world_mut())
        .unwrap()
        .resolution
        .set_physical_resolution(1280, 896);

    // 1. Unrelated edits preserve `--scale 4` and `max_steps = 9` while syncing monitor position.
    let mut updated = initial.clone();
    updated.gameplay.turbo_multiplier = 3;
    updated.graphics.monitor_index = Some(1);
    app.world_mut()
        .resource_mut::<SettingsState>()
        .edit_game(updated.clone());
    app.update();

    let step_ctrl = *app.world().resource::<WindowStepControl>();
    assert_eq!(step_ctrl.max_steps, max_steps);
    assert_eq!(step_ctrl.turbo_multiplier, 3);
    {
        let mut win_q = app
            .world_mut()
            .query_filtered::<&Window, With<PrimaryWindow>>();
        let win = win_q.single(app.world()).unwrap();
        assert_eq!(win.mode, BevyWindowMode::Windowed);
        assert_eq!(
            win.position,
            WindowPosition::Centered(MonitorSelection::Index(1))
        );
        assert_eq!(win.resolution.physical_size(), UVec2::new(1280, 896));
    }

    // 2. Changing window_scale while in BorderlessFullscreen defers the resize cleanly.
    updated.graphics.window_mode = WindowMode::BorderlessFullscreen;
    updated.graphics.window_scale = 3;
    app.world_mut()
        .resource_mut::<SettingsState>()
        .edit_game(updated.clone());
    app.update();
    {
        let mut win_q = app
            .world_mut()
            .query_filtered::<&Window, With<PrimaryWindow>>();
        let win = win_q.single(app.world()).unwrap();
        assert_eq!(
            win.mode,
            BevyWindowMode::BorderlessFullscreen(MonitorSelection::Index(1))
        );
        assert_eq!(win.resolution.physical_size(), UVec2::new(1280, 896));
    }

    // 3. Returning to Windowed applies the deferred `3x` (`960x672`) scale.
    updated.graphics.window_mode = WindowMode::Windowed;
    app.world_mut()
        .resource_mut::<SettingsState>()
        .edit_game(updated.clone());
    app.update();
    {
        let mut win_q = app
            .world_mut()
            .query_filtered::<&Window, With<PrimaryWindow>>();
        let win = win_q.single(app.world()).unwrap();
        assert_eq!(win.mode, BevyWindowMode::Windowed);
        assert_eq!(win.resolution.physical_size(), UVec2::new(960, 672));
    }

    // 4. Deferred `edit_game` stays dirty in memory until `windowed_lifecycle_system` hits max_frames.
    updated.gameplay.turbo_multiplier = 4;
    app.world_mut()
        .resource_mut::<SettingsState>()
        .edit_game(updated.clone());
    assert!(app.world().resource::<SettingsState>().is_dirty());
    app.update();

    assert!(!app.world().resource::<SettingsState>().is_dirty());
    assert_eq!(
        outcome.lock().unwrap().exit_reason,
        Some(WindowedExitReason::MaxFramesReached)
    );
    let reopened = SettingsState::open_for_window(
        Some(&settings_path),
        &MigrationScan::default(),
        SettingsModPolicy::RefuseEnabled,
    )
    .unwrap();
    assert_eq!(*reopened.settings(), updated);

    paths.verify_all_untouched().unwrap();
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn viewport_modes_and_window_config_match_graphics_settings() {
    let retail_fit = compute_window_viewport(
        UVec2::new(960, 672),
        AspectMode::Retail4x3,
        ScalingMode::Fit,
    )
    .unwrap();
    assert_eq!(retail_fit.physical_size, UVec2::new(896, 672));
    assert_eq!(retail_fit.physical_position, UVec2::new(32, 0));

    let retail_sub = compute_window_viewport(
        UVec2::new(290, 224),
        AspectMode::Retail4x3,
        ScalingMode::Integer,
    )
    .unwrap();
    assert_eq!(retail_sub.physical_size, UVec2::new(290, 218));
    assert_eq!(retail_sub.physical_position, UVec2::new(0, 3));

    let widescreen = compute_window_viewport(
        UVec2::new(1280, 720),
        AspectMode::WidescreenField,
        ScalingMode::Fit,
    )
    .unwrap();
    assert_eq!(widescreen.physical_size, UVec2::new(1029, 720));

    let stretch = compute_window_viewport(
        UVec2::new(1234, 777),
        AspectMode::Stretch,
        ScalingMode::Integer,
    )
    .unwrap();
    assert_eq!(stretch.physical_position, UVec2::ZERO);
    assert_eq!(stretch.physical_size, UVec2::new(1234, 777));

    let mut gfx = GraphicsSettings {
        window_scale: 2,
        window_mode: WindowMode::BorderlessFullscreen,
        monitor_index: Some(1),
        frame_pacing: psiv_data::FramePacing::Uncapped,
        ..GraphicsSettings::default()
    };
    let fs_win = primary_window_from_settings("Title".to_owned(), &gfx, None);
    assert_eq!(
        fs_win.mode,
        BevyWindowMode::BorderlessFullscreen(MonitorSelection::Index(1))
    );
    assert_eq!(fs_win.present_mode, PresentMode::AutoNoVsync);
    assert_eq!(fs_win.resolution.physical_width(), 640);

    gfx.window_mode = WindowMode::Windowed;
    let scaled_win = primary_window_from_settings("Title".to_owned(), &gfx, Some(4));
    assert_eq!(scaled_win.mode, BevyWindowMode::Windowed);
    assert_eq!(
        scaled_win.position,
        WindowPosition::Centered(MonitorSelection::Index(1))
    );
    assert_eq!(scaled_win.resolution.physical_width(), 1280);
}

#[test]
fn window_step_control_respects_title_turbo_and_max_steps_cap() {
    let gp = GameplaySettings {
        turbo_multiplier: 3,
        always_turbo: false,
        pause_on_unfocus: true,
        ..GameplaySettings::default()
    };
    let unbounded = WindowStepControl::from_settings(&gp, None);
    assert_eq!(unbounded.steps_for_tick(true, true, 0), 1);
    assert_eq!(unbounded.steps_for_tick(false, false, 0), 1);
    assert_eq!(unbounded.steps_for_tick(false, true, 0), 3);

    let bounded = WindowStepControl::from_settings(&gp, NonZeroU64::new(5));
    assert_eq!(bounded.steps_for_tick(false, true, 0), 3);
    assert_eq!(bounded.steps_for_tick(false, true, 3), 2);
    assert_eq!(bounded.steps_for_tick(false, true, 5), 0);
}
