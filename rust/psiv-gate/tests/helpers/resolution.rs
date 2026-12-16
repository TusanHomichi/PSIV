//! Override precedence, source-install target resolution, and verifier freshness.

use crate::support::{
    ENV_NATIVE, ENV_ORACLE, ENV_SCENE, Fixture, NATIVE, ORACLE, SCENE, assert_identity_requests,
    assert_mapping, assert_no_cargo, assert_no_hold_or_build, assert_refused,
    write_identity_script, write_marker_script,
};
use std::fs;
use std::path::Path;

fn run_with_target(fixture: &Fixture, target: &str, args: &[&str]) -> std::process::Output {
    fixture
        .command(args)
        .env("CARGO_TARGET_DIR", target)
        .output()
        .expect("run psiv-gate helpers")
}

#[test]
fn packaged_overrides_map_only_selected_keys_absolutely_without_sources_cargo_or_holds() {
    let fixture = Fixture::new("helpers-resolution-overrides");
    let empty_root = fixture.base.join("empty packaged root");
    fs::create_dir_all(&empty_root).unwrap();
    let packaged = fixture.base.join("packaged helpers with spaces");
    fs::create_dir_all(&packaged).unwrap();
    let invoke_marker = fixture.base.join("override was executed");
    let native = write_marker_script(&packaged.join(NATIVE), &invoke_marker);
    let scene = write_marker_script(&packaged.join(SCENE), &invoke_marker);
    let oracle = write_marker_script(&packaged.join(ORACLE), &invoke_marker);

    let args = [
        "--root",
        empty_root.to_str().unwrap(),
        "--check",
        NATIVE,
        SCENE,
        ORACLE,
    ];
    let output = fixture
        .command(&args)
        .env(ENV_NATIVE, &native)
        .env(ENV_SCENE, &scene)
        .env(ENV_ORACLE, &oracle)
        .output()
        .unwrap();
    assert_mapping(
        &output,
        &[
            (ENV_NATIVE, native.as_path()),
            (ENV_SCENE, scene.as_path()),
            (ENV_ORACLE, oracle.as_path()),
        ],
    );
    assert_no_cargo(&fixture);
    assert!(!fixture.lock.exists());
    assert!(!empty_root.join("build").exists());
    assert!(!invoke_marker.exists(), "packaged override was executed");

    let relative = Path::new("packaged relative/psiv-oracle");
    let relative_marker = fixture.base.join("relative override was executed");
    let relative_oracle = write_marker_script(&fixture.caller.join(relative), &relative_marker);
    let second = fixture
        .command(&["--root", fixture.root_arg(), "--check", ORACLE, SCENE])
        .env(ENV_SCENE, &scene)
        .env(ENV_ORACLE, relative)
        .output()
        .unwrap();
    assert_mapping(
        &second,
        &[
            (ENV_SCENE, scene.as_path()),
            (ENV_ORACLE, relative_oracle.as_path()),
        ],
    );
    assert_no_cargo(&fixture);
    assert!(!fixture.lock.exists());
    assert!(!fixture.root.join("build").exists());
    assert!(!invoke_marker.exists());
    assert!(!relative_marker.exists());
}

#[test]
fn verifier_freshness_checks_helper_target_debug_release_then_workspace_debug_release() {
    let fixture = Fixture::new("helpers-resolution-order");
    let workspace = fixture.default_workspace();
    let candidates = [
        workspace.join("rust-helpers/debug").join(NATIVE),
        workspace.join("rust-helpers/release").join(NATIVE),
        workspace.join("debug").join(NATIVE),
        workspace.join("release").join(NATIVE),
    ];
    let logs: Vec<_> = (0..candidates.len())
        .map(|index| fixture.logs.join(format!("candidate {index}.log")))
        .collect();
    for (candidate, log) in candidates.iter().zip(&logs) {
        fixture.write_current_identity(candidate, log);
    }

    for (index, expected) in candidates.iter().enumerate() {
        let output = fixture.helpers(&["--check"], &[NATIVE]);
        assert_mapping(&output, &[(ENV_NATIVE, expected.as_path())]);
        assert_no_hold_or_build(&fixture);
        assert_identity_requests(&logs[index], 1);
        for later in &logs[index + 1..] {
            assert_identity_requests(later, 0);
        }
        fs::remove_file(expected).unwrap();
    }

    let missing = fixture.helpers(&["--check"], &[NATIVE]);
    assert_refused(&missing, "no verifier candidate remains");
    assert_no_hold_or_build(&fixture);
}

#[test]
fn stale_earlier_candidate_is_skipped_for_a_later_current_candidate() {
    let fixture = Fixture::new("helpers-resolution-skip");
    let workspace = fixture.default_workspace();
    let stale = workspace.join("rust-helpers/debug").join(NATIVE);
    let stale_log = fixture.logs.join("stale candidate.log");
    write_identity_script(&stale, &stale_log, r#"{"stale":true}"#, 0);
    let current = workspace.join("rust-helpers/release").join(NATIVE);
    let current_log = fixture.logs.join("current candidate.log");
    fixture.write_current_identity(&current, &current_log);

    let output = fixture.helpers(&[], &[NATIVE]);
    assert_mapping(&output, &[(ENV_NATIVE, current.as_path())]);
    assert_no_hold_or_build(&fixture);
    assert_identity_requests(&stale_log, 1);
    assert_identity_requests(&current_log, 1);
}

#[test]
fn changing_a_listed_input_invalidates_the_verifier_for_check() {
    let fixture = Fixture::new("helpers-resolution-input-change");
    let workspace = fixture.default_workspace();
    let candidate = workspace.join("rust-helpers/debug").join(NATIVE);
    let request_log = fixture.logs.join("input change request.log");
    fixture.write_current_identity(&candidate, &request_log);

    let fresh = fixture.helpers(&["--check"], &[NATIVE]);
    assert_mapping(&fresh, &[(ENV_NATIVE, candidate.as_path())]);
    crate::support::assert_identity_requests(&request_log, 1);

    let input = fixture.root.join("rust/psiv-compare/Cargo.toml");
    let mut contents = fs::read(&input).unwrap();
    contents.extend_from_slice(b"\n# changed\n");
    fs::write(&input, contents).unwrap();

    let stale = fixture.helpers(&["--check"], &[NATIVE]);
    assert_refused(&stale, "changed listed input");
    assert_no_hold_or_build(&fixture);
    assert_identity_requests(&request_log, 2);
}

#[test]
fn cargo_target_dir_is_caller_relative_and_space_safe_for_candidates() {
    let fixture = Fixture::new("helpers-resolution-target");
    let relative_target = "custom target dir with spaces";
    let caller_workspace = fixture.caller.join(relative_target);
    let caller_candidate = caller_workspace.join("release").join(NATIVE);
    let caller_log = fixture.logs.join("caller target request.log");
    fixture.write_current_identity(&caller_candidate, &caller_log);
    let root_decoy = fixture
        .root
        .join(relative_target)
        .join("release")
        .join(NATIVE);
    let decoy_log = fixture.logs.join("root target decoy request.log");
    fixture.write_current_identity(&root_decoy, &decoy_log);

    let output = run_with_target(
        &fixture,
        relative_target,
        &["--root", fixture.root_arg(), "--check", NATIVE],
    );
    assert_mapping(&output, &[(ENV_NATIVE, caller_candidate.as_path())]);
    assert_no_hold_or_build(&fixture);
    assert_identity_requests(&caller_log, 1);
    assert_identity_requests(&decoy_log, 0);
}

#[test]
fn native_target_config_reuses_checked_products_without_scanning_foreign_directories() {
    for helper_target in [true, false] {
        let f = Fixture::new("helpers-native-config");
        let workspace = f.default_workspace();
        let base = if helper_target {
            f.helper_target(&workspace)
        } else {
            workspace
        };
        let product = base
            .join(env!("PSIV_GATE_TARGET"))
            .join("release")
            .join(NATIVE);
        let unexpected = f.logs.join("unrelated invoked");
        for subdir in ["unrelated", "another-target"] {
            write_marker_script(&base.join(subdir).join("release").join(NATIVE), &unexpected);
        }
        let escaping_target = Path::new("..").join("escape");
        let call = || {
            f.command(&["--root", f.root_arg(), "--check", NATIVE])
                .env("CARGO_BUILD_TARGET", &escaping_target)
                .output()
                .unwrap()
        };
        write_marker_script(
            &base.join(&escaping_target).join("release").join(NATIVE),
            &unexpected,
        );
        assert_refused(&call(), "unrelated and escaping products");
        f.write_current_identity(&product, &f.logs.join("native"));
        assert_mapping(
            &f.helpers(&["--check"], &[NATIVE]),
            &[(ENV_NATIVE, &product)],
        );
        assert!(!unexpected.exists());
        assert_no_cargo(&f);
        assert!(!f.lock.exists());
    }
}
