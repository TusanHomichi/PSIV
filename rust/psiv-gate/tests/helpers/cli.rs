//! Usage, bad override, and `--check` refusal coverage for `psiv-gate helpers`.

use crate::support::{
    ENV_NATIVE, ENV_ORACLE, ENV_SCENE, Fixture, NATIVE, ORACLE, SCENE, assert_no_cargo,
    assert_no_hold_or_build, assert_refused, write_file, write_identity_script,
};
use std::fs;
use std::os::unix::fs::symlink;

#[test]
fn invalid_usage_and_unsupported_names_exit_two_without_side_effects() {
    let fixture = Fixture::new("helpers-cli-usage");
    let root = fixture.root_arg();
    let cases: Vec<Vec<&str>> = vec![
        vec![],
        vec!["--root"],
        vec!["--root", root],
        vec!["--root", root, "--check"],
        vec!["--root", root, "--bogus", ORACLE],
        vec!["--root", root, ORACLE, "--bogus"],
        vec!["--root", root, "--root"],
        vec![ORACLE],
        vec!["--root", root, "unknown-helper"],
        vec!["--root", root, "psiv-exit-leaks"],
        vec!["--root", root, "psiv-compare"],
        vec!["--root", root, "--check", "psiv-compare"],
    ];
    for args in cases {
        let output = fixture.run(&args);
        assert_refused(&output, &format!("helpers {args:?}"));
        assert_no_hold_or_build(&fixture);
    }
}

#[test]
fn bad_selected_overrides_exit_two_without_cargo_or_holds() {
    let fixture = Fixture::new("helpers-cli-overrides");
    let missing = fixture.base.join("missing override");
    let directory = fixture.base.join("directory override");
    fs::create_dir_all(&directory).unwrap();
    let non_executable = fixture.base.join("non-executable override");
    write_file(&non_executable, b"not executable\n");
    let broken_link = fixture.base.join("broken override link");
    symlink(fixture.base.join("absent target"), &broken_link).unwrap();
    let bad_values: Vec<(&str, String)> = vec![
        ("missing", missing.to_string_lossy().into_owned()),
        ("directory", directory.to_string_lossy().into_owned()),
        (
            "non-executable",
            non_executable.to_string_lossy().into_owned(),
        ),
        ("broken symlink", broken_link.to_string_lossy().into_owned()),
        ("empty", String::new()),
    ];

    for (name, env_key) in [
        (NATIVE, ENV_NATIVE),
        (SCENE, ENV_SCENE),
        (ORACLE, ENV_ORACLE),
    ] {
        for (label, value) in &bad_values {
            let output = fixture
                .command(&["--root", fixture.root_arg(), name])
                .env(env_key, value)
                .output()
                .unwrap();
            assert_refused(&output, &format!("{label} override for {name}"));
            assert_no_cargo(&fixture);
            assert_no_hold_or_build(&fixture);
        }
    }
}

#[test]
fn check_refuses_missing_or_stale_products_without_cleaning_building_or_holding() {
    let fixture = Fixture::new("helpers-cli-check");
    for name in [NATIVE, SCENE, ORACLE] {
        let output = fixture.helpers(&["--check"], &[name]);
        assert_refused(&output, &format!("missing {name} under --check"));
        assert_no_hold_or_build(&fixture);
    }

    let workspace = fixture.default_workspace();
    let helper_target = fixture.helper_target(&workspace);
    let candidate = helper_target.join("debug").join(NATIVE);
    let request_log = fixture.logs.join("stale check request.log");
    write_identity_script(
        &candidate,
        &request_log,
        r#"{"rust/Cargo.toml":"stale"}"#,
        0,
    );
    let stale = fixture.helpers(&["--check"], &[NATIVE]);
    assert_refused(&stale, "stale verifier under --check");
    assert_no_hold_or_build(&fixture);
    crate::support::assert_identity_requests(&request_log, 1);

    fs::remove_file(&candidate).unwrap();
    let current_log = fixture.logs.join("current check request.log");
    let current = helper_target.join("debug").join(NATIVE);
    fixture.write_current_identity(&current, &current_log);
    let success = fixture.helpers(&["--check"], &[NATIVE]);
    let value = crate::support::success_mapping(&success);
    assert_eq!(
        value[ENV_NATIVE],
        current.to_str().unwrap(),
        "current verifier under --check"
    );
    assert_no_hold_or_build(&fixture);

    let missing_scene = fixture.helpers(&["--check"], &[NATIVE, SCENE]);
    assert_refused(&missing_scene, "missing scene-loads under --check");
    assert_no_hold_or_build(&fixture);

    let existing_oracle = workspace.join("debug").join(ORACLE);
    let oracle_log = fixture.logs.join("workspace oracle request.log");
    write_identity_script(&existing_oracle, &oracle_log, "{}", 0);
    let checked_oracle = fixture.helpers(&["--check"], &[ORACLE]);
    assert_refused(
        &checked_oracle,
        "non-identity oracle still needs Cargo under --check",
    );
    assert_no_hold_or_build(&fixture);
    crate::support::assert_identity_requests(&oracle_log, 0);
}
