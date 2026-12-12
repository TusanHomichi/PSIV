use super::*;

use kit_pack::PackId;
use kit_pack::resolver::ModEntry;
use kit_settings::{
    Damage, KnownPack, LockReason, MigrationContext, Notice, SaveOutcome, Store, emit_load_notice,
};
use std::fs;
use std::path::{Path, PathBuf};

/// `settings.json` in a fresh directory the guard removes.
fn settings_path(name: &str) -> (psiv_testkit::TempDir, PathBuf) {
    let dir = psiv_testkit::scratch_dir(name);
    let path = dir.join(SETTINGS_FILE);
    (dir, path)
}

fn open(path: &Path) -> Store<PlayerSettings> {
    Store::open(path, &MigrationContext::default())
}

fn entry(id: &str, enabled: bool) -> ModEntry {
    ModEntry {
        id: PackId::new(id).unwrap(),
        enabled,
    }
}

#[test]
fn a_missing_file_loads_defaults_and_a_saved_file_round_trips() {
    let (_dir, path) = settings_path("settings-round-trip");
    let mut store = open(&path);
    assert!(matches!(store, Store::Writable(_)));
    assert_eq!(*store.settings(), PsivSettings::default());
    assert_eq!(store.load_notice(), None);

    store.edit(|s| {
        s.game.audio.muted = true;
        s.game.graphics.ui_scale_pct = 125;
        s.mods.entries.push(entry("demo-mod", false));
    });
    assert!(matches!(store.save_if_dirty(), SaveOutcome::Saved));
    let written: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(written["format_version"], 3);

    let reopened = open(&path);
    assert_eq!(reopened.settings(), store.settings());
    assert_eq!(reopened.load_notice(), None);
}

#[test]
fn a_version_1_file_migrates_its_options_and_mod_choices() {
    let (_dir, path) = settings_path("settings-v1");
    fs::write(
        &path,
        r#"{
            "format_version": 1,
            "graphics": { "shader": "crt_classic" },
            "gameplay": { "battle_rng_mode": "fair" },
            "mods": {
                "enabled": ["alpha", " alpha "],
                "disabled": ["beta"],
                "load_order": ["beta"]
            }
        }"#,
    )
    .unwrap();
    let known = |id: &str, kind: kit_pack::PackKind, enabled_by_default: bool| KnownPack {
        id: PackId::new(id).unwrap(),
        kind,
        path: PathBuf::from(id),
        enabled_by_default,
    };
    let cx = MigrationContext {
        packs: vec![
            known("psiv", kit_pack::PackKind::Base, true),
            known("gamma", kit_pack::PackKind::Overlay, true),
            known("conversion", kit_pack::PackKind::TotalConversion, false),
        ],
    };
    let mut store = Store::<PlayerSettings>::open(&path, &cx);
    let game = &store.settings().game;
    assert_eq!(game.graphics.shader, ShaderPreset::CrtClassic);
    assert_eq!(game.graphics.aspect_mode, AspectMode::Retail4x3);
    assert_eq!(game.gameplay.battle_rng_mode, BattleRngMode::Fair);
    assert!(game.input.bindings.contains_key("ui_accept"));
    assert!(game.input.bindings.contains_key("psiv_options"));
    // Options version 2 added decode to their defaults.
    assert_eq!(game.graphics.pillarbox_style, PillarboxStyle::Black);
    assert_eq!(game.graphics.monitor_index, None);
    assert_eq!(game.graphics.ui_scale_pct, 100);
    assert!(game.audio.ui_sfx_enabled);
    assert!(game.gameplay.show_turbo_badge);
    assert_eq!(game.gameplay.text_speed, TextSpeed::Retail);
    assert_eq!(game.input.layout_preset, ControlLayoutPreset::Modern);
    // `load_order` first, then every other id by id; `disabled` wins. Root
    // packs (the base, a total conversion) are never entries: the resolver
    // offers a total conversion switched off.
    assert_eq!(
        store.settings().mods.entries,
        vec![
            entry("beta", false),
            entry("alpha", true),
            entry("gamma", true),
        ]
    );
    assert_eq!(store.settings().mods.root, None);
    let mut told = Vec::new();
    assert!(emit_load_notice(&store, &mut |n| told.push(n.to_owned())));
    assert!(told[0].contains("upgraded from version 1 to 3"), "{told:?}");

    assert!(matches!(store.save_if_dirty(), SaveOutcome::Clean));
    store.edit(|_| {});
    assert!(matches!(store.save_if_dirty(), SaveOutcome::Saved));
    assert!(path.with_file_name("settings.json.v1.bak").is_file());
    let reopened = open(&path);
    assert_eq!(reopened.settings(), store.settings());
}

#[test]
fn legacy_mod_ids_unusable_by_the_kit_leave_options_and_valid_choices_intact() {
    for version in [1, 2] {
        let (_dir, path) = settings_path("settings-legacy-mod-id");
        let old = serde_json::json!({
            "format_version": version,
            "audio": {"muted": true},
            "mods": {
                "enabled": ["_wip", "Not An Id", "alpha"],
                "disabled": ["-hard", "Bad", "beta"],
                "load_order": ["-hard", "beta", "bad/path", "_wip", "alpha"]
            }
        })
        .to_string();
        fs::write(&path, &old).unwrap();
        let mut store = open(&path);
        assert!(store.settings().game.audio.muted);
        assert_eq!(
            store.settings().mods.entries,
            [entry("beta", false), entry("alpha", true)]
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), old);
        store.edit(|s| s.game.graphics.ui_scale_pct = 125);
        assert!(matches!(store.save_if_dirty(), SaveOutcome::Saved));
        let backup = path.with_file_name(format!("settings.json.v{version}.bak"));
        assert_eq!(fs::read_to_string(backup).unwrap(), old);
        assert_eq!(open(&path).settings(), store.settings());
    }
}

#[test]
fn a_version_2_file_without_a_mods_block_migrates() {
    let (_dir, path) = settings_path("settings-v2");
    fs::write(
        &path,
        r#"{ "format_version": 2, "graphics": { "ui_scale_pct": 125, "monitor_index": 0 } }"#,
    )
    .unwrap();
    let store = open(&path);
    assert_eq!(store.settings().game.graphics.ui_scale_pct, 125);
    assert_eq!(store.settings().game.graphics.monitor_index, Some(0));
    assert!(store.settings().mods.entries.is_empty());
}

#[test]
fn a_file_older_than_every_migration_loads_defaults_and_is_never_written() {
    let (_dir, path) = settings_path("settings-too-old");
    let text = r#"{ "format_version": 0 }"#;
    fs::write(&path, text).unwrap();
    let mut store = open(&path);
    let Store::Locked(inner) = &store else {
        panic!("{store:?}");
    };
    assert!(
        matches!(
            inner.reason(),
            LockReason::TooOld {
                found: 0,
                oldest: 1
            }
        ),
        "{:?}",
        inner.reason()
    );
    assert_eq!(*store.settings(), PsivSettings::default());
    store.edit(|s| s.game.audio.muted = true);
    assert!(matches!(store.save_if_dirty(), SaveOutcome::Locked(_)));
    assert_eq!(fs::read_to_string(&path).unwrap(), text);
}

#[test]
fn a_file_from_a_newer_build_is_read_but_never_written() {
    let (_dir, path) = settings_path("settings-newer");
    let text = r#"{ "format_version": 4, "mods": { "entries": [] }, "game": {} }"#;
    fs::write(&path, text).unwrap();
    let mut store = open(&path);
    assert!(matches!(store, Store::Locked(_)), "{store:?}");
    store.edit(|s| s.game.audio.muted = true);
    assert!(matches!(store.save_if_dirty(), SaveOutcome::Locked(_)));
    assert!(store.status_note().is_some());
    assert_eq!(fs::read_to_string(&path).unwrap(), text);
}

#[test]
fn a_damaged_file_is_kept_aside_and_defaults_load() {
    let damaged = [
        ("not-json", "{ not json"),
        (
            "unknown-root",
            r#"{ "format_version": 2, "unknown_root": true }"#,
        ),
        (
            "percent",
            r#"{ "format_version": 2, "audio": { "master_pct": 120 } }"#,
        ),
        (
            "ui-scale",
            r#"{ "format_version": 2, "graphics": { "ui_scale_pct": 110 } }"#,
        ),
        (
            "monitor",
            r#"{ "format_version": 2, "graphics": { "monitor_index": 16 } }"#,
        ),
        (
            "action",
            r#"{ "format_version": 2, "input": { "bindings": { "fly": {} } } }"#,
        ),
        (
            "both",
            r#"{ "format_version": 1, "mods": { "enabled": ["a"], "disabled": ["a"] } }"#,
        ),
        (
            "bad-id",
            r#"{ "format_version": 3, "mods": { "entries": [{"id":"Not An Id","enabled":true}] }, "game": {} }"#,
        ),
        (
            "unified-range",
            r#"{ "format_version": 3, "mods": { "entries": [] }, "game": { "audio": { "fm_pct": 101 } } }"#,
        ),
    ];
    for (name, text) in damaged {
        let (_dir, path) = settings_path(&format!("settings-damaged-{name}"));
        fs::write(&path, text).unwrap();
        let mut store = open(&path);
        assert!(matches!(store, Store::Writable(_)), "{name}");
        assert_eq!(*store.settings(), PsivSettings::default(), "{name}");
        let Store::Writable(inner) = &store else {
            unreachable!()
        };
        let Some(Notice::Damaged { kept_as, damage }) = inner.notices().first() else {
            panic!("{name}: {:?}", inner.notices());
        };
        assert_eq!(fs::read_to_string(kept_as).unwrap(), text, "{name}");
        if name == "ui-scale" {
            let Damage::Migration(kit_settings::MigrationError::Invalid { pointer, .. }) = damage
            else {
                panic!("{name}: {damage:?}");
            };
            assert_eq!(pointer.to_string(), "/graphics/ui_scale_pct");
        }
        store.edit(|s| s.game.audio.muted = true);
        assert!(
            matches!(store.save_if_dirty(), SaveOutcome::Saved),
            "{name}"
        );
        assert!(open(&path).settings().game.audio.muted, "{name}");
    }
}

#[test]
fn v2_sanitization_snaps_ui_scale_and_clamps_monitor() {
    for (raw, snapped) in [
        (90, 100),
        (112, 100),
        (113, 125),
        (120, 125),
        (137, 125),
        (138, 150),
        (200, 150),
    ] {
        let mut s = PlayerSettings::default();
        s.graphics.ui_scale_pct = raw;
        assert_eq!(s.sanitized().graphics.ui_scale_pct, snapped, "raw={raw}");
    }
    let mut s = PlayerSettings::default();
    s.graphics.monitor_index = Some(99);
    assert_eq!(s.sanitized().graphics.monitor_index, Some(15));
}

#[test]
fn enum_cycling_covers_every_variant() {
    fn assert_cycle<T: Copy + Eq + std::fmt::Debug>(
        all: &[T],
        label: fn(T) -> &'static str,
        next: fn(T) -> T,
        prev: fn(T) -> T,
    ) {
        for &item in all {
            assert!(!label(item).is_empty());
        }
        let start = all[0];
        let mut cur = start;
        for _ in 0..all.len() {
            cur = next(cur);
        }
        assert_eq!(cur, start);
        for _ in 0..all.len() {
            cur = prev(cur);
        }
        assert_eq!(cur, start);
    }

    assert_cycle(
        AspectMode::ALL,
        AspectMode::label,
        AspectMode::next,
        AspectMode::prev,
    );
    assert_cycle(
        ShaderPreset::ALL,
        ShaderPreset::label,
        ShaderPreset::next,
        ShaderPreset::prev,
    );
    assert_cycle(
        PillarboxStyle::ALL,
        PillarboxStyle::label,
        PillarboxStyle::next,
        PillarboxStyle::prev,
    );
    assert_cycle(
        ControlLayoutPreset::ALL,
        ControlLayoutPreset::label,
        ControlLayoutPreset::next,
        ControlLayoutPreset::prev,
    );
    assert_cycle(
        SettingsPreset::ALL,
        SettingsPreset::label,
        SettingsPreset::next,
        SettingsPreset::prev,
    );
    assert_cycle(
        TextSpeed::ALL,
        TextSpeed::label,
        TextSpeed::next,
        TextSpeed::prev,
    );
}

#[test]
fn settings_presets_and_control_layouts_work_without_clobbering_user_prefs() {
    let purist = PlayerSettings::from_preset(SettingsPreset::RetailPurist);
    let crisp = PlayerSettings::from_preset(SettingsPreset::ModernCrisp);
    assert!(purist.matches_preset(SettingsPreset::RetailPurist));
    assert!(!purist.matches_preset(SettingsPreset::ModernCrisp));
    assert!(crisp.matches_preset(SettingsPreset::ModernCrisp));
    assert!(!crisp.matches_preset(SettingsPreset::RetailPurist));

    let mut custom = PlayerSettings::default();
    custom.graphics.window_scale = 6;
    custom.graphics.reduce_flashes = true;
    custom.audio.master_pct = 75;
    custom.audio.muted = true;
    custom.gameplay.always_turbo = true;
    custom
        .input
        .apply_layout_preset(ControlLayoutPreset::GenesisAbc);

    let expected_input = custom.input.clone();
    custom.apply_preset(SettingsPreset::ModernCrisp);
    assert!(custom.matches_preset(SettingsPreset::ModernCrisp));
    assert_eq!(custom.graphics.window_scale, 6);
    assert!(custom.graphics.reduce_flashes);
    assert_eq!(custom.audio.master_pct, 75);
    assert!(custom.audio.muted);
    assert!(custom.gameplay.always_turbo);
    assert_eq!(custom.input, expected_input);

    let genesis = action_bindings_for_preset(ControlLayoutPreset::GenesisAbc);
    assert_eq!(genesis.len(), KNOWN_INPUT_ACTIONS.len());
    assert_eq!(genesis["psiv_camp"].keys, vec!["Z"]);
    assert_eq!(genesis["ui_cancel"].keys, vec!["X", "Escape"]);
    assert_eq!(genesis["ui_accept"].keys, vec!["C", "Enter", "Space"]);
    assert_eq!(genesis["psiv_camp"].joy_buttons, vec![2]);
    assert_eq!(genesis["ui_cancel"].joy_buttons, vec![0]);
    assert_eq!(genesis["ui_accept"].joy_buttons, vec![1]);
}

#[test]
fn action_binding_slots_manage_primary_and_secondary_edges() {
    let mut b = ActionBinding::default();
    b.set_key_in_slot(BindingSlot::Secondary, "K".to_owned());
    assert_eq!(b.key_in_slot(BindingSlot::Primary), Some("K"));
    assert_eq!(b.key_in_slot(BindingSlot::Secondary), None);

    b.set_key_in_slot(BindingSlot::Secondary, "k".to_owned());
    assert_eq!(b.keys, vec!["k"]);

    b.set_key_in_slot(BindingSlot::Secondary, "L".to_owned());
    assert_eq!(b.keys, vec!["k", "L"]);

    b.set_key_in_slot(BindingSlot::Primary, "l".to_owned());
    assert_eq!(b.keys, vec!["l", "k"]);

    b.set_key_in_slot(BindingSlot::Primary, "M".to_owned());
    assert_eq!(b.keys, vec!["M", "k"]);

    b.clear_key_slot(BindingSlot::Secondary);
    assert_eq!(b.keys, vec!["M"]);
    b.set_key_in_slot(BindingSlot::Secondary, "N".to_owned());
    b.clear_key_slot(BindingSlot::Primary);
    assert_eq!(b.keys, vec!["N"]);

    b.set_joy_button_in_slot(BindingSlot::Primary, 1);
    b.set_joy_button_in_slot(BindingSlot::Secondary, 2);
    assert_eq!(b.joy_button_in_slot(BindingSlot::Primary), Some(1));
    assert_eq!(b.joy_button_in_slot(BindingSlot::Secondary), Some(2));
    b.set_joy_button_in_slot(BindingSlot::Primary, 2);
    assert_eq!(b.joy_buttons, vec![2, 1]);
    b.clear_joy_button_slot(BindingSlot::Primary);
    assert_eq!(b.joy_buttons, vec![1]);

    b.set_joy_axis_in_slot(BindingSlot::Primary, 0, false);
    b.set_joy_axis_in_slot(BindingSlot::Secondary, 0, true);
    assert_eq!(
        b.joy_axis_in_slot(BindingSlot::Primary),
        Some(&JoyAxisBinding {
            axis: 0,
            positive: false
        })
    );
    assert_eq!(
        b.joy_axis_in_slot(BindingSlot::Secondary),
        Some(&JoyAxisBinding {
            axis: 0,
            positive: true
        })
    );
    b.set_joy_axis_in_slot(BindingSlot::Secondary, 0, false);
    assert_eq!(b.joy_axes.len(), 2);
    b.clear_joy_axis_slot(BindingSlot::Secondary);
    assert_eq!(b.joy_axes.len(), 1);
}
