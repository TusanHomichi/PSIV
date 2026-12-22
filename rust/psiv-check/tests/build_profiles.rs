//! Both workspaces (`rust/Cargo.toml` and `bevy/Cargo.toml`) must keep
//! overflow checks and debug assertions enabled in `dev` and `test` profiles,
//! and optimize the real-time audio crates (`psiv-sound`, `opn2`, `sn76489`)
//! at `opt-level = 3`. `psiv-core/tests/build_profile.rs` exercises the checks
//! at runtime.

use std::collections::BTreeMap;

use serde::Deserialize;
use toml::{Table, Value};

const KEYS: [&str; 2] = ["overflow-checks", "debug-assertions"];
const REQUIRED: [&str; 2] = ["dev", "test"];
const AUDIO_CRATES: [&str; 3] = ["psiv-sound", "opn2", "sn76489"];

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

fn rust_manifest() -> Manifest {
    toml::from_str(include_str!("../../Cargo.toml")).expect("parse rust/Cargo.toml")
}

fn bevy_manifest() -> Manifest {
    toml::from_str(include_str!("../../../bevy/Cargo.toml")).expect("parse bevy/Cargo.toml")
}

fn manifests() -> [(&'static str, Manifest); 2] {
    [
        ("rust/Cargo.toml", rust_manifest()),
        ("bevy/Cargo.toml", bevy_manifest()),
    ]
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
            for crate_name in AUDIO_CRATES {
                let opt_level = self
                    .profile
                    .get(name)
                    .and_then(|p| p.package.get(crate_name))
                    .and_then(|pkg| pkg.get("opt-level"))
                    .and_then(Value::as_integer);
                if opt_level != Some(3) {
                    problems.push(format!(
                        "[profile.{name}.package.{crate_name}] must set opt-level = 3"
                    ));
                }
            }
        }
        problems
    }
}

#[test]
fn both_manifests_keep_checks_and_audio_optimizations_on() {
    for (path, manifest) in manifests() {
        let problems = manifest.problems();
        assert!(problems.is_empty(), "{path}: {problems:?}");
    }
}

#[test]
fn negative_control_each_key_in_each_required_profile() {
    for (path, base) in manifests() {
        for name in REQUIRED {
            for key in KEYS {
                let mut broken = Manifest {
                    profile: base
                        .profile
                        .iter()
                        .map(|(k, v)| {
                            (
                                k.clone(),
                                Profile {
                                    package: v.package.clone(),
                                    settings: v.settings.clone(),
                                },
                            )
                        })
                        .collect(),
                };
                let table = &mut broken.profile.get_mut(name).unwrap().settings;
                assert_eq!(
                    table.insert(key.into(), Value::Boolean(false)),
                    Some(Value::Boolean(true)),
                    "{path}"
                );
                let required = format!("[profile.{name}] must set {key} = true");
                assert_eq!(
                    broken.problems(),
                    [
                        format!("[profile.{name}] sets {key} = false"),
                        required.clone()
                    ],
                    "{path}"
                );
                broken.profile.get_mut(name).unwrap().settings.remove(key);
                assert_eq!(broken.problems(), [required], "{path}");
            }
        }
    }
}

#[test]
fn negative_control_a_per_package_override() {
    for (path, _) in manifests() {
        for key in KEYS {
            let mut broken = if path == "rust/Cargo.toml" {
                rust_manifest()
            } else {
                bevy_manifest()
            };
            let dev = broken.profile.get_mut("dev").unwrap();
            let sound = dev.package.get_mut("psiv-sound").unwrap();
            sound.insert(key.into(), Value::Boolean(false));
            assert_eq!(
                broken.problems(),
                [format!(
                    "[profile.dev.package.psiv-sound] sets {key} = false"
                )],
                "{path}"
            );
        }
    }
}

#[test]
fn negative_control_audio_crate_opt_level() {
    for (path, _) in manifests() {
        for name in REQUIRED {
            for crate_name in AUDIO_CRATES {
                let mut broken = if path == "rust/Cargo.toml" {
                    rust_manifest()
                } else {
                    bevy_manifest()
                };
                let pkg = broken
                    .profile
                    .get_mut(name)
                    .unwrap()
                    .package
                    .get_mut(crate_name)
                    .unwrap();
                pkg.insert("opt-level".into(), Value::Integer(1));
                assert_eq!(
                    broken.problems(),
                    [format!(
                        "[profile.{name}.package.{crate_name}] must set opt-level = 3"
                    )],
                    "{path}"
                );
            }
        }
    }
}

#[test]
fn negative_control_another_profile() {
    for (path, mut broken) in manifests() {
        let release = broken.profile.entry("release".into()).or_default();
        release
            .settings
            .insert("overflow-checks".into(), Value::Boolean(false));
        assert_eq!(
            broken.problems(),
            ["[profile.release] sets overflow-checks = false"],
            "{path}"
        );
    }
}
