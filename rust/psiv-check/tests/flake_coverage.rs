//! The asset-free CI lanes execute the test modules their checks name
//! (`psiv_check::flake_coverage`).
//!
//! `platform-tests` runs the shared `platformTests` list, also exported as
//! `passthru.testFiles`, so the negative check's map from a
//! test file to the check that runs it is the list the check executes;
//! `gate-tests` names only the directly discovered modules and the adapter
//! suites it runs. A small fixture exercises changes to the command without
//! relying on the spacing or comments in the committed flake.

use std::collections::BTreeSet;
use std::fs;

use psiv_check::flake_coverage::{
    FLAKE, PLATFORM_CHECK, SHARED_LIST, gate_test_files, platform_tests,
};

fn committed_flake() -> String {
    let path = psiv_testkit::repo_root().join(FLAKE);
    fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

#[test]
fn platform_check_discovers_policy_families_and_requires_every_launcher() {
    let flake = committed_flake();
    let files = platform_tests(&flake).unwrap_or_else(|error| panic!("{error}"));
    let root = psiv_testkit::repo_root();
    let required = [
        "tests/test_verify_native_tape.py",
        "tests/test_verify_native_route.py",
        "tests/test_verify_native_flash_attack.py",
        "tests/test_tape_observations.py",
    ];
    let patterns = ["tests/test_native_*.py", "tests/test_memory_policy_*.py"];
    let mut actual = files.clone();
    actual.sort_unstable();
    let mut expected = Vec::from(required);
    expected.extend(patterns);
    expected.sort_unstable();
    assert_eq!(actual, expected);
    for name in required {
        assert!(root.join(name).is_file(), "missing required suite {name}");
    }
}

#[test]
fn not_executing_shared_list_fails() {
    let shared = format!("${{{SHARED_LIST}}}");
    let fixture = |argument: &str| {
        format!(
            r#"platformTests = [ "tests/test_godot.py" ]; # "tests.ignored"
               platform-tests = pkgs.runCommand "platform" {{ passthru.testFiles = platformTests; }} ''
                 # python3 -m unittest {shared}
                 shopt -s nullglob
                 python3 -m unittest {argument}
                 touch $out
               '';"#
        )
    };
    for argument in [&shared, &format!("${{ {SHARED_LIST} }}")] {
        assert_eq!(
            platform_tests(&fixture(argument)),
            Ok(vec!["tests/test_godot.py"])
        );
    }
    let annotated = fixture(&shared)
        .replace(
            "shopt -s nullglob",
            "shopt   -s \"nullglob\"  # omit empty families\n  # comment",
        )
        .replace(
            "testFiles = platformTests;",
            "testFiles = /* mirror */ platformTests;",
        )
        .replace("touch $out", "# python3 -m unittest extra\n touch $out");
    assert_eq!(
        platform_tests(&annotated),
        platform_tests(&fixture(&shared))
    );
    for bad in [
        fixture(&shared).replace("passthru.testFiles", "ignored.passthru.testFiles"),
        fixture(&shared).replace(
            "passthru.testFiles = platformTests;",
            "nested = { passthru.testFiles = platformTests; };",
        ),
        fixture(&shared).replace("shopt -s nullglob", "echo shopt -s nullglob"),
        fixture(&shared).replace("testFiles = platformTests;", "testFiles = others;"),
        fixture(&shared).replace(
            "testFiles = platformTests;",
            "testFiles = platformTests ++ [ \"x\" ];",
        ),
        fixture(&shared).replace("shopt -s nullglob", "# shopt -s nullglob"),
        fixture(&shared).replace("shopt -s nullglob", "shopt -s nullglob\n shopt -u nullglob"),
    ] {
        assert!(platform_tests(&bad).is_err(), "{bad}");
    }
    let refused = Err(format!(
        "{FLAKE}: {PLATFORM_CHECK} must run python3 -m unittest on {shared} alone, the list exported as passthru.testFiles"
    ));
    for command in [
        "tests.example",
        "${lib.concatStringsSep \" \" platformTests}\n python3 -m unittest tests.other",
        "${lib.concatStringsSep \" \" anotherList}",
        // Split the expression into two interpolations.
        "${lib.concatStringsSep} ${platformTests}",
        "${lib.concatStringsSep \" \" platformTests} tests.example",
        "\"${lib.concatStringsSep \" \" platformTests}\"",
    ] {
        assert_eq!(platform_tests(&fixture(command)), refused, "{command}");
    }
}

#[test]
fn gate_coverage_names_direct_modules_and_adapter_suites_only() {
    let flake = committed_flake();
    let files: BTreeSet<&str> = gate_test_files(&flake)
        .unwrap_or_else(|error| panic!("{error}"))
        .into_iter()
        .collect();
    assert_eq!(
        files,
        BTreeSet::from([
            "tests/test_gate*.py",
            "tests/test_heavy_lock.py",
            "tests/test_heavy_lock_runner_wait.py",
        ])
    );
}
