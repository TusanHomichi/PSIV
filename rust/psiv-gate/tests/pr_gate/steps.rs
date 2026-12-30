//! Step orchestration, lock contention, machine-failure passthrough, and
//! signal/orphan teardown tests for `psiv-gate pr-gate`.

use super::support::{
    EXE, RunOpts, STEP_TIMEOUT, ScratchRepo, alive, git, sh_quote, wait_child_bounded, wait_for,
    write_helper_shim,
};
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use serde_json::json;
use std::collections::BTreeSet;
use std::env;
use std::fs::{self, OpenOptions, TryLockError};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
use std::process::Command;
use std::thread;
use std::time::Duration;

#[test]
fn a_signal_is_128_plus_it() {
    let repo = ScratchRepo::new("pr-gate-sig");
    let (code, said, output) = repo.run_pr_gate(
        &repo.gate(json!({"signal": Signal::SIGTERM as i32, "missing": []})),
        RunOpts::default(),
    );
    assert_eq!(code, 128 + Signal::SIGTERM as i32, "{output}");
    assert!(said.unwrap().contains("stopped by signal 15"));
}

#[test]
fn exit_126_and_up_pass_through() {
    let repo = ScratchRepo::new("pr-gate-126");
    let (code, _said, output) = repo.run_pr_gate(
        &repo.gate(json!({"missing": [], "exit": 126})),
        RunOpts::default(),
    );
    assert_eq!(code, 126, "{output}");
}

#[test]
fn a_gate_that_cant_start_is_127() {
    let repo = ScratchRepo::new("pr-gate-127");
    let missing = repo.tmp.join("no-such-gate").to_string_lossy().into_owned();
    let (code, _said, output) = repo.run_pr_gate(&[missing], RunOpts::default());
    assert_eq!(code, 127, "{output}");
    assert!(output.contains("couldn't start"), "{output}");
}

#[test]
fn inputs_that_cant_be_linked_fail_before_the_gate() {
    let repo = ScratchRepo::new("pr-gate-bad-inputs");
    let (code, said, output) = repo.run_pr_gate(
        &repo.gate(json!({"missing": []})),
        RunOpts {
            env: &[("PR_GATE_TEST_INPUTS", "fail")],
            ..Default::default()
        },
    );
    assert_eq!(code, 1, "{output}");
    assert_eq!(
        said.unwrap(),
        format!(
            "**Full gate on {}: failed before it ran: the local inputs couldn't be prepared.**\n",
            &repo.head[..12]
        )
    );
    assert!(repo.ran().is_none());
}

#[test]
fn a_worktree_that_cant_be_prepared_fails_before_the_gate() {
    let repo = ScratchRepo::new("pr-gate-main-refused");
    let (code, said, output) = repo.run_pr_gate(
        &repo.gate(json!({"missing": []})),
        RunOpts {
            directory: Some(&repo.repo),
            ..Default::default()
        },
    );
    assert_eq!(code, 1, "{output}");
    assert!(
        said.unwrap()
            .contains("failed before it ran: the gate's worktree couldn't be prepared")
    );
    assert!(repo.ran().is_none());
    assert_eq!(git(&repo.repo, &["rev-parse", "HEAD"]), repo.head);
}

#[test]
fn a_commit_this_checkout_lacks_fails_before_anything() {
    let repo = ScratchRepo::new("pr-gate-no-commit");
    let missing_sha = "1".repeat(40);
    let (code, said, output) = repo.run_pr_gate(
        &repo.gate(json!({"missing": []})),
        RunOpts {
            commit: Some(&missing_sha),
            ..Default::default()
        },
    );
    assert_eq!(code, 1, "{output}");
    assert!(said.unwrap().contains("the commit isn't in this checkout"));
    assert!(!repo.gate_dir.exists());
}

#[test]
fn a_call_it_cant_read_is_2() {
    let repo = ScratchRepo::new("pr-gate-usage");
    let bad_calls: [&[&str]; 4] = [
        &[],
        &["DIR", "COMMIT"],
        &["DIR", "COMMIT", "--"],
        &["DIR", "--"],
    ];
    for args in bad_calls {
        let out = Command::new(EXE)
            .arg("pr-gate")
            .args(args)
            .current_dir(&repo.repo)
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(2),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

#[test]
fn it_waits_for_the_worktrees_lock() {
    let repo = ScratchRepo::new("pr-gate-lock");
    let lock = OpenOptions::new()
        .create(true)
        .append(true)
        .open(repo.tmp.join("gate.lock"))
        .unwrap();
    lock.lock().unwrap();
    let gate = repo.gate(json!({"missing": []}));
    let (child, printed) = repo.start_at_lock(&gate, RunOpts::default());
    assert!(repo.ran().is_none());
    assert!(!repo.gate_dir.exists());
    lock.unlock().unwrap();
    let (code, rest) = wait_child_bounded(child, STEP_TIMEOUT);
    assert_eq!(code, 0, "{printed}{rest}");
    assert_eq!(repo.ran().unwrap()["head"], json!(repo.head));
}

fn held_gate(repo: &ScratchRepo, detach: &Path) -> Vec<String> {
    repo.gate(json!({
        "missing": [],
        "hold": repo.tmp.join("release").to_string_lossy(),
        "child": repo.tmp.join("child").to_string_lossy(),
        "me": repo.tmp.join("gate-pid").to_string_lossy(),
        "mark": repo.tmp.join("started").to_string_lossy(),
        "ended": repo.tmp.join("ended").to_string_lossy(),
        "detach": detach.to_string_lossy(),
    }))
}

fn lock_is_free(path: &Path) -> bool {
    let lock = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .unwrap();
    match lock.try_lock() {
        Ok(()) => {
            lock.unlock().unwrap();
            true
        }
        Err(TryLockError::WouldBlock) => false,
        Err(TryLockError::Error(err)) => panic!("unexpected lock error: {err}"),
    }
}

fn read_pid(path: &Path) -> i32 {
    fs::read_to_string(path).unwrap().trim().parse().unwrap()
}

#[test]
fn a_stopped_run_stops_its_gate_and_all_it_started_before_the_lock_goes() {
    let repo = ScratchRepo::new("pr-gate-stop-signals");
    for sig in [Signal::SIGTERM, Signal::SIGINT, Signal::SIGHUP] {
        for name in ["started", "gate-pid", "child", "detached", "ended"] {
            let _ = fs::remove_file(repo.tmp.join(name));
        }
        let detach = repo.tmp.join("detached");
        let child = repo.start(&held_gate(&repo, &detach), RunOpts::default());
        wait_for(&repo.tmp.join("child"));
        let started = [
            read_pid(&repo.tmp.join("gate-pid")),
            read_pid(&repo.tmp.join("child")),
            read_pid(&detach),
        ];
        kill(Pid::from_raw(child.id() as i32), sig).unwrap();
        let (code, out) = wait_child_bounded(child, STEP_TIMEOUT);
        assert_eq!(code, 128 + sig as i32, "{sig:?}: {out}");
        assert!(
            started.iter().all(|&pid| !alive(pid)),
            "processes survived {sig:?}: {started:?}"
        );
        assert!(!repo.tmp.join("ended").exists());
        assert!(lock_is_free(&repo.tmp.join("gate.lock")));
        let summary = fs::read_to_string(&repo.summary_file).unwrap();
        assert!(
            summary.contains(&format!("stopped by signal {}", sig as i32)),
            "{summary}"
        );
    }
}

#[test]
fn a_run_killed_outright_has_all_it_left_stopped_before_the_next_touches_the_worktree() {
    let repo = ScratchRepo::new("pr-gate-sigkill-recovery");
    let detach = repo.tmp.join("detached");
    let mut first = repo.start(&held_gate(&repo, &detach), RunOpts::default());
    wait_for(&repo.tmp.join("child"));
    wait_for(&detach);
    let left = [
        read_pid(&repo.tmp.join("gate-pid")),
        read_pid(&repo.tmp.join("child")),
        read_pid(&detach),
    ];
    first.kill().unwrap();
    first.wait().unwrap();
    drop(first.stdout.take());
    drop(first.stderr.take());
    assert!(left.iter().all(|&pid| alive(pid)), "{left:?}");

    let before = fs::read_to_string(&repo.systemd_log)
        .unwrap()
        .lines()
        .count();
    let second_summary = repo.tmp.join("second.md");
    let (code, _said, output) = repo.run_pr_gate(
        &repo.gate(json!({"missing": [], "mark": repo.tmp.join("second").to_string_lossy()})),
        RunOpts {
            summary: Some(&second_summary),
            ..Default::default()
        },
    );
    assert_eq!(code, 0, "{output}");
    assert!(left.iter().all(|&pid| !alive(pid)), "{left:?}");
    assert!(!repo.tmp.join("ended").exists());
    let log = fs::read_to_string(&repo.systemd_log).unwrap();
    let first_call = log.lines().nth(before).unwrap();
    assert!(
        first_call.starts_with("stop ") && !first_call.ends_with(" 0"),
        "{first_call}"
    );
}

#[test]
fn a_stop_before_the_lock_is_a_stop_too() {
    let repo = ScratchRepo::new("pr-gate-stop-prelock");
    let bin_dir = repo.tmp.join("git-bin");
    fs::create_dir(&bin_dir).unwrap();
    let asked = repo.tmp.join("asked");
    let script = format!(
        "#!/bin/sh\ncase \"$1\" in rev-parse) : >{}; exec sleep 300;; esac\nexec {} \"$@\"\n",
        sh_quote(&asked.to_string_lossy()),
        sh_quote(&repo.real_git.to_string_lossy())
    );
    let git_path = bin_dir.join("git");
    fs::write(&git_path, script).unwrap();
    fs::set_permissions(&git_path, fs::Permissions::from_mode(0o755)).unwrap();

    let path = env::join_paths(
        [bin_dir, repo.bin.clone()]
            .into_iter()
            .chain(env::split_paths(&env::var_os("PATH").unwrap_or_default())),
    )
    .unwrap();
    let path_str = path.to_string_lossy().into_owned();
    let child = repo.start(
        &repo.gate(json!({"missing": []})),
        RunOpts {
            env: &[("PATH", &path_str)],
            ..Default::default()
        },
    );
    wait_for(&asked);
    kill(Pid::from_raw(child.id() as i32), Signal::SIGTERM).unwrap();
    let (code, out) = wait_child_bounded(child, STEP_TIMEOUT);
    assert_eq!(code, 128 + Signal::SIGTERM as i32, "{out}");
    assert!(
        fs::read_to_string(&repo.summary_file)
            .unwrap()
            .contains("stopped by signal 15")
    );
    assert!(repo.ran().is_none());
}

#[test]
fn no_user_manager_and_no_systemctl_and_scope_failure_exit_126() {
    let repo = ScratchRepo::new("pr-gate-unsupervised");
    let (code, said, output) = repo.run_pr_gate(
        &repo.gate(json!({"missing": []})),
        RunOpts {
            env: &[("FAKE_NO_MANAGER", "1")],
            ..Default::default()
        },
    );
    assert_eq!(code, 126, "{output}");
    assert!(said.unwrap().contains("no user systemd manager"));
    assert!(repo.ran().is_none());

    let bare = repo.tmp.join("bare");
    fs::create_dir(&bare).unwrap();
    symlink(&repo.real_git, bare.join("git")).unwrap();
    symlink(repo.bin.join("systemd-run"), bare.join("systemd-run")).unwrap();
    let bare_str = bare.to_string_lossy().into_owned();
    let (code, said, output) = repo.run_pr_gate(
        &repo.gate(json!({"missing": []})),
        RunOpts {
            env: &[("PATH", &bare_str)],
            ..Default::default()
        },
    );
    assert_eq!(code, 126, "{output}");
    assert!(said.unwrap().contains("no user systemd manager"));
    assert!(repo.ran().is_none());

    let (code, said, output) = repo.run_pr_gate(
        &repo.gate(json!({"missing": []})),
        RunOpts {
            env: &[("FAKE_SCOPE_FAILS", "1")],
            ..Default::default()
        },
    );
    assert_eq!(code, 126, "{output}");
    assert!(said.unwrap().contains("never ran its command"));
    assert!(repo.ran().is_none());
}

#[test]
fn arguments_reach_the_step_as_they_are() {
    let repo = ScratchRepo::new("pr-gate-literal-args");
    let got = repo.tmp.join("argv.json");
    let dumper = repo.tmp.join("argv-dump");
    write_helper_shim(&dumper, "argv-dump", &[]);
    let literal = ["${HOME}", "$HOME", "${PR_GATE_UNSET}", "a $b ${c}"];
    let mut cmd = vec![
        dumper.to_string_lossy().into_owned(),
        got.to_string_lossy().into_owned(),
    ];
    cmd.extend(literal.iter().map(|s| (*s).to_owned()));
    let _ = repo.run_pr_gate(&cmd, RunOpts::default());
    let parsed: Vec<String> = serde_json::from_str(&fs::read_to_string(&got).unwrap()).unwrap();
    assert_eq!(parsed, literal);
}

#[test]
fn every_spelling_of_the_worktree_shares_its_lock_and_scope() {
    let repo = ScratchRepo::new("pr-gate-aliases");
    fs::create_dir(repo.tmp.join("sub")).unwrap();
    symlink(&repo.tmp, repo.tmp.join("alias")).unwrap();

    let lock = OpenOptions::new()
        .create(true)
        .append(true)
        .open(repo.tmp.join("gate.lock"))
        .unwrap();
    lock.lock().unwrap();
    let gate = repo.gate(json!({"missing": []}));
    let dotdot = repo.tmp.join("sub").join("..").join("gate");
    let (child, printed) = repo.start_at_lock(
        &gate,
        RunOpts {
            directory: Some(&dotdot),
            ..Default::default()
        },
    );
    assert!(repo.ran().is_none());
    lock.unlock().unwrap();
    let (code, rest) = wait_child_bounded(child, STEP_TIMEOUT);
    assert_eq!(code, 0, "{printed}{rest}");

    let alias_gate = repo.tmp.join("alias").join("gate");
    let (code, _, output) = repo.run_pr_gate(
        &repo.gate(json!({"missing": []})),
        RunOpts {
            directory: Some(&alias_gate),
            ..Default::default()
        },
    );
    assert_eq!(code, 0, "{output}");
    let (code, _, output) =
        repo.run_pr_gate(&repo.gate(json!({"missing": []})), RunOpts::default());
    assert_eq!(code, 0, "{output}");

    let log = fs::read_to_string(&repo.systemd_log).unwrap();
    let mut units = BTreeSet::new();
    for line in log.lines() {
        for word in line.split_whitespace() {
            if let Some(u) = word.strip_prefix("--unit=") {
                units.insert(u.to_owned());
            } else if line.starts_with("stop ") && word.ends_with(".scope") {
                units.insert(word.to_owned());
            }
        }
    }
    assert_eq!(units.len(), 1, "{units:?}");
    assert!(!repo.tmp.join("sub/gate").exists());
    assert!(!repo.tmp.join("sub/gate.lock").exists());
}

#[test]
fn whatever_a_step_left_running_is_stopped_before_the_next_step() {
    let repo = ScratchRepo::new("pr-gate-orphans");
    let orphan = repo.tmp.join("orphan");
    let detached = repo.tmp.join("detached");
    let leaver = repo.tmp.join("leave-orphans");
    write_helper_shim(&leaver, "leave-orphans", &[]);
    let cmd = vec![
        leaver.to_string_lossy().into_owned(),
        orphan.to_string_lossy().into_owned(),
        detached.to_string_lossy().into_owned(),
    ];
    let (code, _said, output) = repo.run_pr_gate(&cmd, RunOpts::default());
    assert_eq!(code, 1, "{output}");
    assert!(!alive(read_pid(&orphan)));
    assert!(!alive(read_pid(&detached)));
}

#[test]
fn unwritable_summary_path_exits_126_instead_of_0() {
    let repo = ScratchRepo::new("pr-gate-unwritable-summary");
    let bad_summary = repo.tmp.join("summary-is-a-dir");
    fs::create_dir(&bad_summary).unwrap();
    let (code, _said, output) = repo.run_pr_gate(
        &repo.gate(json!({"missing": []})),
        RunOpts {
            summary: Some(&bad_summary),
            ..Default::default()
        },
    );
    assert_eq!(code, 126, "{output}");
    assert!(output.contains("cannot write summary"), "{output}");
}

#[test]
fn stop_during_blocked_final_stdout_write_reports_signal_instead_of_passed() {
    let repo = ScratchRepo::new("pr-gate-blocked-stdout");
    let child = repo.start(
        &repo.gate(json!({
            "missing": [],
            "fill_stdout_pipe": true,
        })),
        RunOpts::default(),
    );
    // Keep stdout unread so the pipe stays full after the gate exits; once
    // the summary file exists, pr-gate has entered post_checked and is blocked
    // on its final `pr gate:` stdout write.
    wait_for(&repo.summary_file);
    thread::sleep(Duration::from_millis(100));
    kill(Pid::from_raw(child.id() as i32), Signal::SIGTERM).unwrap();
    let (code, output) = wait_child_bounded(child, STEP_TIMEOUT);
    assert_eq!(code, 128 + Signal::SIGTERM as i32, "{output}");
    let said = fs::read_to_string(&repo.summary_file).unwrap();
    assert!(said.contains("stopped by signal 15"), "{said}");
    assert!(!said.contains(": passed"), "{said}");
}

#[test]
fn stop_before_systemd_scope_registration_terminates_launcher_promptly() {
    let repo = ScratchRepo::new("pr-gate-pre-scope-stop");
    let hold_pid = repo.tmp.join("systemd-run-pid");
    let hold_str = hold_pid.to_string_lossy().into_owned();
    let child = repo.start(
        &repo.gate(json!({"missing": []})),
        RunOpts {
            env: &[("FAKE_SYSTEMD_HOLD_BEFORE_SCOPE", &hold_str)],
            ..Default::default()
        },
    );
    wait_for(&hold_pid);
    let launcher_pid = read_pid(&hold_pid);
    kill(Pid::from_raw(child.id() as i32), Signal::SIGTERM).unwrap();
    let (code, output) = wait_child_bounded(child, STEP_TIMEOUT);
    assert_eq!(code, 128 + Signal::SIGTERM as i32, "{output}");
    assert!(
        !alive(launcher_pid),
        "launcher {launcher_pid} survived stop"
    );
    assert!(lock_is_free(&repo.tmp.join("gate.lock")));
    assert!(repo.ran().is_none());
}

#[test]
fn relative_tmpdir_works_across_step_working_directories() {
    let repo = ScratchRepo::new("pr-gate-rel-tmpdir");
    let (code, said, output) = repo.run_pr_gate(
        &repo.gate(json!({"missing": []})),
        RunOpts {
            env: &[("TMPDIR", "rel-tmp")],
            ..Default::default()
        },
    );
    assert_eq!(code, 0, "{output}");
    assert!(said.unwrap().contains(": passed, in "));
    assert_eq!(repo.ran().unwrap()["head"], json!(repo.head));
}
