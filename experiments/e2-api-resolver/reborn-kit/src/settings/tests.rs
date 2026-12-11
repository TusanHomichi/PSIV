//! Persistence invariants with a toy game: v1 (lenient, `version` key,
//! optional), v2 (strict), unified v3.

use super::*;
use crate::json::DecodeMode;
use std::fs;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Toy {
    #[serde(default)]
    volume: u8,
}

#[derive(Deserialize)]
struct ToyV1 {
    #[serde(default)]
    #[allow(dead_code, reason = "read only to accept the key")]
    version: u32,
    #[serde(default)]
    loud: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ToyV2 {
    #[allow(dead_code, reason = "read only to accept the key")]
    format_version: u32,
    volume: u8,
    #[serde(default)]
    enabled_mods: Vec<PackId>,
}

impl GameSettings for Toy {
    const LEGACY_VERSION_KEY: Option<&'static str> = Some("version");
    const MISSING_VERSION: Option<u32> = Some(1);

    fn migrations() -> Chain<Settings<Self>> {
        Chain::<ToyV1>::start(1, DecodeMode::Lenient)
            .then::<ToyV2>(DecodeMode::Strict, |v1, _| {
                Ok(ToyV2 {
                    format_version: 2,
                    volume: if v1.loud { 100 } else { 50 },
                    enabled_mods: Vec::new(),
                })
            })
            .then::<Settings<Self>>(DecodeMode::Strict, |v2, _| {
                let entries = v2
                    .enabled_mods
                    .into_iter()
                    .map(|id| ModEntry { id, enabled: true })
                    .collect();
                Ok(Settings::new(
                    ModSettings {
                        root: None,
                        entries,
                    },
                    Toy { volume: v2.volume },
                ))
            })
    }
}

fn dir() -> tempfile::TempDir {
    tempfile::tempdir().expect("tempdir")
}

fn writable(loaded: &mut Loaded<Toy>) -> &mut SettingsFile {
    match &mut loaded.persistence {
        Persistence::Writable(file) => file,
        Persistence::Locked(reason) => panic!("locked: {reason:?}"),
    }
}

fn listing(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .expect("dir")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn missing_file_gives_defaults_without_creating_it() {
    let d = dir();
    let path = d.path().join(SETTINGS_FILE);
    let loaded = load::<Toy>(&path, &MigrationContext::default());
    assert!(!loaded.from_file);
    assert!(matches!(loaded.persistence, Persistence::Writable(_)));
    assert!(loaded.notices.is_empty());
    assert!(!path.exists());
}

#[test]
fn a_newer_file_locks_saving_and_is_never_touched() {
    let d = dir();
    let path = d.path().join(SETTINGS_FILE);
    let text = r#"{"format_version": 9, "mods": {"entries": []}, "game": {"volume": 7, "future": 1}, "more": {}}"#;
    fs::write(&path, text).expect("write");
    let loaded = load::<Toy>(&path, &MigrationContext::default());
    let Persistence::Locked(reason) = &loaded.persistence else {
        panic!("must lock")
    };
    assert!(matches!(
        **reason,
        LockReason::Newer {
            found: 9,
            supported: 3
        }
    ));
    assert_eq!(
        loaded.settings.game.volume, 7,
        "understood parts are used in memory"
    );
    let ignored = loaded.notices.iter().find_map(|n| match n {
        Notice::NewerReadInPart { ignored } => Some(ignored.len()),
        _ => None,
    });
    assert_eq!(ignored, Some(2));
    assert_eq!(fs::read_to_string(&path).expect("read"), text);
    assert_eq!(listing(d.path()), [SETTINGS_FILE]);
}

#[test]
fn damaged_files_move_aside_without_replacing_earlier_backups() {
    let d = dir();
    let path = d.path().join(SETTINGS_FILE);
    for (i, bad) in [
        &b"{oops"[..],
        b"\xff\xfe",
        br#"{"format_version": 3, "game": {"volume": "loud"}}"#,
    ]
    .into_iter()
    .enumerate()
    {
        fs::write(&path, bad).expect("write");
        let loaded = load::<Toy>(&path, &MigrationContext::default());
        assert!(matches!(loaded.persistence, Persistence::Writable(_)));
        let Some(Notice::Damaged { kept_as, .. }) = loaded.notices.first() else {
            panic!("notice")
        };
        let expected = if i == 0 {
            "settings.json.damaged".to_owned()
        } else {
            format!("settings.json.damaged-{}", i + 1)
        };
        assert_eq!(
            kept_as.file_name().and_then(|n| n.to_str()),
            Some(expected.as_str())
        );
        assert_eq!(fs::read(kept_as).expect("kept"), bad, "kept byte for byte");
        assert!(!path.exists());
    }
}

#[test]
fn layout_errors_name_the_field() {
    let d = dir();
    let path = d.path().join(SETTINGS_FILE);
    fs::write(
        &path,
        r#"{"format_version": 3, "game": {"volume": 1, "typo": 2}}"#,
    )
    .expect("write");
    let loaded = load::<Toy>(&path, &MigrationContext::default());
    let Some(Notice::Damaged {
        damage: Damage::Layout(e),
        ..
    }) = loaded.notices.first()
    else {
        panic!("{:?}", loaded.notices)
    };
    assert_eq!(e.pointer.to_string(), "/game/typo");
}

#[test]
fn legacy_files_migrate_in_memory_and_keep_the_original_on_first_save() {
    let d = dir();
    let path = d.path().join(SETTINGS_FILE);
    let legacy = r#"{"loud": true, "retired_key": 1}"#;
    fs::write(&path, legacy).expect("write");
    let mut loaded = load::<Toy>(&path, &MigrationContext::default());
    assert_eq!(loaded.settings.game.volume, 100);
    let Some(Notice::Migrated {
        from: 1,
        to: 3,
        dropped,
    }) = loaded.notices.first()
    else {
        panic!("notice")
    };
    assert_eq!(dropped.len(), 1);
    assert_eq!(
        fs::read_to_string(&path).expect("read"),
        legacy,
        "loading never writes"
    );
    let settings = loaded.settings.clone();
    writable(&mut loaded).save(&settings).expect("save");
    assert_eq!(
        fs::read_to_string(d.path().join("settings.json.v1.bak")).expect("bak"),
        legacy
    );
    let again = load::<Toy>(&path, &MigrationContext::default());
    assert!(again.notices.is_empty());
    assert_eq!(again.settings, settings);
    assert_eq!(again.settings.format_version(), 3);
    assert_eq!(listing(d.path()), ["settings.json", "settings.json.v1.bak"]);
}

#[test]
fn saves_are_atomic_and_leave_no_temporary_files() {
    let d = dir();
    let path = d.path().join("nested").join(SETTINGS_FILE);
    fs::create_dir_all(d.path().join("nested")).expect("dir");
    fs::create_dir(d.path().join("nested").join("settings.json.tmp")).expect("stale fixed tmp");
    let mut loaded = load::<Toy>(&path, &MigrationContext::default());
    let mut s = loaded.settings.clone();
    s.game.volume = 9;
    writable(&mut loaded).save(&s).expect("save");
    assert_eq!(
        listing(&d.path().join("nested")),
        ["settings.json", "settings.json.tmp"]
    );
    assert_eq!(
        load::<Toy>(&path, &MigrationContext::default())
            .settings
            .game
            .volume,
        9
    );
}

#[test]
fn read_only_targets_fail_without_being_replaced() {
    let d = dir();
    let path = d.path().join(SETTINGS_FILE);
    fs::write(&path, r#"{"format_version": 3}"#).expect("write");
    let mut loaded = load::<Toy>(&path, &MigrationContext::default());
    let mut perms = fs::metadata(&path).expect("meta").permissions();
    perms.set_readonly(true);
    fs::set_permissions(&path, perms).expect("perms");
    let s = loaded.settings.clone();
    assert!(matches!(
        writable(&mut loaded).save(&s),
        Err(SaveError::Write { .. })
    ));
    assert_eq!(
        fs::read_to_string(&path).expect("read"),
        r#"{"format_version": 3}"#
    );
    assert_eq!(listing(d.path()), [SETTINGS_FILE]);
}

#[cfg(unix)]
#[test]
fn saving_through_a_symlink_keeps_the_link() {
    let d = dir();
    let real = d.path().join("real.json");
    let link = d.path().join(SETTINGS_FILE);
    fs::write(&real, r#"{"format_version": 3}"#).expect("write");
    std::os::unix::fs::symlink(&real, &link).expect("symlink");
    let mut loaded = load::<Toy>(&link, &MigrationContext::default());
    let mut s = loaded.settings.clone();
    s.game.volume = 4;
    writable(&mut loaded).save(&s).expect("save");
    assert!(
        fs::symlink_metadata(&link)
            .expect("meta")
            .file_type()
            .is_symlink()
    );
    assert!(
        fs::read_to_string(&real)
            .expect("read")
            .contains("\"volume\": 4")
    );
}

#[test]
fn files_without_a_usable_version_are_damaged() {
    let d = dir();
    let path = d.path().join(SETTINGS_FILE);
    fs::write(&path, r#"{"format_version": "three"}"#).expect("write");
    let loaded = load::<Toy>(&path, &MigrationContext::default());
    assert!(matches!(
        loaded.notices.first(),
        Some(Notice::Damaged {
            damage: Damage::Version { .. },
            ..
        })
    ));
}

#[test]
fn chain_versions_are_contiguous_by_construction() {
    let chain = Toy::migrations();
    assert_eq!((chain.first(), chain.current()), (1, 3));
}
