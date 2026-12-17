use super::*;

use std::fs;

use psiv_data::AudioSettings;
use psiv_data::mods::{MOD_PROFILE_FILE, ModProfile};
use psiv_runtime::Button;
use serde_json::json;

use crate::controls::default_sandbox_pack;
use crate::windowed::mods::PreparedWindowMods;

fn unique_temp(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "psiv-bevy-windowed-mods-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock")
            .as_nanos()
    ))
}

fn write_overlay(dir: &Path, id: &str, extra: &serde_json::Value) {
    let mut manifest = json!({
        "schema_version": 1,
        "id": id,
        "name": id,
        "version": "1.0.0",
        "kind": "overlay"
    });
    if let (Some(out), Some(more)) = (manifest.as_object_mut(), extra.as_object()) {
        out.extend(more.clone());
    }
    fs::create_dir_all(dir).unwrap();
    fs::write(
        dir.join("mod.json"),
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();
}

fn copy_dir_recursive(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    for entry in fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        let target = dst.join(entry.file_name());
        if path.is_dir() {
            copy_dir_recursive(&path, &target);
        } else {
            fs::copy(&path, &target).unwrap();
        }
    }
}

fn minimal_wav() -> Vec<u8> {
    let samples: [i16; 2] = [-1000, 1000];
    let data_len = 4_u32;
    let mut wav = Vec::with_capacity(48);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_len).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16_u32.to_le_bytes());
    wav.extend_from_slice(&1_u16.to_le_bytes());
    wav.extend_from_slice(&1_u16.to_le_bytes());
    wav.extend_from_slice(&22_050_u32.to_le_bytes());
    wav.extend_from_slice(&(22_050_u32 * 2).to_le_bytes());
    wav.extend_from_slice(&2_u16.to_le_bytes());
    wav.extend_from_slice(&16_u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    for sample in samples {
        wav.extend_from_slice(&sample.to_le_bytes());
    }
    wav
}

#[test]
fn data_and_scene_mods_isolate_saves_seed_profile_and_preserve_inputs() {
    let root = unique_temp("data-profile");
    fs::create_dir_all(&root).unwrap();
    let pack = default_sandbox_pack();
    let mods_dir = root.join("mods");

    let alpha = mods_dir.join("alpha");
    write_overlay(&alpha, "alpha", &json!({}));
    fs::create_dir_all(alpha.join("patches/battle")).unwrap();
    fs::write(
        alpha.join("patches/battle/enemies.json"),
        serde_json::to_vec(&json!({"enemies": {"10": {"hp": 88}}})).unwrap(),
    )
    .unwrap();
    fs::create_dir_all(alpha.join("scenes")).unwrap();
    fs::write(
        alpha.join("scenes/0001_hello.script"),
        b"scene 0x0001\nname \"alpha_scene\"\nend\n",
    )
    .unwrap();

    let beta = mods_dir.join("beta");
    write_overlay(&beta, "beta", &json!({}));
    fs::create_dir_all(beta.join("patches")).unwrap();
    fs::write(
        beta.join("patches/game_start.json"),
        serde_json::to_vec(&json!({"new_game_init": {"money": 999}})).unwrap(),
    )
    .unwrap();

    let settings_path = root.join("settings.json");
    let settings_bytes = serde_json::to_vec_pretty(&json!({
        "format_version": 3,
        "mods": {
            "root": null,
            "entries": [
                { "id": "beta", "enabled": true },
                { "id": "alpha", "enabled": true }
            ]
        },
        "game": {}
    }))
    .unwrap();
    fs::write(&settings_path, &settings_bytes).unwrap();

    let seed_path = root.join("seed.sram");
    let seed_bytes = vec![0x5A_u8; 64];
    fs::write(&seed_path, &seed_bytes).unwrap();

    let scratch = root.join("scratch");
    let prepared =
        PreparedWindowMods::prepare(&pack, &WindowMods::Folder(mods_dir.clone()), &scratch)
            .unwrap();
    let loaded_settings = settings::SettingsState::open_for_window(
        Some(&settings_path),
        prepared.migration_scan(),
        prepared.settings_mod_policy(),
    )
    .unwrap();
    let resolved = prepared.resolve(&pack, loaded_settings.mods()).unwrap();
    assert_eq!(resolved.active_mod_ids, vec!["beta", "alpha"]);

    let paths = IsolatedPaths::create_seeded_for_overlay(
        &pack,
        &scratch,
        Some(&seed_path),
        &resolved.overlay,
    )
    .unwrap();
    let expected_mods_root = fs::canonicalize(&scratch).unwrap().join("saves/mods");
    assert!(
        paths.save_dir().starts_with(&expected_mods_root),
        "save_dir={}",
        paths.save_dir().display()
    );
    assert!(!scratch.join("saves/slot_1.sram").exists());
    assert_eq!(
        fs::read(paths.save_dir().join("slot_1.sram")).unwrap(),
        seed_bytes
    );
    let profile = ModProfile::read_from_dir(paths.save_dir())
        .unwrap()
        .expect("mod_profile.json must be written");
    let recorded_ids: Vec<&str> = profile.mods.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(recorded_ids, vec!["sandbox", "beta", "alpha"]);
    assert!(paths.save_dir().join(MOD_PROFILE_FILE).is_file());

    let boot = WindowStart::Sandbox {
        pack_dir: pack.clone(),
        field: false,
    }
    .boot_config(&paths, Some(&seed_path));
    let resource =
        PsivSessionResource::load_overlay(&boot, &paths, resolved.overlay, resolved.validated)
            .unwrap();
    assert_eq!(
        resource
            .session()
            .runtime()
            .data()
            .new_game()
            .unwrap()
            .money,
        999
    );
    assert!(resource.pack().mod_scenes().contains_key(&0x0001));

    paths.verify_all_untouched().unwrap();
    assert!(!loaded_settings.is_dirty());
    assert_eq!(fs::read(&settings_path).unwrap(), settings_bytes);
    for pin in resolved.pinned_dirs {
        pin.verify_untouched().unwrap();
    }
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn art_only_overlay_on_base_root_keeps_vanilla_saves_and_installs_audio() {
    let root = unique_temp("art-only-base");
    let base_copy = root.join("base-pack");
    copy_dir_recursive(&default_sandbox_pack(), &base_copy);
    fs::write(
        base_copy.join("mod.json"),
        serde_json::to_vec_pretty(&json!({
            "schema_version": 1,
            "id": "sandbox-base",
            "name": "Sandbox Base",
            "version": "1.0.0",
            "kind": "base"
        }))
        .unwrap(),
    )
    .unwrap();

    let audio_mod = root.join("audio-mod");
    write_overlay(&audio_mod, "audio-mod", &json!({}));
    fs::create_dir_all(audio_mod.join("assets/audio/bgm")).unwrap();
    fs::write(audio_mod.join("assets/audio/bgm/0x81.wav"), minimal_wav()).unwrap();

    let seed_path = root.join("seed.sram");
    let seed_bytes = vec![0x33_u8; 32];
    fs::write(&seed_path, &seed_bytes).unwrap();

    let scratch = root.join("scratch");
    let prepared = PreparedWindowMods::prepare(
        &base_copy,
        &WindowMods::Paths(vec![audio_mod.clone()]),
        &scratch,
    )
    .unwrap();
    let resolved = prepared
        .resolve(&base_copy, &psiv_data::ModSettings::default())
        .unwrap();
    assert_eq!(resolved.active_mod_ids, vec!["audio-mod"]);

    let paths = IsolatedPaths::create_seeded_for_overlay(
        &base_copy,
        &scratch,
        Some(&seed_path),
        &resolved.overlay,
    )
    .unwrap();
    let expected_vanilla = fs::canonicalize(&scratch).unwrap().join("saves");
    assert_eq!(paths.save_dir(), expected_vanilla);
    assert!(!paths.save_dir().join("mods").exists());
    assert!(!paths.save_dir().join(MOD_PROFILE_FILE).exists());
    assert_eq!(
        fs::read(paths.save_dir().join("slot_1.sram")).unwrap(),
        seed_bytes
    );

    let boot = BootConfig {
        pack_dir: base_copy.clone(),
        scratch_dir: scratch.clone(),
        start_at_title: false,
        enable_battles: true,
        mount_battle_stage: true,
        attach_save_store: true,
        seed_slot_0: Some(seed_path),
        display_path: DisplayPath::LivePlanes,
    };
    let resource =
        PsivSessionResource::load_overlay(&boot, &paths, resolved.overlay, resolved.validated)
            .unwrap();
    assert!(resource.pack().is_file("audio/bgm/0x81.wav"));

    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default()))
        .insert_resource(resource);
    crate::audio::install(&mut app, AudioSettings::default()).unwrap();

    paths.verify_all_untouched().unwrap();
    for pin in resolved.pinned_dirs {
        pin.verify_untouched().unwrap();
    }
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn entry_override_from_mod_manifest_and_v2_migration_work_read_only() {
    let root = unique_temp("entry-v2");
    fs::create_dir_all(&root).unwrap();
    let pack = default_sandbox_pack();
    let mods_dir = root.join("mods");

    let one = mods_dir.join("one");
    write_overlay(&one, "one", &json!({"game": {"psiv": {"entry_map": 17}}}));
    let two = mods_dir.join("two");
    write_overlay(&two, "two", &json!({}));
    fs::create_dir_all(two.join("patches/battle")).unwrap();
    fs::write(
        two.join("patches/battle/enemies.json"),
        serde_json::to_vec(&json!({"enemies": {"11": {"hp": 111}}})).unwrap(),
    )
    .unwrap();

    // v2 settings migrates in memory using MigrationScan::context(), enabling `one` and disabling `two`.
    let v2_path = root.join("v2.json");
    let v2_bytes = br#"{"mods": {"enabled": ["one"], "disabled": ["two"]}}"#;
    fs::write(&v2_path, v2_bytes).unwrap();

    let scratch = root.join("scratch");
    let prepared =
        PreparedWindowMods::prepare(&pack, &WindowMods::Folder(mods_dir), &scratch).unwrap();
    let loaded = settings::SettingsState::open_for_window(
        Some(&v2_path),
        prepared.migration_scan(),
        prepared.settings_mod_policy(),
    )
    .unwrap();
    let resolved = prepared.resolve(&pack, loaded.mods()).unwrap();
    assert_eq!(resolved.active_mod_ids, vec!["one"]);
    assert_eq!(
        fs::read(&v2_path).unwrap(),
        v2_bytes,
        "v2 migration must remain read-only"
    );
    assert_eq!(
        resolved
            .validated
            .as_ref()
            .unwrap()
            .battle_files
            .as_ref()
            .unwrap()
            .enemies
            .enemies
            .iter()
            .find(|e| e.id == 11)
            .unwrap()
            .hp,
        32,
        "disabled mod two must stay unapplied"
    );
    assert_eq!(resolved.overlay.entry_override(), Some((0x011, 0)));

    let paths =
        IsolatedPaths::create_seeded_for_overlay(&pack, &scratch, None, &resolved.overlay).unwrap();
    let boot = WindowStart::Sandbox {
        pack_dir: pack,
        field: false,
    }
    .boot_config(&paths, None);
    let mut resource =
        PsivSessionResource::load_overlay(&boot, &paths, resolved.overlay, resolved.validated)
            .unwrap();
    // Advance Title -> Reveal -> PressStart -> Menu -> START via discrete Speak edges.
    for pad in [
        psiv_runtime::Pad::new(Button::Speak),
        psiv_runtime::Pad::NEUTRAL,
        psiv_runtime::Pad::new(Button::Speak),
        psiv_runtime::Pad::NEUTRAL,
        psiv_runtime::Pad::new(Button::Speak),
        psiv_runtime::Pad::NEUTRAL,
        psiv_runtime::Pad::new(Button::Speak),
    ] {
        resource.step_with_pad(pad);
    }
    assert!(resource.session().title().is_none());
    assert_eq!(resource.session().runtime().state().map().0, 0x011);

    assert!(!loaded.is_dirty());
    assert_eq!(fs::read(&v2_path).unwrap(), v2_bytes);
    for pin in resolved.pinned_dirs {
        pin.verify_untouched().unwrap();
    }
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn explicit_mod_paths_accept_mod_free_v2_settings_and_reject_v2_enabled_mods() {
    let root = unique_temp("v2-explicit-paths");
    fs::create_dir_all(&root).unwrap();
    let pack = default_sandbox_pack();
    let alpha = root.join("alpha");
    write_overlay(&alpha, "alpha", &json!({}));

    let v2_mod_free = root.join("v2-free.json");
    let v2_free_bytes = br#"{"format_version": 2, "graphics": {"window_scale": 2}}"#;
    fs::write(&v2_mod_free, v2_free_bytes).unwrap();

    let scratch = root.join("scratch");
    let prepared =
        PreparedWindowMods::prepare(&pack, &WindowMods::Paths(vec![alpha.clone()]), &scratch)
            .unwrap();
    let loaded = settings::SettingsState::open_for_window(
        Some(&v2_mod_free),
        prepared.migration_scan(),
        prepared.settings_mod_policy(),
    )
    .expect("mod-free v2 settings must compose cleanly with explicit --mod");
    assert_eq!(loaded.settings().graphics.window_scale, 2);
    assert_eq!(fs::read(&v2_mod_free).unwrap(), v2_free_bytes);

    let resolved = prepared.resolve(&pack, loaded.mods()).unwrap();
    assert_eq!(resolved.active_mod_ids, vec!["alpha"]);
    for pin in resolved.pinned_dirs {
        pin.verify_untouched().unwrap();
    }

    for (name, body) in [
        (
            "v2-enabled.json",
            br#"{"format_version": 2, "mods": {"enabled": ["alpha"]}}"#.as_slice(),
        ),
        (
            "v2-load-order.json",
            br#"{"format_version": 2, "mods": {"load_order": ["alpha"]}}"#.as_slice(),
        ),
    ] {
        let conflict_path = root.join(name);
        fs::write(&conflict_path, body).unwrap();
        let conflict_prepared =
            PreparedWindowMods::prepare(&pack, &WindowMods::Paths(vec![alpha.clone()]), &scratch)
                .unwrap();
        let err = settings::SettingsState::open_for_window(
            Some(&conflict_path),
            conflict_prepared.migration_scan(),
            conflict_prepared.settings_mod_policy(),
        )
        .unwrap_err();
        assert!(
            err.contains("conflicts with explicit --mod paths"),
            "{name}: {err}"
        );
    }

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn total_conversion_replaces_root_and_revalidates_base_pack_header() {
    let root = unique_temp("total-conversion");
    fs::create_dir_all(&root).unwrap();
    let pack = default_sandbox_pack();
    let mods_dir = root.join("mods");
    let tc_dir = mods_dir.join("conv");
    copy_dir_recursive(&pack, &tc_dir);

    // Turn the sandbox copy into a total conversion with its own manifest generator and starting money.
    fs::write(
        tc_dir.join("mod.json"),
        serde_json::to_vec_pretty(&json!({
            "schema_version": 1,
            "id": "conv",
            "name": "Sandbox TC",
            "version": "1.0.0",
            "kind": "total_conversion"
        }))
        .unwrap(),
    )
    .unwrap();
    let mut tc_manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(tc_dir.join("manifest.json")).unwrap()).unwrap();
    tc_manifest["generator"] = json!("custom.tc");
    fs::write(
        tc_dir.join("manifest.json"),
        serde_json::to_vec_pretty(&tc_manifest).unwrap(),
    )
    .unwrap();
    let mut game_start: serde_json::Value =
        serde_json::from_slice(&fs::read(tc_dir.join("game_start.json")).unwrap()).unwrap();
    game_start["new_game_init"]["money"] = json!(777);
    fs::write(
        tc_dir.join("game_start.json"),
        serde_json::to_vec_pretty(&game_start).unwrap(),
    )
    .unwrap();

    let settings_path = root.join("settings.json");
    let settings_bytes = serde_json::to_vec_pretty(&json!({
        "format_version": 3,
        "mods": {
            "root": null,
            "entries": [{ "id": "conv", "enabled": true }]
        },
        "game": {}
    }))
    .unwrap();
    fs::write(&settings_path, &settings_bytes).unwrap();

    let scratch = root.join("scratch");
    let prepared =
        PreparedWindowMods::prepare(&pack, &WindowMods::Folder(mods_dir), &scratch).unwrap();
    let loaded = settings::SettingsState::open_for_window(
        Some(&settings_path),
        prepared.migration_scan(),
        prepared.settings_mod_policy(),
    )
    .unwrap();
    let resolved = prepared.resolve(&pack, loaded.mods()).unwrap();
    assert_eq!(resolved.active_mod_ids, vec!["conv"]);

    let paths =
        IsolatedPaths::create_seeded_for_overlay(&pack, &scratch, None, &resolved.overlay).unwrap();
    let start = WindowStart::Sandbox {
        pack_dir: pack.clone(),
        field: false,
    };
    let resource = PsivSessionResource::load_overlay(
        &start.boot_config(&paths, None),
        &paths,
        resolved.overlay,
        resolved.validated,
    )
    .unwrap();
    assert!(resource.pack().has_total_conversion());
    assert_eq!(
        resource
            .session()
            .runtime()
            .data()
            .manifest()
            .generator
            .as_deref(),
        Some("custom.tc")
    );
    assert_eq!(
        resource
            .session()
            .runtime()
            .data()
            .new_game()
            .unwrap()
            .money,
        777
    );
    start
        .validate_loaded_pack_header(&resource, &paths)
        .expect("base pack header check must still pass when a total conversion replaces the root");

    paths.verify_all_untouched().unwrap();
    assert!(!loaded.is_dirty());
    assert_eq!(fs::read(&settings_path).unwrap(), settings_bytes);
    for pin in resolved.pinned_dirs {
        pin.verify_untouched().unwrap();
    }
    fs::remove_dir_all(&root).unwrap();
}
