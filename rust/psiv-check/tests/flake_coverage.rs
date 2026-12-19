//! The asset-free CI lanes execute the test modules their checks name
//! (`psiv_check::flake_coverage`).
//!
//! Both checks use one list for negative-check routing and execution.
//! Fixtures exercise changes to the command independently of whitespace.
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
            r#"platformTests = [ "tests/test_certify.py" ]; # "tests.ignored"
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
            Ok(vec!["tests/test_certify.py"])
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
fn gate_coverage_executes_the_two_disjoint_module_families_once() {
    let flake = committed_flake();
    let files = gate_test_files(&flake).unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(files, ["tests/test_gate*.py", "tests/test_heavy_lock*.py"]);
    let root = psiv_testkit::repo_root();
    assert!(root.join("tests/test_gate.py").is_file());
    // A gate module that loads the lock suites would run them twice under
    // both discovery and the two explicit globs, regardless of its name.
    for entry in fs::read_dir(root.join("tests")).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy();
        if name.starts_with("test_gate") && name.ends_with(".py") {
            let code = fs::read_to_string(&path).unwrap();
            assert!(
                !(code.contains("def load_tests(") && code.contains("tests.test_heavy_lock")),
                "duplicate lock suite loader in {name}"
            );
        }
    }
}

#[test]
fn gate_coverage_rejects_an_omitted_family_and_double_execution() {
    let shared = r#"${lib.concatStringsSep " " gateTests}"#;
    let fixture = |cmd: &str| {
        format!(
            r#"
       gateTests = [ "tests/test_gate*.py" "tests/test_heavy_lock*.py" ];
       gate-tests = pkgs.runCommand "gate" {{ passthru.testFiles = gateTests; }} ''
         shopt -s nullglob
         python3 -m unittest {cmd}
       '';"#
        )
    };
    let valid = fixture(shared);
    assert_eq!(
        gate_test_files(&valid).unwrap(),
        ["tests/test_gate*.py", "tests/test_heavy_lock*.py"]
    );
    for bad in [
        fixture("tests/test_gate*.py"),
        fixture(&format!("{shared} tests/test_heavy_lock.py")),
        fixture(&format!("{shared}\n         python3 -m unittest {shared}")),
        fixture(r#"${lib.concatStringsSep " " platformTests}"#),
        valid.replace("shopt -s nullglob", "# shopt -s nullglob"),
        valid.replace(
            "passthru.testFiles = gateTests",
            "passthru.testFiles = platformTests",
        ),
    ] {
        assert!(gate_test_files(&bad).is_err(), "{bad}");
    }
}
