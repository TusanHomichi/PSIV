//! The asset-free CI lanes execute the test modules their checks name
//! (`psiv_check::flake_coverage`).
//!
//! `platform-tests` runs the shared `platformTests` list, the one its
//! `passthru.testFiles` is derived from, so the negative check's map from a
//! test file to the check that runs it is the list the check executes;
//! `gate-tests` names only the directly discovered modules and the adapter
//! suites it runs. A small fixture exercises changes to the command without
//! relying on the spacing or comments in the committed flake.

use std::collections::BTreeSet;
use std::fs;

use psiv_check::flake_coverage::{
    FLAKE, PLATFORM_CHECK, SHARED_LIST, gate_test_files, module_file, platform_tests,
};

fn committed_flake() -> String {
    let path = psiv_testkit::repo_root().join(FLAKE);
    fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

#[test]
fn platform_check_lists_only_modules_that_exist() {
    let flake = committed_flake();
    let modules = platform_tests(&flake).unwrap_or_else(|error| panic!("{error}"));
    assert!(!modules.is_empty(), "platformTests lists no module");
    let root = psiv_testkit::repo_root();
    let missing: Vec<&str> = modules
        .iter()
        .copied()
        .filter(|name| !root.join(module_file(name)).is_file())
        .collect();
    assert!(
        missing.is_empty(),
        "listed but there is no such module: {missing:?}"
    );
}

#[test]
fn not_executing_shared_list_fails() {
    let shared = format!("${{{SHARED_LIST}}}");
    let fixture = |argument: &str| {
        format!(
            r#"platformTests = [ "tests.example" ]; # "tests.ignored"
               platform-tests = pkgs.runCommand "platform" {{}} ''
                 # python3 -m unittest {shared}
                 python3 -m unittest {argument}
                 touch $out
               '';"#
        )
    };
    for argument in [&shared, &format!("${{ {SHARED_LIST} }}")] {
        assert_eq!(
            platform_tests(&fixture(argument)),
            Ok(vec!["tests.example"])
        );
    }
    let refused = Err(format!(
        "{FLAKE}: {PLATFORM_CHECK} must run python3 -m unittest on {shared} alone, the list its passthru.testFiles is derived from"
    ));
    for command in [
        "tests.test_native_rss",
        "${lib.concatStringsSep \" \" platformTests}\n python3 -m unittest tests.other",
        "${lib.concatStringsSep \" \" anotherList}",
        // Split the expression into two interpolations.
        "${lib.concatStringsSep} ${platformTests}",
        "${lib.concatStringsSep \" \" platformTests} tests.test_native_rss",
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
