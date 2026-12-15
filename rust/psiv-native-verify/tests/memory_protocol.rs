use std::io::Write;
use std::process::{Command, Stdio};

fn run_stdin(input: &[u8]) -> std::process::Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_psiv-native-verify"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn malformed_json_exits_nonzero_and_emits_an_error_object() {
    let output = run_stdin(b"{broken");
    assert_eq!(output.status.code(), Some(1));
    let response: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        response["error"]
            .as_str()
            .is_some_and(|message| !message.is_empty()),
        "{response}"
    );
}

#[test]
fn unknown_or_retired_cli_mode_exits_two_with_usage() {
    for arg in ["bogus", "memory"] {
        let output = Command::new(env!("CARGO_BIN_EXE_psiv-native-verify"))
            .arg(arg)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{arg}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("usage: psiv-native-verify"),
            "{arg}: {stderr}"
        );
        assert!(!stderr.contains("[memory]"), "{arg}: {stderr}");
    }
}

#[test]
fn identity_matches_current_build_input_contents() {
    let library_id = psiv_native_verify::identity::build_inputs();
    let cli_output = run_stdin(br#"{"operation":"identity"}"#);
    assert!(cli_output.status.success());
    let native_id: serde_json::Value = serde_json::from_slice(&cli_output.stdout).unwrap();
    assert_eq!(library_id, native_id);

    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let inputs = library_id.as_object().expect("build identity");
    let manifest = include_str!("../build-inputs.txt");
    assert!(inputs.keys().map(String::as_str).eq(manifest.lines()));
    for (name, digest) in inputs {
        let bytes = std::fs::read(root.join(name)).expect("current build input");
        assert_eq!(digest, &psiv_native_verify::sha256(&bytes), "{name}");
    }
    // The full production module graph and embeds are checked in psiv-gate's
    // production_embeds suite. These direct controls run on every platform.
    for name in [
        "rust/Cargo.toml",
        "rust/Cargo.lock",
        "rust-toolchain.toml",
        "rust/psiv-native-verify/Cargo.toml",
        "rust/psiv-native-verify/build.rs",
        "rust/psiv-native-verify/build-inputs.txt",
        "tools/certify_flags.json",
        "rust/psiv-compare/src/lib.rs",
        "rust/psiv-gate/src/supervise.rs",
        "rust/psiv-exit-leaks/src/lib.rs",
        "rust/psiv-oracle/src/host_binary/launch.rs",
    ] {
        assert!(inputs.contains_key(name), "missing {name}");
    }
    // Retired JSON operations are refused by the stdin bridge.
    for retired in [
        br#"{"operation":"prepare"}"#.as_slice(),
        br#"{"operation":"finalize"}"#,
        br#"{"operation":"zema"}"#,
    ] {
        let output = run_stdin(retired);
        assert_eq!(output.status.code(), Some(1));
        let response: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(response["error"], "unknown native verification operation");
    }
}

#[test]
fn subcommand_usage_errors_exit_two_and_help_exits_zero() {
    let help = Command::new(env!("CARGO_BIN_EXE_psiv-native-verify"))
        .arg("--help")
        .output()
        .unwrap();
    assert!(help.status.success());
    assert!(String::from_utf8_lossy(&help.stdout).contains("usage: psiv-native-verify"));

    for args in [
        ["alarm"].as_slice(),
        &["alarm", "a", "b"],
        &["zema"],
        &["zema", "dir-only"],
        &["zema", "--pack", "pack-only"],
        &["order"],
        &["order", "--source", "a"],
        &["order", "--unknown", "x"],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_psiv-native-verify"))
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("usage: psiv-native-verify"),
            "{args:?}"
        );
    }
}
