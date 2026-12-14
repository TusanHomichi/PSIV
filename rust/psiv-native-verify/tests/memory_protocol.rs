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
    for (name, contents) in library_id.as_object().expect("build identity") {
        assert_eq!(
            contents.as_str().expect("source text"),
            std::fs::read_to_string(root.join(name)).expect("current build input"),
            "{name}"
        );
    }
    let mut expected = std::collections::BTreeSet::from([
        root.join("rust/Cargo.toml"),
        root.join("rust/Cargo.lock"),
        root.join("rust-toolchain.toml"),
        root.join("rust/psiv-native-verify/Cargo.toml"),
        root.join("tools/certify_flags.json"),
    ]);
    let mut pending = vec![root.join("rust/psiv-native-verify/src")];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
            } else if path.extension().is_some_and(|ext| ext == "rs")
                && path.file_name().unwrap() != "tests.rs"
            {
                expected.insert(path);
            }
        }
    }
    let inputs = library_id
        .as_object()
        .unwrap()
        .keys()
        .map(|name| root.join(name))
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        inputs, expected,
        "verifier identity must cover exactly its production build inputs"
    );

    let python_glue = root.join("tools/native_verifier.py");
    if python_glue.is_file() {
        let glue_text = std::fs::read_to_string(&python_glue).unwrap();
        let inputs_block = glue_text
            .split_once("INPUTS = (")
            .and_then(|(_, rest)| rest.split_once(')'))
            .expect("INPUTS tuple in tools/native_verifier.py")
            .0;
        let py_inputs: std::collections::BTreeSet<String> = inputs_block
            .split('"')
            .skip(1)
            .step_by(2)
            .map(str::to_owned)
            .collect();
        let rust_keys: std::collections::BTreeSet<String> =
            library_id.as_object().unwrap().keys().cloned().collect();
        assert_eq!(
            py_inputs, rust_keys,
            "tools/native_verifier.py INPUTS must match identity::build_inputs()"
        );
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
