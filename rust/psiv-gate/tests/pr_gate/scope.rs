//! Clean-pass formatting, receipt attribution, and live user-systemd unit
//! escape tests for `psiv-gate pr-gate`.

use super::support::{EXE, RunOpts, ScratchRepo, git, wait_for, which_in_path, write_helper_shim};
use serde_json::{Value, json};
use std::env;
use std::fs;
use std::process::Command;

#[test]
fn a_full_clean_complete_pass_passes_at_the_commit_in_the_kept_worktree() {
    let repo = ScratchRepo::new("pr-gate-clean-pass");
    let commands = json!([
        {
            "command": "cargo fmt --manifest-path rust/Cargo.toml --all --check",
            "exit_code": 0,
            "duration_s": 300.4,
            "counts": {"tests_run": 812, "failures": 0, "errors": 0, "skipped": 3, "status": "OK"},
        },
        {
            "command": "cargo test --manifest-path rust/Cargo.toml --workspace",
            "exit_code": 0,
            "duration_s": 61,
            "counts": {"passed": 1204, "failed": 0, "ignored": 2, "suites": 40},
        },
    ]);
    let (code, said, output) = repo.run_pr_gate(
        &repo.gate(json!({"commands": commands, "missing": []})),
        RunOpts::default(),
    );
    assert_eq!(code, 0, "{output}");
    assert_eq!(
        repo.ran().unwrap(),
        json!({"cwd": repo.gate_dir.to_string_lossy(), "head": repo.head})
    );
    assert!(repo.tmp.join("gate.lock").is_file());
    let said = said.unwrap();
    assert_eq!(
        said.lines().next().unwrap(),
        format!("**Full gate on {}: passed, in 12m 34s.**", &repo.head[..12])
    );
    assert!(
        said.contains(
            "| `cargo fmt --manifest-path rust/Cargo.toml --all --check` | 0 | 5m 00s \
             | 812 run, 0 failed, 0 errors, 3 skipped |"
        ),
        "{said}"
    );
    assert!(
        said.contains(
            "| `cargo test --manifest-path rust/Cargo.toml --workspace` | 0 | 1m 01s \
             | 1204 passed, 0 failed, 2 ignored |"
        ),
        "{said}"
    );
}

#[test]
fn the_next_commit_moves_the_same_worktree() {
    let repo = ScratchRepo::new("pr-gate-next-commit");
    assert_eq!(
        repo.run_pr_gate(&repo.gate(json!({"missing": []})), RunOpts::default())
            .0,
        0
    );
    fs::write(repo.repo.join("change.txt"), "the next head\n").unwrap();
    git(&repo.repo, &["commit", "-q", "-am", "next"]);
    let nxt = git(&repo.repo, &["rev-parse", "HEAD"]);
    let (code, _said, output) = repo.run_pr_gate(
        &repo.gate(json!({"missing": []})),
        RunOpts {
            commit: Some(&nxt),
            ..Default::default()
        },
    );
    assert_eq!(code, 0, "{output}");
    assert_eq!(
        repo.ran().unwrap(),
        json!({"cwd": repo.gate_dir.to_string_lossy(), "head": nxt})
    );
}

#[test]
fn a_short_commit_is_judged_by_its_full_sha() {
    let repo = ScratchRepo::new("pr-gate-short-sha");
    let short = &repo.head[..10];
    let (code, _said, output) = repo.run_pr_gate(
        &repo.gate(json!({"missing": []})),
        RunOpts {
            commit: Some(short),
            ..Default::default()
        },
    );
    assert_eq!(code, 0, "{output}");
}

fn passing_receipt() -> Value {
    json!({
        "dirty": false,
        "tier": "full",
        "duration_s": 1,
        "exit_code": 0,
        "missing_inputs": [],
        "commands": [],
    })
}

fn failing_receipt() -> Value {
    json!({
        "dirty": false,
        "tier": "fast",
        "duration_s": 1,
        "exit_code": 1,
        "missing_inputs": [],
        "commands": [{"command": "x", "exit_code": 1, "duration_s": 1, "counts": {}}],
    })
}

fn plant_receipt(repo: &ScratchRepo, name: &str, mut receipt: Value) {
    receipt
        .as_object_mut()
        .unwrap()
        .insert("candidate_sha".into(), json!(repo.head));
    let out = repo.repo.join("build/gate").join(name);
    fs::create_dir_all(&out).unwrap();
    fs::write(out.join("receipt.json"), receipt.to_string()).unwrap();
}

#[test]
fn receipt_attribution_ignores_earlier_concurrent_and_unasked_receipts() {
    // 1. Earlier passing receipt never counts.
    let repo = ScratchRepo::new("pr-gate-attrib-earlier");
    plant_receipt(
        &repo,
        &format!("29991231T235959Z-{}", &repo.head[..7]),
        passing_receipt(),
    );
    let (code, said, output) =
        repo.run_pr_gate(&repo.gate(json!({"write": false})), RunOpts::default());
    assert_eq!(code, 1, "{output}");
    assert!(said.unwrap().contains("wrote no receipt"));

    // 2. Concurrent failing receipt never counts.
    let repo = ScratchRepo::new("pr-gate-attrib-fail-other");
    let others = json!([{
        "name": format!("29991231T235959Z-{}-fast", &repo.head[..7]),
        "receipt": failing_receipt(),
    }]);
    let (code, _said, output) = repo.run_pr_gate(
        &repo.gate(json!({"missing": [], "others": others})),
        RunOpts::default(),
    );
    assert_eq!(code, 0, "{output}");

    // 3. Concurrent passing receipt never counts when our gate wrote none.
    let repo = ScratchRepo::new("pr-gate-attrib-pass-other");
    let others = json!([{
        "name": format!("29991231T235959Z-{}", &repo.head[..7]),
        "receipt": passing_receipt(),
    }]);
    let (code, _said, output) = repo.run_pr_gate(
        &repo.gate(json!({"missing": [], "write": false, "others": others})),
        RunOpts::default(),
    );
    assert_eq!(code, 1, "{output}");

    // 4. Old gate ignoring PSIV_GATE_RECEIPT fails and names main merge requirement.
    let repo = ScratchRepo::new("pr-gate-attrib-old");
    let (code, said, output) = repo.run_pr_gate(
        &repo.gate(json!({"missing": [], "old": true})),
        RunOpts::default(),
    );
    assert_eq!(code, 1, "{output}");
    assert!(said.unwrap().contains("needs main merged in"));
}

#[test]
fn a_step_runs_from_a_user_unit_whose_name_has_escapes() {
    if which_in_path("systemd-run").is_none() || which_in_path("systemctl").is_none() {
        return;
    }
    let has_manager = Command::new("systemctl")
        .args(["--user", "show-environment"])
        .output()
        .is_ok_and(|o| o.status.success());
    if !has_manager {
        return;
    }

    let repo = ScratchRepo::new("pr-gate-live-unit");
    let tag = format!("psiv-test-pr-gate-{}", std::process::id());
    let caller = format!(r"{tag}\x2dcaller.service");
    let result_path = repo.tmp.join("result.json");
    let caller_sh = repo.tmp.join("live-caller");
    write_helper_shim(&caller_sh, "live-unit-caller", &[]);

    // Only stand in for `cargo` so real `systemd-run`, `systemctl`, `git`, and `tar` run.
    let cargo_only = repo.tmp.join("cargo-only-bin");
    fs::create_dir(&cargo_only).unwrap();
    write_helper_shim(&cargo_only.join("cargo"), "cargo", &[]);
    let old_path = env::var_os("PATH").unwrap_or_default();
    let live_path =
        env::join_paths(std::iter::once(cargo_only).chain(env::split_paths(&old_path))).unwrap();

    let gate_cmd = repo.gate(json!({"missing": []}));
    let mut cmd = Command::new("systemd-run");
    cmd.args([
        "--user",
        "--quiet",
        "--collect",
        &format!("--unit={caller}"),
        &format!("--working-directory={}", repo.repo.display()),
        &format!("--setenv=PATH={}", live_path.to_string_lossy()),
        &format!("--setenv=TMPDIR={}", repo.isolated_tmp.display()),
        &format!("--setenv=FAKE_REAL_GIT={}", repo.real_git.display()),
    ]);
    if let Ok(xdg) = env::var("XDG_RUNTIME_DIR") {
        cmd.arg(format!("--setenv=XDG_RUNTIME_DIR={xdg}"));
    }
    cmd.arg("--")
        .arg(&caller_sh)
        .arg(&result_path)
        .arg(EXE)
        .arg(&repo.repo)
        .arg(&repo.gate_dir)
        .arg(&repo.head)
        .arg(&repo.summary_file)
        .arg(&gate_cmd[0])
        .arg(&gate_cmd[1])
        .arg(&tag);
    let started = cmd.output().expect("start live escaped user unit");
    assert!(
        started.status.success(),
        "{}",
        String::from_utf8_lossy(&started.stderr)
    );
    wait_for(&result_path);
    let _ = Command::new("systemctl")
        .args(["--user", "stop", &caller])
        .output();

    let said: Value = serde_json::from_str(&fs::read_to_string(&result_path).unwrap()).unwrap();
    assert_eq!(said["unit"], json!(caller));
    assert_eq!(said["step_code"], json!(0), "{said}");
    assert_ne!(said["raw_code"], json!(0), "{said}");
    assert!(
        said["raw_err"].as_str().unwrap_or("").contains("not found"),
        "{said}"
    );
}
