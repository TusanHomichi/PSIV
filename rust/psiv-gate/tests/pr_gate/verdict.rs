//! Verdict, behind-main merge, and leak-free Markdown summary tests for
//! `psiv-gate pr-gate`.

use super::support::{
    MAIN_GATE_SPEC_PATH, POISONED_CANDIDATE_SPEC, RunOpts, STEP_TIMEOUT, ScratchRepo, git,
    wait_child_bounded,
};
use serde_json::{Value, json};
use std::fs::{self, OpenOptions};
use std::path::Path;
use std::process::Command;

fn main_moves_while_waiting(repo: &ScratchRepo, commit: &str) -> (i32, String, String) {
    let lock = OpenOptions::new()
        .create(true)
        .append(true)
        .open(repo.tmp.join("gate.lock"))
        .unwrap();
    lock.lock().unwrap();
    let gate = repo.gate(json!({"missing": []}));
    let (child, printed) = repo.start_at_lock(
        &gate,
        RunOpts {
            commit: Some(commit),
            ..Default::default()
        },
    );
    repo.advance_main(MAIN_GATE_SPEC_PATH, POISONED_CANDIDATE_SPEC);
    lock.unlock().unwrap();
    let (code, rest) = wait_child_bounded(child, STEP_TIMEOUT);
    let said = fs::read_to_string(&repo.summary_file).unwrap();
    (code, said, format!("{printed}{rest}"))
}

#[test]
fn a_head_behind_main_is_gated_merged_with_it() {
    let repo = ScratchRepo::new("pr-gate-behind-merge");
    let main = repo.advance_main("main.txt", "main's own change\n");
    let (code, said, output) =
        repo.run_pr_gate(&repo.gate(json!({"missing": []})), RunOpts::default());
    assert_eq!(code, 0, "{output}");
    let said = said.unwrap();
    let ran = repo.ran().unwrap();
    assert_eq!(ran["cwd"], json!(repo.gate_dir.to_string_lossy()));
    let parents: Vec<String> = git(
        &repo.gate_dir,
        &[
            "rev-list",
            "--parents",
            "-n",
            "1",
            ran["head"].as_str().unwrap(),
        ],
    )
    .split_whitespace()
    .skip(1)
    .map(str::to_owned)
    .collect();
    assert_eq!(parents, vec![repo.head.clone(), main.clone()]);
    assert!(repo.gate_dir.join("main.txt").is_file());
    assert!(
        said.starts_with(&format!(
            "**Full gate on {} merged with main at {}: passed, in ",
            &repo.head[..12],
            &main[..12]
        )),
        "{said}"
    );
}

#[test]
fn the_next_head_that_has_main_moves_the_worktree_off_the_merge() {
    let repo = ScratchRepo::new("pr-gate-off-merge");
    let main = repo.advance_main("main.txt", "main's own change\n");
    assert_eq!(
        repo.run_pr_gate(&repo.gate(json!({"missing": []})), RunOpts::default())
            .0,
        0
    );
    git(&repo.repo, &["merge", "-q", "--no-edit", &main]);
    let merged = git(&repo.repo, &["rev-parse", "HEAD"]);
    let (code, said, output) = repo.run_pr_gate(
        &repo.gate(json!({"missing": []})),
        RunOpts {
            commit: Some(&merged),
            ..Default::default()
        },
    );
    assert_eq!(code, 0, "{output}");
    let said = said.unwrap();
    assert_eq!(repo.ran().unwrap()["head"], json!(merged));
    assert!(
        said.starts_with(&format!("**Full gate on {}: passed, in ", &merged[..12])),
        "{said}"
    );
}

#[test]
fn a_head_behind_main_uses_one_main_though_the_ref_moves_while_it_waits() {
    let repo = ScratchRepo::new("pr-gate-one-main-behind");
    let main = repo.advance_main("main.txt", "main's own change\n");
    let (code, said, output) = main_moves_while_waiting(&repo, &repo.head);
    assert_eq!(code, 0, "{output}");
    let wt = repo.worktree_calls().pop().unwrap();
    let li = repo.local_inputs_calls().pop().unwrap();
    assert_eq!(wt["rev"], json!(main));
    assert_eq!(wt["tag"], json!("trusted-main-v1"));
    assert_eq!(li["rev"], json!(main));
    assert_eq!(li["tag"], json!("trusted-main-v1"));
    assert_eq!(li["exe"], wt["exe"]);
    let ran = repo.ran().unwrap();
    let parents: Vec<String> = git(
        &repo.gate_dir,
        &[
            "rev-list",
            "--parents",
            "-n",
            "1",
            ran["head"].as_str().unwrap(),
        ],
    )
    .split_whitespace()
    .skip(1)
    .map(str::to_owned)
    .collect();
    assert_eq!(parents, vec![repo.head.clone(), main.clone()]);
    assert!(
        said.starts_with(&format!(
            "**Full gate on {} merged with main at {}: passed, in ",
            &repo.head[..12],
            &main[..12]
        )),
        "{said}"
    );
}

#[test]
fn a_head_that_has_main_uses_one_main_though_the_ref_moves_while_it_waits() {
    let repo = ScratchRepo::new("pr-gate-one-main-current");
    let (code, said, output) = main_moves_while_waiting(&repo, &repo.head);
    assert_eq!(code, 0, "{output}");
    let wt = repo.worktree_calls().pop().unwrap();
    let li = repo.local_inputs_calls().pop().unwrap();
    assert_eq!(wt["rev"], json!(repo.main_sha));
    assert_eq!(wt["tag"], json!("trusted-main-v1"));
    assert_eq!(li["rev"], json!(repo.main_sha));
    assert_eq!(li["tag"], json!("trusted-main-v1"));
    assert_eq!(li["exe"], wt["exe"]);
    assert_eq!(repo.ran().unwrap()["head"], json!(repo.head));
    assert!(
        said.starts_with(&format!("**Full gate on {}: passed, in ", &repo.head[..12])),
        "{said}"
    );
}

#[test]
fn a_head_that_conflicts_with_main_fails_before_the_gate() {
    let repo = ScratchRepo::new("pr-gate-conflict");
    let main = repo.advance_main("change.txt", "main's own change.txt\n");
    let (code, said, output) =
        repo.run_pr_gate(&repo.gate(json!({"missing": []})), RunOpts::default());
    assert_eq!(code, 1, "{output}");
    assert_eq!(
        said.unwrap(),
        format!(
            "**Full gate on {} merged with main at {}: failed before it ran: \
             it doesn't merge cleanly with main at {}; merge main into the branch.**\n",
            &repo.head[..12],
            &main[..12],
            &main[..12]
        )
    );
    assert!(repo.ran().is_none());
    let mid_merge = Command::new(&repo.real_git)
        .args(["rev-parse", "-q", "--verify", "MERGE_HEAD"])
        .current_dir(&repo.gate_dir)
        .output()
        .unwrap();
    assert!(
        !mid_merge.status.success(),
        "the worktree was left mid-merge"
    );
}

fn assert_fails(repo: &ScratchRepo, spec: Value, words: &str) {
    let (code, said, output) = repo.run_pr_gate(&repo.gate(spec), RunOpts::default());
    assert_eq!(code, 1, "{output}");
    let said = said.unwrap();
    let first = said.lines().next().unwrap_or("");
    assert!(first.contains(words), "expected {words:?} in {first:?}");
    assert!(!first.contains(": passed"), "{first:?}");
}

#[test]
fn verdict_rejects_every_incomplete_or_failing_receipt() {
    let repo = ScratchRepo::new("pr-gate-verdicts");
    assert_fails(
        &repo,
        json!({
            "commands": [
                {"command": "a", "exit_code": 0, "duration_s": 1, "counts": {}},
                {"command": "b", "exit_code": 101, "duration_s": 1, "counts": {}},
            ],
            "missing": [],
            "exit": 1,
        }),
        "failed, 1 of 2 commands",
    );
    assert_fails(
        &repo,
        json!({"tier": "fast", "missing": []}),
        "the fast tier, not the full gate",
    );
    assert_fails(&repo, json!({"dirty": true, "missing": []}), "wasn't clean");
    assert_fails(&repo, json!({"dirty": null, "missing": []}), "wasn't clean");
    assert_fails(
        &repo,
        json!({"missing": ["reference/ps4disasm", "runtime-pack"]}),
        "partial, without `reference/ps4disasm`, `runtime-pack`",
    );
    assert_fails(&repo, json!({}), "doesn't say which inputs it had");
    assert_fails(&repo, json!({"write": false}), "wrote no receipt");
    assert_fails(
        &repo,
        json!({"sha": "0".repeat(40), "missing": []}),
        "wrote no receipt",
    );
    assert_fails(
        &repo,
        json!({"missing": [], "exit": 1}),
        "every command passed, but the gate exited 1",
    );
    assert_fails(
        &repo,
        json!({"commands": [], "missing": [], "exit": 0}),
        "no command results",
    );
    assert_fails(
        &repo,
        json!({"commands": null, "missing": [], "exit": 0}),
        "no command results",
    );
    assert_fails(
        &repo,
        json!({"commands": "malformed", "missing": [], "exit": 0}),
        "no command results",
    );
}

#[test]
fn lock_errors_never_leak_filesystem_paths_into_posted_summary() {
    let repo = ScratchRepo::new("pr-gate-lock-no-leak");
    let bad_dir = Path::new("/proc/PSIV-PRIVATE-DIR/worktree");
    let (code, said, output) = repo.run_pr_gate(
        &repo.gate(json!({"missing": []})),
        RunOpts {
            directory: Some(bad_dir),
            ..Default::default()
        },
    );
    assert_eq!(code, 126, "{output}");
    let said = said.unwrap();
    assert!(said.contains("it couldn't run:"), "{said}");
    for leak in ["PSIV-PRIVATE-DIR", "/proc"] {
        assert!(!said.contains(leak), "leaked {leak:?} in {said}");
    }
    assert!(
        output.contains("PSIV-PRIVATE-DIR"),
        "local stderr should keep detail: {output}"
    );
}

#[test]
fn the_summary_holds_nothing_but_commands_exits_times_and_counts() {
    let repo = ScratchRepo::new("pr-gate-leak-free");
    let log = repo.tmp.join("build/gate/SECRET-LOG.log");
    let log_str = log.to_string_lossy().into_owned();
    let spec = json!({
        "commands": [{
            "command": "echo `a|b`",
            "exit_code": 1,
            "duration_s": 2,
            "counts": {},
            "log": log_str,
            "stdout": "SECRET-OUTPUT",
        }],
        "missing": [],
        "extra": {
            "summary": format!("gate FAILED; receipt={log_str}"),
            "dirty_paths": ["?? SECRET-PATH"],
            "receipt_dir": log_str,
            "git_error": "SECRET-GIT",
        },
        "exit": 1,
    });
    let (code, said, output) = repo.run_pr_gate(&repo.gate(spec), RunOpts::default());
    assert_eq!(code, 1, "{output}");
    let said = said.unwrap();
    assert!(said.contains("| `echo 'a\\|b'` | 1 | 2s |  |"), "{said}");
    let tmp_str = repo.tmp.to_string_lossy();
    for leak in ["SECRET", tmp_str.as_ref(), "receipt="] {
        assert!(!said.contains(leak), "leaked {leak:?} in {said}");
    }
}
