use std::io::Write;
use std::process::{Command, Stdio};

#[test]
fn malformed_json_exits_two_and_emits_an_error_object() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_psiv-native-verify"))
        .arg("memory")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"{broken").unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    let response: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        response["error"]
            .as_str()
            .unwrap()
            .contains("invalid memory policy JSON")
    );
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("invalid memory policy JSON"),
        "the error also reaches stderr"
    );
}

#[test]
fn unknown_cli_mode_exits_two_with_usage() {
    let output = Command::new(env!("CARGO_BIN_EXE_psiv-native-verify"))
        .arg("bogus")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("usage: psiv-native-verify [memory]"));
}

#[test]
fn identity_matches_current_build_input_contents() {
    let memory_id =
        psiv_native_verify::memory_verdict::evaluate(serde_json::json!({"operation": "identity"}));
    let mut child = Command::new(env!("CARGO_BIN_EXE_psiv-native-verify"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(br#"{"operation":"identity"}"#)
        .unwrap();
    let cli_output = child.wait_with_output().unwrap();
    assert!(cli_output.status.success());
    let native_id: serde_json::Value = serde_json::from_slice(&cli_output.stdout).unwrap();
    assert_eq!(memory_id, native_id);

    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for (name, contents) in memory_id.as_object().expect("build identity") {
        assert_eq!(
            contents.as_str().expect("source text"),
            std::fs::read_to_string(root.join(name)).expect("current build input"),
            "{name}"
        );
    }
    assert_eq!(memory_id.as_object().unwrap().len(), 10);
}
