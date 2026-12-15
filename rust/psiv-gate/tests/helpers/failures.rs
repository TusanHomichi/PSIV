//! Cargo failure exits and missing, malformed, or diverted artifact reports.

use crate::support::{
    CargoPlan, Fixture, Install, ORACLE, assert_build_call, assert_refused, write_marker_script,
};
use serde_json::{Value, json};

fn finished(success: bool) -> String {
    json!({"reason": "build-finished", "success": success}).to_string()
}

#[test]
fn cargo_exit_failure_and_bad_artifact_lines_exit_two() {
    let scenarios = [
        "cargo exit failure",
        "malformed report line",
        "missing build finished",
        "failed build finished",
        "missing artifact line",
        "wrong target artifact",
        "wrong manifest path",
        "missing executable field",
        "test harness instead of binary",
        "different product type",
        "ambiguous platform",
        "diverted executable",
        "missing product file",
    ];
    for scenario in scenarios {
        let fixture = Fixture::new("helpers-failure-report");
        let workspace = fixture.default_workspace();
        let helper_target = fixture.helper_target(&workspace);
        let destination = helper_target.join("debug").join(ORACLE);
        let marker = fixture.base.join("oracle failure marker");
        let source = write_marker_script(&fixture.logs.join("oracle failure source"), &marker);
        let artifact = fixture.artifact_line("psiv-oracle", ORACLE, &destination);
        let mut plan = CargoPlan {
            installs: vec![Install::overwrite(source, destination.clone())],
            build_report: vec![artifact.clone(), finished(true)],
            ..CargoPlan::default()
        };

        match scenario {
            "cargo exit failure" => {
                plan.build_exit = 101;
                plan.build_stderr = "cargo exploded".to_owned();
            }
            "malformed report line" => {
                plan.build_report = vec![artifact, "this is not JSON".to_owned(), finished(true)];
            }
            "missing build finished" => {
                plan.build_report = vec![artifact];
            }
            "failed build finished" => {
                plan.build_report = vec![artifact, finished(false)];
            }
            "missing artifact line" => {
                plan.build_report = vec![finished(true)];
            }
            "wrong target artifact" => {
                let wrong =
                    fixture.artifact_line("psiv-native-verify", "psiv-native-verify", &destination);
                plan.build_report = vec![wrong, finished(true)];
            }
            "wrong manifest path" => {
                let mut line: Value = serde_json::from_str(&artifact).unwrap();
                line["manifest_path"] = json!(fixture.root.join("rust/psiv-compare/Cargo.toml"));
                plan.build_report = vec![line.to_string(), finished(true)];
            }
            "missing executable field" => {
                let mut line: Value = serde_json::from_str(&artifact).unwrap();
                line["executable"] = Value::Null;
                line["filenames"] = json!([]);
                plan.build_report = vec![line.to_string(), finished(true)];
            }
            "test harness instead of binary" | "different product type" => {
                let mut line: Value = serde_json::from_str(&artifact).unwrap();
                if scenario == "test harness instead of binary" {
                    line["profile"]["test"] = json!(true);
                } else {
                    line["target"]["kind"] = json!(["example"]);
                }
                plan.build_report = vec![line.to_string(), finished(true)];
            }
            "ambiguous platform" => {
                let other = helper_target.join("other-platform/debug").join(ORACLE);
                write_marker_script(&other, &marker);
                plan.build_report
                    .insert(0, fixture.artifact_line(ORACLE, ORACLE, &other));
            }
            "diverted executable" => {
                let diverted = fixture.base.join("diverted/psiv-oracle");
                write_marker_script(&diverted, &marker);
                let line = fixture.artifact_line("psiv-oracle", ORACLE, &diverted);
                plan.build_report = vec![line, finished(true)];
            }
            "missing product file" => {
                plan.installs.clear();
            }
            other => panic!("unknown scenario {other}"),
        }
        fixture.install_cargo(&plan);

        let output = fixture.helpers(&[], &[ORACLE]);
        let stderr = assert_refused(&output, scenario);
        if scenario == "cargo exit failure" {
            assert!(stderr.contains("cargo exploded"), "{stderr}");
        }
        let calls = fixture.cargo_calls();
        assert_eq!(
            calls.len(),
            1,
            "{scenario}: expected one Cargo build invocation: {calls:?}"
        );
        assert_build_call(&calls[0], &fixture, &helper_target, &["psiv-oracle"]);
        assert!(!marker.exists(), "{scenario}: oracle executable was run");
    }
}

#[test]
fn a_malformed_line_after_a_valid_artifact_still_fails() {
    let fixture = Fixture::new("helpers-failure-trailing");
    let workspace = fixture.default_workspace();
    let helper_target = fixture.helper_target(&workspace);
    let destination = helper_target.join("debug").join(ORACLE);
    let marker = fixture.base.join("trailing marker");
    let source = write_marker_script(&fixture.logs.join("trailing source"), &marker);
    let artifact = fixture.artifact_line("psiv-oracle", ORACLE, &destination);
    fixture.install_cargo(&CargoPlan {
        installs: vec![Install::overwrite(source, destination.clone())],
        build_report: vec![artifact, finished(true), "{bad".to_owned()],
        ..CargoPlan::default()
    });

    let output = fixture.helpers(&[], &[ORACLE]);
    assert_refused(&output, "trailing malformed line");
    let calls = fixture.cargo_calls();
    assert_eq!(calls.len(), 1);
    assert_build_call(&calls[0], &fixture, &helper_target, &["psiv-oracle"]);
    assert!(!marker.exists());
}

#[test]
fn missing_products_prefer_the_helpers_target_over_workspace_candidates() {
    let fixture = Fixture::new("helpers-failure-workspace-candidate");
    let workspace = fixture.default_workspace();
    let helper_target = fixture.helper_target(&workspace);
    let helper_destination = helper_target.join("debug").join(ORACLE);
    let workspace_destination = workspace.join("debug").join(ORACLE);
    let marker = fixture.base.join("workspace candidate marker");
    write_marker_script(&workspace_destination, &marker);

    let source = write_marker_script(&fixture.logs.join("helper source"), &marker);
    fixture.install_cargo(&CargoPlan {
        installs: vec![Install::overwrite(source, helper_destination.clone())],
        build_report: vec![
            fixture.artifact_line("psiv-oracle", ORACLE, &helper_destination),
            finished(true),
        ],
        ..CargoPlan::default()
    });

    let output = fixture.helpers(&[], &[ORACLE]);
    let value = crate::support::success_mapping(&output);
    assert_eq!(
        value["PSIV_ORACLE_BINARY"],
        helper_destination.to_str().unwrap()
    );
    let calls = fixture.cargo_calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_build_call(&calls[0], &fixture, &helper_target, &["psiv-oracle"]);
    assert!(!marker.exists());
}
