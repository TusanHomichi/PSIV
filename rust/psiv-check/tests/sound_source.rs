//! A release must identify the exact upstream sound-chip crates it links from
//! crates.io without unpinned git overrides or exact `=x.y.z` locks.

use toml::{Table, Value};

const CHIPS: [&str; 2] = ["opn2", "sn76489"];
const CRATES_IO_SOURCE: &str = "registry+https://github.com/rust-lang/crates.io-index";
const CRATES_IO_REGISTRY: &str = "https://github.com/rust-lang/crates.io-index";

fn is_caret_crates_io_spec(value: &Value) -> bool {
    let Some(spec) = value.as_str() else {
        return false;
    };
    !spec.is_empty()
        && !spec.contains([',', '=', '<', '>', '~', '^', '*', ' '])
        && spec
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
}

fn assert_only_chip_source(lock: &str, chip: &str, expected: &str) {
    let lock: Table = toml::from_str(lock).unwrap();
    let chips: Vec<_> = lock["package"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|pkg| pkg["name"].as_str() == Some(chip))
        .collect();
    assert_eq!(chips.len(), 1, "expected one {chip} package in lockfile");
    assert_eq!(
        chips[0]["source"].as_str(),
        Some(expected),
        "unexpected {chip} lockfile source"
    );
}

#[test]
fn the_mixer_uses_crates_io_caret_specs_without_chip_git_allowlist() {
    let workspace: Table = toml::from_str(include_str!("../../Cargo.toml")).unwrap();
    let mixer: Table = toml::from_str(include_str!("../../psiv-sound/Cargo.toml")).unwrap();

    for chip in CHIPS {
        assert_eq!(
            mixer["dependencies"][chip]["workspace"].as_bool(),
            Some(true),
            "{chip} must inherit from workspace in psiv-sound/Cargo.toml"
        );
        let declared = &workspace["workspace"]["dependencies"][chip];
        assert!(
            is_caret_crates_io_spec(declared),
            "{chip} workspace dependency must be a plain crates.io caret spec, got {declared:?}"
        );
        for lock in [
            include_str!("../../Cargo.lock"),
            include_str!("../../../bevy/Cargo.lock"),
        ] {
            assert_only_chip_source(lock, chip, CRATES_IO_SOURCE);
        }
    }

    for (label, raw) in [
        ("rust/deny.toml", include_str!("../../deny.toml")),
        ("bevy/deny.toml", include_str!("../../../bevy/deny.toml")),
    ] {
        let policy: Table = toml::from_str(raw).unwrap();
        let sources = &policy["sources"];
        assert_eq!(sources["unknown-git"].as_str(), Some("deny"), "{label}");
        assert_eq!(
            sources["unknown-registry"].as_str(),
            Some("deny"),
            "{label}"
        );
        assert!(
            sources["allow-registry"]
                .as_array()
                .unwrap()
                .iter()
                .any(|url| url.as_str() == Some(CRATES_IO_REGISTRY)),
            "{label} missing crates.io in allow-registry"
        );
        for entry in sources["allow-git"].as_array().unwrap() {
            let url = entry.as_str().unwrap();
            for chip in CHIPS {
                assert!(
                    !url.contains(chip),
                    "{label} allow-git must not retain {chip}: {url}"
                );
            }
        }
    }
}

#[test]
fn caret_spec_validator_rejects_pinned_and_git_specs() {
    assert!(is_caret_crates_io_spec(&Value::String("0.2".into())));
    assert!(is_caret_crates_io_spec(&Value::String("0.2.1".into())));
    assert!(!is_caret_crates_io_spec(&Value::String("=0.2.0".into())));
    assert!(!is_caret_crates_io_spec(&Value::String("^0.2".into())));
    let mut git_table = Table::new();
    git_table.insert(
        "git".into(),
        Value::String("https://example.com/opn2".into()),
    );
    assert!(!is_caret_crates_io_spec(&Value::Table(git_table)));
}
