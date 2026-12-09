use super::*;

#[test]
fn default_settings_round_trip() {
    let settings = PlayerSettings::default();
    let json = settings.to_json_pretty().expect("serialize");
    let parsed = PlayerSettings::from_json(&json).expect("parse");
    assert_eq!(parsed, settings);
}

#[test]
fn partial_json_backfills_defaults() {
    let json = r#"{
        "format_version": 1,
        "graphics": { "shader": "crt_classic" },
        "gameplay": { "battle_rng_mode": "fair" }
    }"#;
    let parsed = PlayerSettings::from_json(json).expect("parse partial");
    assert_eq!(parsed.graphics.shader, ShaderPreset::CrtClassic);
    assert_eq!(parsed.graphics.aspect_mode, AspectMode::Retail4x3);
    assert_eq!(parsed.gameplay.battle_rng_mode, BattleRngMode::Fair);
    assert!(parsed.input.bindings.contains_key("ui_accept"));
    assert!(parsed.input.bindings.contains_key("psiv_options"));
    // v1 JSON upgrades to format_version 2 and backfills every v2 default cleanly.
    assert_eq!(parsed.format_version, SETTINGS_FORMAT_VERSION);
    assert_eq!(parsed.graphics.pillarbox_style, PillarboxStyle::Black);
    assert_eq!(parsed.graphics.monitor_index, None);
    assert!(!parsed.graphics.reduce_flashes);
    assert_eq!(parsed.graphics.ui_scale_pct, 100);
    assert!(!parsed.graphics.smooth_camera);
    assert!(parsed.audio.ui_sfx_enabled);
    assert!(!parsed.audio.mute_on_unfocus);
    assert!(!parsed.gameplay.pause_on_unfocus);
    assert!(parsed.gameplay.show_turbo_badge);
    assert!(!parsed.gameplay.show_fps_hud);
    assert_eq!(parsed.gameplay.text_speed, TextSpeed::Retail);
    assert!(!parsed.gameplay.show_save_slot_details);
    assert_eq!(parsed.input.layout_preset, ControlLayoutPreset::Modern);
}

#[test]
fn invalid_ranges_and_unknown_fields_are_rejected() {
    let bad_field = r#"{ "format_version": 2, "unknown_root": true }"#;
    assert!(PlayerSettings::from_json(bad_field).is_err());

    for bad_ver in [0, 3] {
        let json = format!(r#"{{ "format_version": {bad_ver} }}"#);
        assert!(matches!(
            PlayerSettings::from_json(&json),
            Err(SettingsError::UnsupportedFormatVersion { version, .. }) if version == bad_ver
        ));
    }

    let bad_pct = r#"{ "format_version": 2, "audio": { "master_pct": 120 } }"#;
    assert!(matches!(
        PlayerSettings::from_json(bad_pct),
        Err(SettingsError::OutOfRange {
            field: "audio.master_pct",
            ..
        })
    ));

    let bad_scale = r#"{ "format_version": 2, "graphics": { "ui_scale_pct": 110 } }"#;
    assert!(matches!(
        PlayerSettings::from_json(bad_scale),
        Err(SettingsError::OutOfRange {
            field: "graphics.ui_scale_pct",
            ..
        })
    ));

    let bad_monitor = r#"{ "format_version": 2, "graphics": { "monitor_index": 16 } }"#;
    assert!(matches!(
        PlayerSettings::from_json(bad_monitor),
        Err(SettingsError::OutOfRange {
            field: "graphics.monitor_index",
            ..
        })
    ));

    let ok_monitor_zero =
        PlayerSettings::from_json(r#"{ "format_version": 2, "graphics": { "monitor_index": 0 } }"#)
            .expect("monitor 0 valid");
    assert_eq!(ok_monitor_zero.graphics.monitor_index, Some(0));

    let bad_action = r#"{ "format_version": 2, "input": { "bindings": { "fly": {} } } }"#;
    assert!(matches!(
        PlayerSettings::from_json(bad_action),
        Err(SettingsError::UnknownInputAction { .. })
    ));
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
    custom.mods.enabled.push("demo-mod".to_owned());

    let expected_input = custom.input.clone();
    let expected_mods = custom.mods.clone();
    custom.apply_preset(SettingsPreset::ModernCrisp);
    assert!(custom.matches_preset(SettingsPreset::ModernCrisp));
    assert_eq!(custom.graphics.window_scale, 6);
    assert!(custom.graphics.reduce_flashes);
    assert_eq!(custom.audio.master_pct, 75);
    assert!(custom.audio.muted);
    assert!(custom.gameplay.always_turbo);
    assert_eq!(custom.input, expected_input);
    assert_eq!(custom.mods, expected_mods);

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

#[test]
fn save_and_load_round_trip() {
    let dir = psiv_testkit::scratch_dir("settings-round-trip");
    let path = dir.join(SETTINGS_FILE);
    let mut settings = PlayerSettings::default();
    settings.audio.muted = true;
    settings.mods.enabled.push("test-mod".to_owned());
    settings.save_to_path(&path).expect("save");
    let loaded = PlayerSettings::load_or_default(&path).expect("load");
    assert_eq!(loaded, settings);
    let _ = fs::remove_dir_all(&dir);
}
