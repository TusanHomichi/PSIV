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
}

#[test]
fn invalid_ranges_and_unknown_fields_are_rejected() {
    let bad_field = r#"{ "format_version": 1, "unknown_root": true }"#;
    assert!(PlayerSettings::from_json(bad_field).is_err());

    let bad_pct = r#"{ "format_version": 1, "audio": { "master_pct": 120 } }"#;
    assert!(matches!(
        PlayerSettings::from_json(bad_pct),
        Err(SettingsError::OutOfRange {
            field: "audio.master_pct",
            ..
        })
    ));

    let bad_action = r#"{ "format_version": 1, "input": { "bindings": { "fly": {} } } }"#;
    assert!(matches!(
        PlayerSettings::from_json(bad_action),
        Err(SettingsError::UnknownInputAction { .. })
    ));
}

#[test]
fn enum_cycling_covers_every_variant() {
    for &mode in AspectMode::ALL {
        assert!(!mode.label().is_empty());
    }
    let start = ShaderPreset::CrispRaw;
    let mut cur = start;
    for _ in 0..ShaderPreset::ALL.len() {
        cur = cur.next();
    }
    assert_eq!(cur, start);
    for _ in 0..ShaderPreset::ALL.len() {
        cur = cur.prev();
    }
    assert_eq!(cur, start);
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
