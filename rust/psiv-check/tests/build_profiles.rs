//! The dev profile builds the extension that certify and the native tape
//! drivers load. Both dev and test must explicitly enable overflow checks
//! and debug assertions. psiv-core/tests/build_profile.rs exercises them at runtime.

use std::collections::BTreeMap;

use serde::Deserialize;
use toml::{Table, Value};

const KEYS: [&str; 2] = ["overflow-checks", "debug-assertions"];
const REQUIRED: [&str; 2] = ["dev", "test"];

#[derive(Deserialize)]
struct Manifest {
    #[serde(default)]
    profile: BTreeMap<String, Profile>,
}

#[derive(Default, Deserialize)]
struct Profile {
    #[serde(default)]
    package: BTreeMap<String, Table>,
    #[serde(flatten)]
    settings: Table,
}

fn manifest() -> Manifest {
    toml::from_str(include_str!("../../Cargo.toml")).expect("parse rust/Cargo.toml")
}

impl Manifest {
    fn problems(&self) -> Vec<String> {
        let mut problems = Vec::new();
        let mut check_scope = |label: &str, scope: &Table| {
            for key in KEYS {
                if scope.get(key).and_then(Value::as_bool) == Some(false) {
                    problems.push(format!("[profile.{label}] sets {key} = false"));
                }
            }
        };
        for (name, profile) in &self.profile {
            check_scope(name, &profile.settings);
            for (package, scope) in &profile.package {
                check_scope(&format!("{name}.package.{package}"), scope);
            }
        }
        for name in REQUIRED {
            for key in KEYS {
                let value = self.profile.get(name).and_then(|p| p.settings.get(key));
                if value.and_then(Value::as_bool) != Some(true) {
                    problems.push(format!("[profile.{name}] must set {key} = true"));
                }
            }
        }
        problems
    }
}

#[test]
fn the_manifest_keeps_both_checks_on() {
    let problems = manifest().problems();
    assert!(problems.is_empty(), "{problems:?}");
}

#[test]
fn negative_control_each_key_in_each_required_profile() {
    for name in REQUIRED {
        for key in KEYS {
            let mut broken = manifest();
            let table = &mut broken.profile.get_mut(name).unwrap().settings;
            assert_eq!(
                table.insert(key.into(), Value::Boolean(false)),
                Some(Value::Boolean(true))
            );
            let required = format!("[profile.{name}] must set {key} = true");
            assert_eq!(
                broken.problems(),
                [
                    format!("[profile.{name}] sets {key} = false"),
                    required.clone()
                ]
            );
            broken.profile.get_mut(name).unwrap().settings.remove(key);
            assert_eq!(broken.problems(), [required]);
        }
    }
}

#[test]
fn negative_control_a_per_package_override() {
    for key in KEYS {
        let mut broken = manifest();
        let dev = broken.profile.get_mut("dev").unwrap();
        let sound = dev.package.get_mut("psiv-sound").unwrap();
        sound.insert(key.into(), Value::Boolean(false));
        assert_eq!(
            broken.problems(),
            [format!(
                "[profile.dev.package.psiv-sound] sets {key} = false"
            )]
        );
    }
}

#[test]
fn negative_control_another_profile() {
    let mut broken = manifest();
    let release = broken.profile.entry("release".into()).or_default();
    release
        .settings
        .insert("overflow-checks".into(), Value::Boolean(false));
    assert_eq!(
        broken.problems(),
        ["[profile.release] sets overflow-checks = false"]
    );
}
