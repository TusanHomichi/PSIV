//! Combined Cargo builds, target selection, stale cleanup, and manifests.

use crate::support::{
    CargoPlan, ENV_NATIVE, ENV_ORACLE, ENV_SCENE, Fixture, Install, MANIFEST, NATIVE, ORACLE,
    SCENE, assert_build_call, assert_clean_call, assert_identity_requests, assert_mapping,
    assert_no_cargo, assert_refused, identity_for, write_file, write_identity_script,
    write_marker_script,
};
use serde_json::json;
use std::fs;
use std::path::Path;

fn finished() -> String {
    json!({"reason": "build-finished", "success": true}).to_string()
}

fn report_for(fixture: &Fixture, products: &[(&str, &str, &Path)]) -> Vec<String> {
    let mut lines: Vec<String> = products
        .iter()
        .map(|(package, target, executable)| fixture.artifact_line(package, target, executable))
        .collect();
    lines.push(finished());
    lines
}

#[test]
fn missing_products_use_one_combined_build_and_map_every_selected_key() {
    let fixture = Fixture::new("helpers-build-combined");
    let workspace = fixture.default_workspace();
    let helper_target = fixture.helper_target(&workspace);
    let debug = helper_target.join("debug");
    let native_dest = debug.join(NATIVE);
    let scene_dest = debug.join(SCENE);
    let oracle_dest = debug.join(ORACLE);
    let native_log = fixture.logs.join("built native request.log");
    let native_source = fixture.logs.join("native source script");
    let response = serde_json::to_string(&fixture.identity).unwrap();
    write_identity_script(&native_source, &native_log, &response, 0);
    let scene_marker = fixture.base.join("scene built executable was invoked");
    let oracle_marker = fixture.base.join("oracle built executable was invoked");
    let scene_source =
        write_marker_script(&fixture.logs.join("scene source script"), &scene_marker);
    let oracle_source =
        write_marker_script(&fixture.logs.join("oracle source script"), &oracle_marker);
    fixture.install_cargo(&CargoPlan {
        installs: vec![
            Install::overwrite(native_source, native_dest.clone()),
            Install::overwrite(scene_source, scene_dest.clone()),
            Install::overwrite(oracle_source, oracle_dest.clone()),
        ],
        build_report: report_for(
            &fixture,
            &[
                ("psiv-native-verify", NATIVE, native_dest.as_path()),
                ("psiv-compare", SCENE, scene_dest.as_path()),
                ("psiv-oracle", ORACLE, oracle_dest.as_path()),
            ],
        ),
        ..CargoPlan::default()
    });

    let output = fixture.helpers(&[], &[NATIVE, SCENE, ORACLE]);
    assert_mapping(
        &output,
        &[
            (ENV_NATIVE, native_dest.as_path()),
            (ENV_SCENE, scene_dest.as_path()),
            (ENV_ORACLE, oracle_dest.as_path()),
        ],
    );
    let calls = fixture.cargo_calls();
    assert_eq!(calls.len(), 1, "expected one Cargo invocation: {calls:?}");
    assert_build_call(
        &calls[0],
        &fixture,
        &helper_target,
        &["psiv-native-verify", "psiv-compare", "psiv-oracle"],
    );
    assert_identity_requests(&native_log, 1);
    assert!(!scene_marker.exists(), "scene-loads was executed");
    assert!(!oracle_marker.exists(), "oracle was executed");
}

#[test]
fn current_verifier_is_reused_and_only_missing_helpers_are_built_together() {
    let fixture = Fixture::new("helpers-build-partial");
    let workspace = fixture.default_workspace();
    let helper_target = fixture.helper_target(&workspace);
    let debug = helper_target.join("debug");
    let existing_native = helper_target.join("release").join(NATIVE);
    let native_log = fixture.logs.join("existing native request.log");
    fixture.write_current_identity(&existing_native, &native_log);
    let scene_dest = debug.join(SCENE);
    let oracle_dest = debug.join(ORACLE);
    let scene_marker = fixture.base.join("partial scene invoked");
    let oracle_marker = fixture.base.join("partial oracle invoked");
    let scene_source =
        write_marker_script(&fixture.logs.join("partial scene source"), &scene_marker);
    let oracle_source =
        write_marker_script(&fixture.logs.join("partial oracle source"), &oracle_marker);
    fixture.install_cargo(&CargoPlan {
        installs: vec![
            Install::overwrite(scene_source, scene_dest.clone()),
            Install::overwrite(oracle_source, oracle_dest.clone()),
        ],
        build_report: report_for(
            &fixture,
            &[
                ("psiv-compare", SCENE, scene_dest.as_path()),
                ("psiv-oracle", ORACLE, oracle_dest.as_path()),
            ],
        ),
        ..CargoPlan::default()
    });

    let output = fixture.helpers(&[], &[NATIVE, SCENE, ORACLE]);
    assert_mapping(
        &output,
        &[
            (ENV_NATIVE, existing_native.as_path()),
            (ENV_SCENE, scene_dest.as_path()),
            (ENV_ORACLE, oracle_dest.as_path()),
        ],
    );
    let calls = fixture.cargo_calls();
    assert_eq!(
        calls.len(),
        1,
        "expected one combined Cargo call: {calls:?}"
    );
    assert_eq!(calls[0].subcommand(), "build");
    assert_build_call(
        &calls[0],
        &fixture,
        &helper_target,
        &["psiv-compare", "psiv-oracle"],
    );
    // A missing sibling still requires a reservation. Recheck the existing
    // verifier after admission in case its binary changed while we waited.
    assert_identity_requests(&native_log, 2);
    assert!(!scene_marker.exists());
    assert!(!oracle_marker.exists());
}

#[test]
fn cargo_target_dir_builds_into_caller_relative_space_safe_helper_target() {
    let fixture = Fixture::new("helpers-build-target");
    let relative_target = "custom build target with spaces";
    let workspace = fixture.caller.join(relative_target);
    let helper_target = fixture.helper_target(&workspace);
    let debug = helper_target.join("debug");
    let native_dest = debug.join(NATIVE);
    let scene_dest = debug.join(SCENE);
    let oracle_dest = debug.join(ORACLE);
    let native_log = fixture.logs.join("custom target native request.log");
    let native_source = fixture.logs.join("custom target native source");
    let response = serde_json::to_string(&fixture.identity).unwrap();
    write_identity_script(&native_source, &native_log, &response, 0);
    let scene_marker = fixture.base.join("custom scene invoked");
    let oracle_marker = fixture.base.join("custom oracle invoked");
    let scene_source =
        write_marker_script(&fixture.logs.join("custom scene source"), &scene_marker);
    let oracle_source =
        write_marker_script(&fixture.logs.join("custom oracle source"), &oracle_marker);
    fixture.install_cargo(&CargoPlan {
        installs: vec![
            Install::overwrite(native_source, native_dest.clone()),
            Install::overwrite(scene_source, scene_dest.clone()),
            Install::overwrite(oracle_source, oracle_dest.clone()),
        ],
        build_report: report_for(
            &fixture,
            &[
                ("psiv-native-verify", NATIVE, native_dest.as_path()),
                ("psiv-compare", SCENE, scene_dest.as_path()),
                ("psiv-oracle", ORACLE, oracle_dest.as_path()),
            ],
        ),
        ..CargoPlan::default()
    });

    let output = fixture
        .command(&["--root", fixture.root_arg(), NATIVE, SCENE, ORACLE])
        .env("CARGO_TARGET_DIR", relative_target)
        .output()
        .unwrap();
    assert_mapping(
        &output,
        &[
            (ENV_NATIVE, native_dest.as_path()),
            (ENV_SCENE, scene_dest.as_path()),
            (ENV_ORACLE, oracle_dest.as_path()),
        ],
    );
    let calls = fixture.cargo_calls();
    assert_eq!(calls.len(), 1, "expected one Cargo invocation: {calls:?}");
    assert_build_call(
        &calls[0],
        &fixture,
        &helper_target,
        &["psiv-native-verify", "psiv-compare", "psiv-oracle"],
    );
    assert_identity_requests(&native_log, 1);
    assert!(!scene_marker.exists());
    assert!(!oracle_marker.exists());
    assert!(!fixture.root.join("rust/target").exists());
    assert!(!fixture.root.join(relative_target).exists());
}

#[test]
fn stale_verifier_probe_results_trigger_clean_then_one_rebuild() {
    for (index, case) in [
        "wrong map",
        "extra key",
        "empty output",
        "malformed json",
        "array",
        "nonzero exit",
    ]
    .into_iter()
    .enumerate()
    {
        let fixture = Fixture::new(&format!("helpers-build-stale-{case}"));
        let workspace = fixture.default_workspace();
        let helper_target = fixture.helper_target(&workspace);
        let destination = helper_target.join("debug").join(NATIVE);
        // A concurrent gate may be about to launch this workspace product.
        let running = workspace.join("debug/deps/gate-test");
        write_file(&running, b"still in use");
        let mut extra = fixture.identity.clone();
        extra
            .as_object_mut()
            .unwrap()
            .insert("extra/key".to_owned(), json!("stale"));
        let response = match index {
            0 => r#"{"rust/Cargo.toml":"old"}"#.to_owned(),
            1 => serde_json::to_string(&extra).unwrap(),
            2 => String::new(),
            3 => "{".to_owned(),
            4 => "[]".to_owned(),
            _ => serde_json::to_string(&fixture.identity).unwrap(),
        };
        let exit_code = if index == 5 { 3 } else { 0 };
        let stale_log = fixture.logs.join("stale candidate request.log");
        write_identity_script(&destination, &stale_log, &response, exit_code);
        let built_log = fixture.logs.join("rebuilt candidate request.log");
        let built_source = fixture.logs.join("rebuilt candidate source");
        let current = serde_json::to_string(&fixture.identity).unwrap();
        write_identity_script(&built_source, &built_log, &current, 0);
        fixture.install_cargo(&CargoPlan {
            clean_removes: vec![destination.clone()],
            installs: vec![Install::if_missing(built_source, destination.clone())],
            build_report: report_for(
                &fixture,
                &[("psiv-native-verify", NATIVE, destination.as_path())],
            ),
            ..CargoPlan::default()
        });

        let output = fixture.helpers(&[], &[NATIVE]);
        assert_mapping(&output, &[(ENV_NATIVE, destination.as_path())]);
        let calls = fixture.cargo_calls();
        assert_eq!(
            calls.len(),
            2,
            "{case}: expected clean and build: {calls:?}"
        );
        assert_clean_call(&calls[0], &fixture, &helper_target, &["psiv-native-verify"]);
        assert_build_call(&calls[1], &fixture, &helper_target, &["psiv-native-verify"]);
        assert_eq!(fs::read(&running).unwrap(), b"still in use");
        assert_identity_requests(&stale_log, 2);
        assert_identity_requests(&built_log, 1);
    }
}

#[test]
fn failed_verifier_clean_exits_two_without_building() {
    let fixture = Fixture::new("helpers-build-clean-fail");
    let workspace = fixture.default_workspace();
    let helper_target = fixture.helper_target(&workspace);
    let destination = helper_target.join("debug").join(NATIVE);
    let stale_log = fixture.logs.join("clean fail stale request.log");
    write_identity_script(&destination, &stale_log, r#"{"old":"hash"}"#, 0);
    let built_source = fixture.logs.join("clean fail built source");
    let built_log = fixture.logs.join("clean fail built request.log");
    let current = serde_json::to_string(&fixture.identity).unwrap();
    write_identity_script(&built_source, &built_log, &current, 0);
    fixture.install_cargo(&CargoPlan {
        clean_exit: 7,
        clean_stderr: "clean exploded".to_owned(),
        installs: vec![Install::overwrite(built_source, destination.clone())],
        build_report: report_for(
            &fixture,
            &[("psiv-native-verify", NATIVE, destination.as_path())],
        ),
        ..CargoPlan::default()
    });

    let output = fixture.helpers(&[], &[NATIVE]);
    let stderr = assert_refused(&output, "failed cargo clean");
    assert!(stderr.contains("clean exploded"), "{stderr}");
    let calls = fixture.cargo_calls();
    assert_eq!(
        calls.len(),
        1,
        "clean failure must stop before build: {calls:?}"
    );
    assert_eq!(calls[0].subcommand(), "clean");
    assert_clean_call(&calls[0], &fixture, &helper_target, &["psiv-native-verify"]);
    assert_identity_requests(&stale_log, 2);
    assert_identity_requests(&built_log, 0);
}

#[test]
fn freshly_built_verifier_must_answer_current_identity_or_fail_with_two() {
    for (label, response_kind, exit_code) in [
        ("wrong map", 0, 0),
        ("empty", 1, 0),
        ("malformed", 2, 0),
        ("array", 3, 0),
        ("nonzero", 4, 3),
    ] {
        let fixture = Fixture::new(&format!("helpers-build-bad-id-{label}"));
        let workspace = fixture.default_workspace();
        let helper_target = fixture.helper_target(&workspace);
        let destination = helper_target.join("debug").join(NATIVE);
        let response = match response_kind {
            0 => r#"{"rust/Cargo.toml":"old"}"#.to_owned(),
            1 => String::new(),
            2 => "{".to_owned(),
            3 => "[]".to_owned(),
            _ => serde_json::to_string(&fixture.identity).unwrap(),
        };
        let built_log = fixture.logs.join("bad built request.log");
        let source = fixture.logs.join("bad built source");
        write_identity_script(&source, &built_log, &response, exit_code);
        fixture.install_cargo(&CargoPlan {
            installs: vec![Install::overwrite(source, destination.clone())],
            build_report: report_for(
                &fixture,
                &[("psiv-native-verify", NATIVE, destination.as_path())],
            ),
            ..CargoPlan::default()
        });

        let output = fixture.helpers(&[], &[NATIVE]);
        assert_refused(&output, label);
        let calls = fixture.cargo_calls();
        assert_eq!(calls.len(), 1, "{label}: expected one build: {calls:?}");
        assert_build_call(&calls[0], &fixture, &helper_target, &["psiv-native-verify"]);
        assert_identity_requests(&built_log, 1);
    }
}

#[test]
fn malformed_build_input_manifests_fail_before_cargo_even_when_build_would_succeed() {
    let fixture = Fixture::new("helpers-build-manifest");
    let workspace = fixture.default_workspace();
    let helper_target = fixture.helper_target(&workspace);
    let destination = helper_target.join("debug").join(NATIVE);
    let source = fixture.logs.join("manifest source verifier");
    let built_log = fixture.logs.join("manifest built request.log");
    fixture.install_cargo(&CargoPlan {
        installs: vec![Install::overwrite(source.clone(), destination.clone())],
        build_report: report_for(
            &fixture,
            &[("psiv-native-verify", NATIVE, destination.as_path())],
        ),
        ..CargoPlan::default()
    });

    let own = MANIFEST.to_owned();
    let valid_names = fixture.manifest_names.clone();
    let valid_text = format!("{}\n", valid_names.join("\n"));
    let mut unsorted = valid_names.clone();
    unsorted.swap(0, 1);
    let own_position = valid_names
        .iter()
        .position(|name| name == &own)
        .expect("fixture manifest contains itself");
    let mut duplicate = valid_names.clone();
    duplicate.insert(own_position + 1, own.clone());
    let abs_entry = fixture
        .root
        .join("rust/Cargo.toml")
        .to_string_lossy()
        .into_owned();
    let existing_invalid = [
        ("absolute", abs_entry),
        ("dotdot", "rust/../rust/Cargo.toml".to_owned()),
        ("dot", "./rust/Cargo.toml".to_owned()),
        ("double slash", "rust//Cargo.toml".to_owned()),
        ("inner dot", "rust/./Cargo.toml".to_owned()),
        ("backslash", r"a\b".to_owned()),
        ("colon", "a:b".to_owned()),
        ("leading space", " rust/Cargo.toml".to_owned()),
        ("trailing space", "rust/Cargo.toml ".to_owned()),
        ("slash run", "a//b".to_owned()),
    ];
    for (_, entry) in &existing_invalid {
        let path = fixture.root.join(entry);
        if !path.is_file() {
            write_file(&path, format!("contents for {entry}\n").as_bytes());
        }
    }

    let mut cases = vec![
        ("missing file", None, Vec::new()),
        ("empty file", Some(Vec::new()), Vec::new()),
        (
            "missing self",
            Some(b"rust/Cargo.toml\n".to_vec()),
            vec!["rust/Cargo.toml".to_owned()],
        ),
        (
            "blank line",
            Some(format!("{valid_text}\n").into_bytes()),
            valid_names.clone(),
        ),
        (
            "unsorted",
            Some(format!("{}\n", unsorted.join("\n")).into_bytes()),
            valid_names.clone(),
        ),
        (
            "duplicate",
            Some(format!("{}\n", duplicate.join("\n")).into_bytes()),
            valid_names.clone(),
        ),
    ];
    for (label, entry) in &existing_invalid {
        let mut names = vec![own.clone(), entry.clone()];
        names.sort();
        cases.push((
            label,
            Some(format!("{}\n", names.join("\n")).into_bytes()),
            names,
        ));
    }

    let manifest_path = fixture.root.join(MANIFEST);
    for (label, content, names) in cases {
        match content {
            Some(bytes) => write_file(&manifest_path, &bytes),
            None => {
                if manifest_path.exists() {
                    fs::remove_file(&manifest_path).unwrap();
                }
            }
        }
        let response = if label == "missing file" {
            json!({})
        } else {
            identity_for(&fixture.root, &names)
        };
        let response_json = serde_json::to_string(&response).unwrap();
        write_identity_script(&source, &built_log, &response_json, 0);
        if destination.exists() {
            fs::remove_file(&destination).unwrap();
        }
        let _ = fs::remove_file(&fixture.cargo_log);
        let output = fixture.helpers(&[], &[NATIVE]);
        assert_refused(&output, label);
        assert_no_cargo(&fixture);
        assert!(
            !destination.exists(),
            "{label}: manifest failure built a product"
        );
    }
}

#[test]
fn configured_platform_product_wins_over_the_stale_default_path() {
    let fixture = Fixture::new("helpers-configured-platform");
    let target = fixture.helper_target(&fixture.default_workspace());
    let old = target.join("debug").join(ORACLE);
    let native = target.join("x86_64-unknown-linux-gnu/debug").join(ORACLE);
    let invoked = fixture.logs.join("unexpected execution");
    write_marker_script(&old, &invoked);
    let source = write_marker_script(&fixture.logs.join("oracle"), &invoked);
    fixture.install_cargo(&CargoPlan {
        installs: vec![Install::overwrite(source, native.clone())],
        build_report: report_for(&fixture, &[(ORACLE, ORACLE, &native)]),
        ..CargoPlan::default()
    });
    let output = fixture
        .command(&["--root", fixture.root_arg(), ORACLE])
        .env("CARGO_BUILD_TARGET", "x86_64-unknown-linux-gnu")
        .output()
        .unwrap();
    assert_mapping(&output, &[(ENV_ORACLE, &native)]);
    assert!(!invoked.exists());
}

#[test]
fn verifier_stages_empty_private_objects_even_after_a_partial_build() {
    for retained in [false, true] {
        let fixture = Fixture::new("helpers-empty-objects");
        let target = fixture.default_workspace();
        let stale = fixture
            .helper_target(&target)
            .join("debug/build/linked/old.rlib");
        if retained {
            write_file(&stale, b"old code with newer timestamps");
        }
        let log = fixture.logs.join("objects");
        crate::support::write_executable(
            &fixture.bin_dir.join("cargo"),
            r#"#!/bin/sh
set -eu
test "$1" = build
test -d "$CARGO_BUILD_BUILD_DIR"
test -z "$(ls -A "$CARGO_BUILD_BUILD_DIR")"
test "$(stat -c %a "$CARGO_BUILD_BUILD_DIR")" = 700
printf '%s' "$CARGO_BUILD_BUILD_DIR" > "$OBJECT_LOG"
touch "$CARGO_BUILD_BUILD_DIR/interrupted"
exit 101
"#,
        );
        let output = fixture
            .command(&["--root", fixture.root_arg(), NATIVE])
            .env("OBJECT_LOG", &log)
            .env("CARGO_BUILD_BUILD_DIR", &fixture.caller)
            .output()
            .unwrap();
        let reason = assert_refused(&output, "interrupted build");
        assert!(reason.contains("cargo build"), "{reason}");
        let staging = fs::read_to_string(log).expect("Cargo saw empty private intermediates");
        let staging = Path::new(&staging);
        assert!(
            !staging.exists(),
            "staging directory survived build failure"
        );
        if retained {
            assert_eq!(staging.parent(), Some(target.as_path()));
            assert_eq!(fs::read(&stale).unwrap(), b"old code with newer timestamps");
        } else {
            assert!(
                !target.exists(),
                "Cargo must own creation of its workspace target"
            );
        }
    }
}

#[test]
fn configured_platform_verifier_rechecks_without_cargo_and_cleans_only_when_stale() {
    let fixture = Fixture::new("helpers-native-platform");
    let target = fixture.helper_target(&fixture.default_workspace());
    let triple = "x86_64-unknown-linux-gnu";
    let dest = target.join(triple).join("debug").join(NATIVE);
    let stale_log = fixture.logs.join("platform stale");
    let fresh_log = fixture.logs.join("platform fresh");
    fixture.write_current_identity(&dest, &fresh_log);
    let run = |check| {
        let mut command = fixture.command(&["--root", fixture.root_arg(), NATIVE]);
        if check {
            command.arg("--check");
        }
        command.env("CARGO_BUILD_TARGET", triple).output().unwrap()
    };
    assert_mapping(&run(true), &[(ENV_NATIVE, &dest)]);
    assert_mapping(&run(false), &[(ENV_NATIVE, &dest)]);
    assert_no_cargo(&fixture);
    assert!(!fixture.lock.exists());

    write_identity_script(&dest, &stale_log, "{}", 0);
    let source = fixture.logs.join("fresh source");
    fixture.write_current_identity(&source, &fresh_log);
    fixture.install_cargo(&CargoPlan {
        clean_removes: vec![dest.clone()],
        installs: vec![Install::if_missing(source, dest.clone())],
        build_report: report_for(&fixture, &[(NATIVE, NATIVE, &dest)]),
        ..CargoPlan::default()
    });
    assert_refused(&run(true), "stale platform verifier");
    assert_no_cargo(&fixture);
    assert_mapping(&run(false), &[(ENV_NATIVE, &dest)]);
    assert_mapping(&run(true), &[(ENV_NATIVE, &dest)]);
    let calls = fixture.cargo_calls();
    assert_eq!(calls.len(), 2);
    assert_clean_call(&calls[0], &fixture, &target, &[NATIVE]);
    assert_build_call(&calls[1], &fixture, &target, &[NATIVE]);
}
