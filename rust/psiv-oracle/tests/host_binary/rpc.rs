//! Verdict tests for `psiv-oracle rpc` JSON transport and CWD repository root
//! discovery (for packaged Nix and prebuilt helper invocations).
#![forbid(unsafe_code)]

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use psiv_oracle::host_binary::{NO_REBUILD_ENV, repo_root_from, source_fingerprint};
use serde_json::{Value, json};

use super::{BIN_EXE, SyntheticTree};

fn repo(tag: &str) -> SyntheticTree {
    let tree = SyntheticTree::new(tag);
    fs::create_dir_all(tree.root.join("rust")).expect("mkdir rust");
    fs::write(tree.root.join("rust/Cargo.toml"), "[workspace]\n").expect("write Cargo.toml");
    tree
}

fn call_rpc(payload: &str, cwd: &Path, env: &[(&str, Option<&str>)]) -> Output {
    let mut cmd = Command::new(BIN_EXE);
    cmd.arg("rpc")
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (key, value) in env {
        match value {
            Some(v) => {
                cmd.env(key, v);
            }
            None => {
                cmd.env_remove(key);
            }
        }
    }
    let mut child = cmd.spawn().expect("spawn psiv-oracle rpc");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(payload.as_bytes())
        .expect("write payload");
    child.wait_with_output().expect("wait psiv-oracle rpc")
}

#[test]
fn rpc_ensure_build_and_fingerprint_round_trip() {
    let repo = repo("rpc-roundtrip");
    let cc = repo.compiler(None);
    let want = source_fingerprint(&repo.host_dir).expect("fingerprint");

    // 1. fingerprint
    let fp_req = json!({
        "operation": "fingerprint",
        "host_dir": repo.host_dir,
        "repo_root": repo.root,
    });
    let fp_out = call_rpc(&fp_req.to_string(), &repo.root, &[(NO_REBUILD_ENV, None)]);
    assert!(
        fp_out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&fp_out.stderr)
    );
    let fp_json: Value = serde_json::from_slice(&fp_out.stdout).expect("fp json");
    assert_eq!(fp_json["fingerprint"], want.as_str());

    // 2. build
    let build_req = json!({
        "operation": "build",
        "binary": repo.binary,
        "host_dir": repo.host_dir,
        "cc": cc,
        "repo_root": repo.root,
    });
    let build_out = call_rpc(
        &build_req.to_string(),
        &repo.root,
        &[(NO_REBUILD_ENV, None)],
    );
    assert!(
        build_out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&build_out.stderr)
    );
    let build_json: Value = serde_json::from_slice(&build_out.stdout).expect("build json");
    assert_eq!(build_json["binary"], repo.binary.to_string_lossy().as_ref());
    assert_eq!(build_json["fingerprint"], want.as_str());
    assert_eq!(build_json["source_count"], super::SOURCES.len());
    assert!(
        build_json["summary"]
            .as_str()
            .expect("summary str")
            .contains(&format!("build-id {want}"))
    );

    // 3. ensure on fresh host returns path + build_id
    let ensure_req = json!({
        "operation": "ensure",
        "binary": repo.binary,
        "host_dir": repo.host_dir,
        "cc": cc,
        "repo_root": repo.root,
    });
    let ensure_out = call_rpc(
        &ensure_req.to_string(),
        &repo.root,
        &[(NO_REBUILD_ENV, None)],
    );
    assert!(
        ensure_out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&ensure_out.stderr)
    );
    let ensure_json: Value = serde_json::from_slice(&ensure_out.stdout).expect("ensure json");
    assert_eq!(ensure_json["path"], repo.binary.to_string_lossy().as_ref());
    assert_eq!(ensure_json["build_id"], want.as_str());
}

#[test]
fn rpc_refuses_stale_host_via_flag_and_env_with_structured_error() {
    let repo = repo("rpc-stale");
    let cc = repo.compiler(None);
    let want = source_fingerprint(&repo.host_dir).expect("fingerprint");

    // Stale refusal via request flag `no_rebuild: true`
    let req_flag = json!({
        "operation": "ensure",
        "binary": repo.binary,
        "host_dir": repo.host_dir,
        "cc": cc,
        "repo_root": repo.root,
        "no_rebuild": true,
    });
    let out_flag = call_rpc(&req_flag.to_string(), &repo.root, &[(NO_REBUILD_ENV, None)]);
    assert_eq!(out_flag.status.code(), Some(1));
    let body: Value = serde_json::from_slice(&out_flag.stdout).expect("error json");
    assert_eq!(body["kind"], "stale_host");
    assert!(
        body["error"]
            .as_str()
            .expect("error")
            .contains(want.as_str())
    );
    assert!(!repo.binary.exists());

    // Stale refusal via PSIV_ORACLE_NO_REBUILD=1
    let req_env = json!({
        "operation": "ensure",
        "binary": repo.binary,
        "host_dir": repo.host_dir,
        "cc": cc,
        "repo_root": repo.root,
    });
    let out_env = call_rpc(
        &req_env.to_string(),
        &repo.root,
        &[(NO_REBUILD_ENV, Some("1"))],
    );
    assert_eq!(out_env.status.code(), Some(1));
    let body_env: Value = serde_json::from_slice(&out_env.stdout).expect("error json");
    assert_eq!(body_env["kind"], "stale_host");
    assert!(
        body_env["error"]
            .as_str()
            .expect("error")
            .contains(NO_REBUILD_ENV)
    );
    assert!(!repo.binary.exists());
}

#[test]
fn rpc_rejects_malformed_json_unknown_fields_and_extra_cli_args() {
    let repo = repo("rpc-invalid");

    for payload in [
        "not json",
        "{}",
        r#"{"operation":"unknown"}"#,
        r#"{"operation":"fingerprint","unexpected_field":1}"#,
    ] {
        let out = call_rpc(payload, &repo.root, &[]);
        assert_eq!(
            out.status.code(),
            Some(2),
            "payload={payload} stdout={}",
            String::from_utf8_lossy(&out.stdout)
        );
        let body: Value = serde_json::from_slice(&out.stdout).expect("structured error json");
        assert_eq!(body["kind"], "invalid_request");
        assert!(!body["error"].as_str().expect("error").is_empty());
    }

    let extra = Command::new(BIN_EXE)
        .args(["rpc", "--unexpected"])
        .current_dir(&repo.root)
        .output()
        .expect("run rpc with extra arg");
    assert_eq!(extra.status.code(), Some(2));
    let body: Value = serde_json::from_slice(&extra.stdout).expect("structured error json");
    assert_eq!(body["kind"], "invalid_request");
}

#[test]
fn cwd_repo_root_discovery_overrides_compile_time_manifest_dir() {
    let repo = repo("rpc-cwd-root");
    let expected = source_fingerprint(&repo.host_dir).expect("synthetic fingerprint");
    let nested = repo.root.join("oracle").join("host");

    assert_eq!(
        repo_root_from(&nested),
        Some(fs::canonicalize(&repo.root).expect("canon"))
    );

    // Invoke CLI `fingerprint` from nested dir without --repo-root or --host-dir.
    let cli_out = Command::new(BIN_EXE)
        .arg("fingerprint")
        .current_dir(&nested)
        .output()
        .expect("run fingerprint");
    assert!(
        cli_out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&cli_out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&cli_out.stdout).trim(),
        expected.as_str()
    );

    // Invoke `rpc` fingerprint from nested dir without repo_root or host_dir.
    let rpc_out = call_rpc(r#"{"operation":"fingerprint"}"#, &nested, &[]);
    assert!(
        rpc_out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&rpc_out.stderr)
    );
    let body: Value = serde_json::from_slice(&rpc_out.stdout).expect("rpc json");
    assert_eq!(body["fingerprint"], expected.as_str());
}
