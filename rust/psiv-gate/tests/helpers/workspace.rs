//! Cold and stale verifier rebuilds across target locations and candidate paths.

use crate::support::{
    CargoPlan, ENV_NATIVE, Fixture, Install, NATIVE, assert_build_call, assert_clean_call,
    assert_identity_requests, assert_mapping, write_file, write_identity_script,
};
use serde_json::json;
use std::fs;
use std::path::PathBuf;
use std::process::Output;

const RELATIVE_TARGET: &str = "custom target dir with spaces";
const CONFIGURED_TARGET: &str = "configured-target-platform";
const NATIVE_TARGET: &str = env!("PSIV_GATE_TARGET");

#[derive(Clone, Copy)]
enum Initial {
    Cold,
    HelperBase(&'static str),
    WorkspaceBase(&'static str),
    HelperPlatform {
        platform: &'static str,
        profile: &'static str,
    },
    WorkspacePlatform {
        platform: &'static str,
        profile: &'static str,
    },
}

fn run_helpers(
    fixture: &Fixture,
    target_dir: Option<&str>,
    build_target: Option<&str>,
    flags: &[&str],
) -> Output {
    let mut args = vec!["--root", fixture.root_arg()];
    args.extend_from_slice(flags);
    args.push(NATIVE);
    let mut command = fixture.command(&args);
    if let Some(target) = target_dir {
        command.env("CARGO_TARGET_DIR", target);
    }
    if let Some(target) = build_target {
        command.env("CARGO_BUILD_TARGET", target);
    }
    command.output().expect("run psiv-gate helpers")
}

fn check_rebuild(
    label: &str,
    target_dir: Option<&str>,
    build_target: Option<&str>,
    initial: Initial,
) {
    let fixture = Fixture::new(label);
    let workspace = match target_dir {
        Some(relative) => fixture.caller.join(relative),
        None => fixture.default_workspace(),
    };
    let helper_target = fixture.helper_target(&workspace);
    let destination = match build_target {
        Some(platform) => helper_target.join(platform).join("debug").join(NATIVE),
        None => helper_target.join("debug").join(NATIVE),
    };

    let markers = [
        (
            workspace.join("debug/deps/workspace-test"),
            b"workspace executable".as_slice(),
        ),
        (
            workspace.join("release/deps/unrelated.rlib"),
            b"unrelated release product".as_slice(),
        ),
        (
            workspace.join("workspace sentinel.txt"),
            b"workspace target marker".as_slice(),
        ),
    ];
    for (path, contents) in &markers {
        write_file(path, contents);
    }

    let candidate = match initial {
        Initial::Cold => None,
        Initial::HelperBase(profile) => Some((helper_target.join(profile).join(NATIVE), true)),
        Initial::WorkspaceBase(profile) => Some((workspace.join(profile).join(NATIVE), false)),
        Initial::HelperPlatform { platform, profile } => Some((
            helper_target.join(platform).join(profile).join(NATIVE),
            true,
        )),
        Initial::WorkspacePlatform { platform, profile } => {
            Some((workspace.join(platform).join(profile).join(NATIVE), false))
        }
    };
    let stale_log = fixture.logs.join("stale candidate requests.log");
    let stale_bytes = candidate.as_ref().map(|(path, _)| {
        write_identity_script(path, &stale_log, r#"{"rust/Cargo.toml":"stale"}"#, 0);
        fs::read(path).unwrap_or_else(|error| {
            panic!("read stale candidate {}: {error}", path.display());
        })
    });
    let clean_removes: Vec<PathBuf> = candidate
        .as_ref()
        .filter(|(_, in_helper)| *in_helper)
        .map(|(path, _)| vec![path.clone()])
        .unwrap_or_default();

    let built_log = fixture.logs.join("rebuilt verifier requests.log");
    let built_source = fixture.logs.join("rebuilt verifier source");
    let response = serde_json::to_string(&fixture.identity).expect("serialize identity");
    write_identity_script(&built_source, &built_log, &response, 0);
    fixture.install_cargo(&CargoPlan {
        clean_removes,
        installs: vec![Install::overwrite(built_source, destination.clone())],
        build_report: vec![
            fixture.artifact_line("psiv-native-verify", NATIVE, &destination),
            json!({"reason": "build-finished", "success": true}).to_string(),
        ],
        ..CargoPlan::default()
    });

    let first = run_helpers(&fixture, target_dir, build_target, &[]);
    assert_mapping(&first, &[(ENV_NATIVE, destination.as_path())]);
    let calls = fixture.cargo_calls();
    if candidate.is_some() {
        assert_eq!(
            calls.len(),
            2,
            "{label}: expected clean and build calls: {calls:?}"
        );
        assert_clean_call(&calls[0], &fixture, &helper_target, &[NATIVE]);
        assert_build_call(&calls[1], &fixture, &helper_target, &[NATIVE]);
    } else {
        assert_eq!(
            calls.len(),
            1,
            "{label}: expected one cold build call: {calls:?}"
        );
        assert_build_call(&calls[0], &fixture, &helper_target, &[NATIVE]);
    }
    assert_identity_requests(&built_log, 1);

    if let Some((path, in_helper)) = &candidate {
        assert_identity_requests(&stale_log, 2);
        if *in_helper && path.as_path() != destination.as_path() {
            assert!(
                !path.exists(),
                "{label}: stale helper candidate {} survived clean",
                path.display()
            );
        }
        if !in_helper {
            let actual = fs::read(path).unwrap_or_else(|error| {
                panic!(
                    "read preserved workspace candidate {}: {error}",
                    path.display()
                );
            });
            let expected = stale_bytes.as_deref().expect("stale workspace bytes");
            assert_eq!(
                actual.as_slice(),
                expected,
                "{label}: workspace candidate {} was altered",
                path.display()
            );
        }
    }
    for (path, contents) in &markers {
        let actual = fs::read(path).unwrap_or_else(|error| {
            panic!("read workspace product {}: {error}", path.display());
        });
        assert_eq!(
            actual.as_slice(),
            *contents,
            "{label}: unrelated workspace product {} was altered or removed",
            path.display()
        );
    }

    let calls_before = fixture.cargo_calls().len();
    let second = run_helpers(&fixture, target_dir, build_target, &[]);
    assert_mapping(&second, &[(ENV_NATIVE, destination.as_path())]);
    assert_eq!(
        fixture.cargo_calls().len(),
        calls_before,
        "{label}: rebuilt verifier was not reused"
    );
    assert_identity_requests(&built_log, 2);
    if candidate.is_some() {
        assert_identity_requests(&stale_log, 2);
    }

    let checked = run_helpers(&fixture, target_dir, build_target, &["--check"]);
    assert_mapping(&checked, &[(ENV_NATIVE, destination.as_path())]);
    assert_eq!(
        fixture.cargo_calls().len(),
        calls_before,
        "{label}: --check invoked Cargo after rebuild"
    );
    assert_identity_requests(&built_log, 3);
}

#[test]
fn cold_and_stale_workspace_or_helper_rebuilds_reuse_identity_across_target_locations() {
    let locations: [(&str, Option<&str>); 2] = [
        ("default-target", None),
        ("relative-target", Some(RELATIVE_TARGET)),
    ];
    let initials: [(&str, Initial); 5] = [
        ("cold", Initial::Cold),
        ("workspace-debug", Initial::WorkspaceBase("debug")),
        ("workspace-release", Initial::WorkspaceBase("release")),
        ("helper-debug", Initial::HelperBase("debug")),
        ("helper-release", Initial::HelperBase("release")),
    ];
    for (location_label, target_dir) in locations {
        for (initial_label, initial) in initials {
            check_rebuild(
                &format!("helpers-workspace-{location_label}-{initial_label}"),
                target_dir,
                None,
                initial,
            );
        }
    }
}

#[test]
fn stale_configured_and_default_platform_candidates_rebuild_to_the_current_replacement() {
    let configured: [(&str, Initial); 4] = [
        (
            "configured-helper-debug",
            Initial::HelperPlatform {
                platform: CONFIGURED_TARGET,
                profile: "debug",
            },
        ),
        (
            "configured-helper-release",
            Initial::HelperPlatform {
                platform: CONFIGURED_TARGET,
                profile: "release",
            },
        ),
        (
            "configured-workspace-debug",
            Initial::WorkspacePlatform {
                platform: CONFIGURED_TARGET,
                profile: "debug",
            },
        ),
        (
            "configured-workspace-release",
            Initial::WorkspacePlatform {
                platform: CONFIGURED_TARGET,
                profile: "release",
            },
        ),
    ];
    for (label, initial) in configured {
        check_rebuild(
            &format!("helpers-platform-{label}"),
            None,
            Some(CONFIGURED_TARGET),
            initial,
        );
    }

    let native: [(&str, Initial); 4] = [
        (
            "native-helper-debug",
            Initial::HelperPlatform {
                platform: NATIVE_TARGET,
                profile: "debug",
            },
        ),
        (
            "native-helper-release",
            Initial::HelperPlatform {
                platform: NATIVE_TARGET,
                profile: "release",
            },
        ),
        (
            "native-workspace-debug",
            Initial::WorkspacePlatform {
                platform: NATIVE_TARGET,
                profile: "debug",
            },
        ),
        (
            "native-workspace-release",
            Initial::WorkspacePlatform {
                platform: NATIVE_TARGET,
                profile: "release",
            },
        ),
    ];
    for (label, initial) in native {
        check_rebuild(&format!("helpers-platform-{label}"), None, None, initial);
    }
}
