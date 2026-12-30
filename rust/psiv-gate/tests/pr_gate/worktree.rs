//! Trusted pinned-main ODB archive, Cargo bootstrap, env scrubbing, build-dir
//! cleanup, and mid-build signal tests for `psiv-gate pr-gate`.

use super::support::{
    MAIN_GATE_SPEC_PATH, POISONED_CANDIDATE_SPEC, POISONED_INPUTS_SPEC, RunOpts, STEP_TIMEOUT,
    ScratchRepo, alive, git, wait_child_bounded, wait_for, which_in_path,
};
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use serde_json::{Value, json};
use std::fs::{self, OpenOptions};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;

fn assert_no_build_dirs_left(repo: &ScratchRepo) {
    let left: Vec<_> = fs::read_dir(&repo.isolated_tmp)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("pr-gate-main-"))
        .map(|e| e.path())
        .collect();
    assert!(left.is_empty(), "temporary build dir leaked: {left:?}");
}

#[test]
fn isolated_candidate_worktree_and_dirty_wrong_branch_main_use_pinned_odb() {
    let repo = ScratchRepo::new("pr-gate-odb-isolated");
    let candidate_wt = repo.tmp.join("candidate-wt");
    git(
        &repo.repo,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            &candidate_wt.to_string_lossy(),
            &repo.head,
        ],
    );
    git(
        &repo.repo,
        &["checkout", "-q", "-b", "other-branch", &repo.head],
    );
    fs::write(
        repo.repo.join(MAIN_GATE_SPEC_PATH),
        "{\"tag\":\"dirty-main-working-tree\",\"mode\":\"build_fail\"}\n",
    )
    .unwrap();
    fs::create_dir_all(repo.repo.join("rust/psiv-gate/src")).unwrap();
    fs::write(
        repo.repo.join("rust/psiv-gate/src/worktree.rs"),
        "poisoned\n",
    )
    .unwrap();
    fs::write(
        candidate_wt.join(MAIN_GATE_SPEC_PATH),
        POISONED_CANDIDATE_SPEC,
    )
    .unwrap();

    let poisoned_target = repo.tmp.join("poisoned-target");
    let poisoned_target_str = poisoned_target.to_string_lossy().into_owned();
    let (code, said, output) = repo.run_pr_gate(
        &repo.gate(json!({"missing": []})),
        RunOpts {
            cwd: Some(&candidate_wt),
            env: &[("CARGO_TARGET_DIR", &poisoned_target_str)],
            ..Default::default()
        },
    );
    assert_eq!(code, 0, "{output}");
    assert_eq!(
        repo.ran().unwrap(),
        json!({"cwd": repo.gate_dir.to_string_lossy(), "head": repo.head})
    );

    let cargo_calls = repo.cargo_calls();
    assert_eq!(cargo_calls.len(), 1, "{cargo_calls:?}");
    let call = &cargo_calls[0];
    assert_eq!(call["tag"], json!("trusted-main-v1"));
    assert_eq!(call["rev"], json!(repo.main_sha));
    let src_dir = Path::new(call["cwd"].as_str().unwrap());
    let target_dir = Path::new(call["target_dir"].as_str().unwrap());
    assert_eq!(src_dir.parent(), target_dir.parent());
    assert_ne!(src_dir, candidate_wt);
    assert_ne!(src_dir, repo.repo);
    assert_ne!(target_dir, poisoned_target);

    let wt_calls = repo.worktree_calls();
    let li_calls = repo.local_inputs_calls();
    assert_eq!(wt_calls.len(), 1, "{wt_calls:?}");
    assert_eq!(li_calls.len(), 1, "{li_calls:?}");
    assert_eq!(wt_calls[0]["tag"], json!("trusted-main-v1"));
    assert_eq!(wt_calls[0]["rev"], json!(repo.main_sha));
    assert_eq!(
        wt_calls[0]["argv"],
        json!(["worktree", repo.gate_dir.to_string_lossy(), repo.head])
    );
    assert_eq!(wt_calls[0]["build_dir_exists"], json!(true));
    assert_eq!(li_calls[0]["tag"], json!("trusted-main-v1"));
    assert_eq!(li_calls[0]["rev"], json!(repo.main_sha));
    assert_eq!(li_calls[0]["argv"], json!(["local-inputs", "link"]));
    assert_eq!(
        Path::new(li_calls[0]["cwd"].as_str().unwrap()),
        repo.gate_dir
    );
    assert_eq!(li_calls[0]["exe"], wt_calls[0]["exe"]);
    assert_eq!(li_calls[0]["build_dir_exists"], json!(true));
    assert!(!Path::new(wt_calls[0]["build_dir"].as_str().unwrap()).exists());
    assert_no_build_dirs_left(&repo);
    assert!(said.unwrap().contains(": passed, in "));
}

#[test]
fn ignores_and_scrubs_inherited_binary_overrides() {
    let repo = ScratchRepo::new("pr-gate-scrub-env");
    let poison_hit = repo.tmp.join("poison-hit");
    let poison_bin = repo.tmp.join("poison-gate");
    fs::write(
        &poison_bin,
        format!("#!/bin/sh\necho hit > '{}'\nexit 9\n", poison_hit.display()),
    )
    .unwrap();
    fs::set_permissions(&poison_bin, fs::Permissions::from_mode(0o755)).unwrap();
    let poison_str = poison_bin.to_string_lossy().into_owned();
    let env_out = repo.tmp.join("env-out.json");
    let env_out_str = env_out.to_string_lossy().into_owned();

    let (code, said, output) = repo.run_pr_gate(
        &repo.gate(json!({"missing": [], "env_out": env_out_str})),
        RunOpts {
            env: &[
                ("PSIV_GATE_BINARY", &poison_str),
                ("PSIV_MAIN_GATE_BINARY", &poison_str),
                ("PSIV_NATIVE_VERIFY_BINARY", &poison_str),
                ("PSIV_SCENE_LOADS_BINARY", &poison_str),
            ],
            ..Default::default()
        },
    );
    assert_eq!(code, 0, "{output}");
    assert!(!poison_hit.exists());
    assert_eq!(
        repo.cargo_calls().last().unwrap()["leaked_binary_env"],
        json!({})
    );
    assert_eq!(
        repo.worktree_calls().last().unwrap()["leaked_binary_env"],
        json!({})
    );
    assert_eq!(
        repo.local_inputs_calls().last().unwrap()["leaked_binary_env"],
        json!({})
    );
    let gate_env: Value = serde_json::from_str(&fs::read_to_string(&env_out).unwrap()).unwrap();
    assert_eq!(gate_env["binary_env"], json!({}));
    assert_eq!(gate_env["has_receipt_env"], json!(true));
    assert_no_build_dirs_left(&repo);
    assert!(said.unwrap().contains(": passed, in "));
}

#[test]
fn missing_or_failing_cargo_or_bad_binary_exits_126_and_cleans_build_dir() {
    let repo = ScratchRepo::new("pr-gate-bad-cargo");
    let bare = repo.tmp.join("bare-no-cargo");
    fs::create_dir(&bare).unwrap();
    symlink(&repo.real_git, bare.join("git")).unwrap();
    symlink(which_in_path("tar").expect("tar in PATH"), bare.join("tar")).unwrap();
    symlink(repo.bin.join("systemd-run"), bare.join("systemd-run")).unwrap();
    symlink(repo.bin.join("systemctl"), bare.join("systemctl")).unwrap();
    let bare_str = bare.to_string_lossy().into_owned();

    let cases: [(&str, (&str, &str), &str); 5] = [
        ("missing-cargo", ("PATH", &bare_str), "couldn't be built"),
        ("cargo-fails", ("FAKE_CARGO_FAIL", "1"), "couldn't be built"),
        (
            "missing-exe",
            ("FAKE_CARGO_BAD_BIN", "missing"),
            "missing its executable",
        ),
        (
            "symlink-exe",
            ("FAKE_CARGO_BAD_BIN", "symlink"),
            "is a symlink",
        ),
        (
            "nonexec-exe",
            ("FAKE_CARGO_BAD_BIN", "nonexec"),
            "isn't executable",
        ),
    ];
    for (label, env_pair, words) in cases {
        let (code, said, output) = repo.run_pr_gate(
            &repo.gate(json!({"missing": []})),
            RunOpts {
                env: &[env_pair],
                ..Default::default()
            },
        );
        assert_eq!(code, 126, "{label}: {output}");
        let said = said.unwrap();
        assert!(said.contains("it couldn't run:"), "{label}: {said}");
        assert!(said.contains(words), "{label}: {said}");
        assert!(repo.ran().is_none(), "{label}");
        assert_no_build_dirs_left(&repo);
    }
}

#[test]
fn stop_during_cargo_build_stops_scope_cleans_build_dir_and_releases_lock() {
    let repo = ScratchRepo::new("pr-gate-stop-cargo");
    let cargo_pid = repo.tmp.join("cargo-pid");
    let cargo_child = repo.tmp.join("cargo-child");
    let cargo_hold = repo.tmp.join("cargo-hold");
    let hold_str = cargo_hold.to_string_lossy().into_owned();
    let pid_str = cargo_pid.to_string_lossy().into_owned();
    let child_str = cargo_child.to_string_lossy().into_owned();

    let process = repo.start(
        &repo.gate(json!({"missing": []})),
        RunOpts {
            env: &[
                ("FAKE_CARGO_HOLD", &hold_str),
                ("FAKE_CARGO_PID", &pid_str),
                ("FAKE_CARGO_CHILD", &child_str),
            ],
            ..Default::default()
        },
    );
    wait_for(&cargo_pid);
    wait_for(&cargo_child);
    let pids: [i32; 2] = [
        fs::read_to_string(&cargo_pid)
            .unwrap()
            .trim()
            .parse()
            .unwrap(),
        fs::read_to_string(&cargo_child)
            .unwrap()
            .trim()
            .parse()
            .unwrap(),
    ];
    kill(Pid::from_raw(process.id() as i32), Signal::SIGTERM).unwrap();
    let (code, out) = wait_child_bounded(process, STEP_TIMEOUT);
    assert_eq!(code, 128 + Signal::SIGTERM as i32, "{out}");
    assert!(pids.iter().all(|&pid| !alive(pid)), "{pids:?}");
    assert!(repo.ran().is_none());
    assert_no_build_dirs_left(&repo);
    let lock = OpenOptions::new()
        .create(true)
        .append(true)
        .open(repo.tmp.join("gate.lock"))
        .unwrap();
    lock.try_lock().expect("lock must be released");
    lock.unlock().unwrap();
    assert!(
        fs::read_to_string(&repo.summary_file)
            .unwrap()
            .contains("stopped by signal 15")
    );
}

#[test]
fn poisoned_main_odb_binary_failure_fails_before_gate_with_exit_1() {
    let repo = ScratchRepo::new("pr-gate-poison-odb");
    repo.advance_main(MAIN_GATE_SPEC_PATH, POISONED_CANDIDATE_SPEC);
    let (code, said, output) =
        repo.run_pr_gate(&repo.gate(json!({"missing": []})), RunOpts::default());
    assert_eq!(code, 1, "{output}");
    assert!(
        said.unwrap()
            .contains("failed before it ran: the gate's worktree couldn't be prepared")
    );
    assert!(repo.ran().is_none());
    assert_no_build_dirs_left(&repo);
}

#[test]
fn signal_during_worktree_preparation_does_not_blame_the_commit() {
    let repo = ScratchRepo::new("pr-gate-wt-signal");
    repo.advance_main(
        MAIN_GATE_SPEC_PATH,
        "{\"tag\":\"worker\",\"mode\":\"worktree_signal\"}\n",
    );
    let (code, said, output) =
        repo.run_pr_gate(&repo.gate(json!({"missing": []})), RunOpts::default());
    assert_eq!(code, 128 + Signal::SIGTERM as i32, "{output}");
    assert!(said.unwrap().contains("stopped by signal 15"));
    assert!(repo.ran().is_none());
    assert_no_build_dirs_left(&repo);
}

#[test]
fn local_inputs_step_failure_and_126_exit_clean_build_dir() {
    let repo = ScratchRepo::new("pr-gate-inputs-fail");
    let (code, said, output) = repo.run_pr_gate(
        &repo.gate(json!({"missing": []})),
        RunOpts {
            env: &[("PR_GATE_TEST_INPUTS", "126")],
            ..Default::default()
        },
    );
    assert_eq!(code, 126, "{output}");
    let said = said.unwrap();
    assert!(said.contains("it couldn't run:"), "{said}");
    assert!(said.contains("couldn't run (exit 126)"), "{said}");
    assert!(repo.ran().is_none());
    assert_no_build_dirs_left(&repo);

    let moved = repo.advance_main(MAIN_GATE_SPEC_PATH, POISONED_INPUTS_SPEC);
    let (code, said, output) = repo.run_pr_gate(
        &repo.gate(json!({"missing": []})),
        RunOpts {
            commit: Some(&moved),
            ..Default::default()
        },
    );
    assert_eq!(code, 1, "{output}");
    assert!(
        said.unwrap()
            .contains("failed before it ran: the local inputs couldn't be prepared")
    );
    assert!(repo.ran().is_none());
    assert_no_build_dirs_left(&repo);
}
