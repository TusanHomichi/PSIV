//! Black-box integration tests for `psiv-gate lock gate-lock --lock-file PATH [--wait] fd`:
//! grant metadata and survival, non-waiting refusal with holder PID and channel
//! separation, `--wait` stdout reporting + `PROJ_WAIT_DIR` liveness/cleanup, and
//! linked-worktree sharing.

use crate::harness::{LockFixture, RUNNER_WAIT_ENV, TIMEOUT};
use crate::probes::{LockState, is_flock_held, probe_lock_state, wait_for_kernel_waiter};
use crate::support::{
    GrantChild, WorktreeFixture, assert_cloexec, fd_flock_mode, gate_lock_cmd, list_files,
    spawn_raw_holder, wait_for_locked_wait_files,
};
use psiv_gate::flock::LockMode;
use psiv_gate::lock_reporting::{GATE_LOCK_RUNNER_LABEL, gate_refusal_line, gate_wait_line};
use std::fs;

#[test]
fn gate_lock_grants_exclusive_descriptor_that_survives_child_exit_and_skips_wait_dir() {
    let fx = LockFixture::new("grant-gate-free");
    let gate_path = fx.root().join("build").join("gate").join(".lock");
    let waits = fx.root().join("waits");
    fs::create_dir_all(&waits).expect("create waits dir");
    let waits_str = waits.to_string_lossy().into_owned();

    let (received, out) = GrantChild::spawn(gate_lock_cmd(
        &gate_path,
        false,
        &[(RUNNER_WAIT_ENV, waits_str.as_str())],
    ))
    .recv_grant_ok(TIMEOUT);

    assert!(out.stdout.is_empty(), "unexpected stdout: {:?}", out.stdout);
    assert!(out.stderr.is_empty(), "unexpected stderr: {:?}", out.stderr);
    assert_eq!(received.grant.path, gate_path);
    assert_eq!(received.grant.lock_class, "gate");
    assert_eq!(received.grant.slots, 0);
    assert!(!received.grant.nested);
    assert_eq!(received.grant.count, 1);
    assert_eq!(received.fds.len(), 1);

    let fd = received.fds.as_slice()[0];
    assert_cloexec(fd);
    assert_eq!(fd_flock_mode(fd), Some(LockMode::Write));
    assert_eq!(probe_lock_state(&gate_path), LockState::HeldExclusive);
    assert!(
        list_files(&waits).is_empty(),
        "free gate-lock must not create a PROJ_WAIT_DIR file"
    );

    received.fds.close_all();
    crate::support::assert_released(&gate_path);
}

#[test]
fn gate_lock_nonwaiting_refuses_with_holder_pid_on_stderr_and_empty_stdout() {
    let fx = LockFixture::new("grant-gate-refuse");
    let gate_path = fx.root().join("build").join("gate").join(".lock");

    // Case 1: held by an independent process with its own distinct PID.
    let mut external = spawn_raw_holder(&gate_path, true, None);
    let external_pid = external.pid();
    let out = GrantChild::spawn(gate_lock_cmd(&gate_path, false, &[])).expect_refusal(TIMEOUT);
    assert!(
        out.stdout.is_empty(),
        "non-waiting gate refusal must keep stdout empty: {:?}",
        out.stdout
    );
    let expected_external = gate_refusal_line(
        &gate_path,
        &[external_pid],
        "Resource temporarily unavailable",
    );
    assert_eq!(
        out.stderr.trim(),
        expected_external,
        "refusal stderr must name exact external holder pid {external_pid}"
    );
    assert_eq!(probe_lock_state(&gate_path), LockState::HeldExclusive);
    external.release_ok(TIMEOUT);

    // Case 2: held by a transferred gate-lock grant.
    crate::support::check_transferred_holder();
}

pub(super) fn refuse_transferred_gate() {
    let fx = LockFixture::new("grant-gate-transferred");
    let gate_path = fx.root().join("build").join("gate").join(".lock");
    let (held, _) = GrantChild::spawn(gate_lock_cmd(&gate_path, false, &[])).recv_grant_ok(TIMEOUT);
    let self_pid = std::process::id();
    let out = GrantChild::spawn(gate_lock_cmd(&gate_path, false, &[])).expect_refusal(TIMEOUT);
    assert!(
        out.stdout.is_empty(),
        "non-waiting gate refusal must keep stdout empty: {:?}",
        out.stdout
    );
    let expected_self =
        gate_refusal_line(&gate_path, &[self_pid], "Resource temporarily unavailable");
    assert_eq!(
        out.stderr.trim(),
        expected_self,
        "refusal stderr must name transferred grant holder pid {self_pid}"
    );
    held.fds.close_all();
    crate::support::assert_released(&gate_path);
}

#[test]
fn gate_lock_wait_reports_on_stdout_tracks_proj_wait_dir_and_grants_on_release() {
    let fx = LockFixture::new("grant-gate-wait");
    let gate_path = fx.root().join("build").join("gate").join(".lock");
    let waits = fx.root().join("waits");
    fs::create_dir_all(&waits).expect("create waits dir");
    let waits_str = waits.to_string_lossy().into_owned();

    let (first, _) =
        GrantChild::spawn(gate_lock_cmd(&gate_path, false, &[])).recv_grant_ok(TIMEOUT);

    let mut waiter = GrantChild::spawn(gate_lock_cmd(
        &gate_path,
        true,
        &[(RUNNER_WAIT_ENV, waits_str.as_str())],
    ));
    let expected_wait = gate_wait_line(&gate_path);
    let wait_stdout = waiter.read_stdout_until(TIMEOUT, |line| line.trim() == expected_wait);
    assert_eq!(wait_stdout.trim(), expected_wait);
    wait_for_kernel_waiter(&gate_path, waiter.pid(), TIMEOUT);

    let wait_files = wait_for_locked_wait_files(&waits, 1);
    let body = fs::read_to_string(&wait_files[0]).expect("read gate wait file");
    assert_eq!(body, format!("{GATE_LOCK_RUNNER_LABEL}\n"));
    assert!(
        !body.contains('/') && !body.contains(gate_path.to_string_lossy().as_ref()),
        "PROJ_WAIT_DIR file must never contain a filesystem path: {body:?}"
    );
    assert!(is_flock_held(&wait_files[0]));
    assert!(
        waiter.is_alive(),
        "waiter must stay blocked while gate lock is held"
    );

    first.fds.close_all();
    let (second, out) = waiter.recv_grant_ok(TIMEOUT);
    assert!(
        out.stderr.is_empty(),
        "waiting gate-lock must route notices to stdout, not stderr: {:?}",
        out.stderr
    );
    assert!(
        out.stdout.contains(&expected_wait),
        "expected gate wait line on stdout: {:?}",
        out.stdout
    );
    assert_eq!(second.grant.path, gate_path);
    assert_eq!(second.grant.lock_class, "gate");
    assert_eq!(second.grant.slots, 0);
    assert!(!second.grant.nested);
    assert_eq!(second.grant.count, 1);
    assert_eq!(second.fds.len(), 1);
    let fd = second.fds.as_slice()[0];
    assert_cloexec(fd);
    assert_eq!(fd_flock_mode(fd), Some(LockMode::Write));
    assert!(
        list_files(&waits).is_empty(),
        "PROJ_WAIT_DIR wait file must be removed once gate lock is granted"
    );
    assert_eq!(probe_lock_state(&gate_path), LockState::HeldExclusive);

    second.fds.close_all();
    crate::support::assert_released(&gate_path);
}

#[test]
fn gate_lock_refuses_and_waits_across_linked_worktrees() {
    let repo = WorktreeFixture::new("grant-gate-worktree");
    let main_gate = repo.query_lock_path(&repo.main, &["--gate"]);
    let worktree_gate = repo.query_lock_path(&repo.worktree, &["--gate"]);
    let nested_gate = repo.query_lock_path(&repo.nested, &["--gate"]);
    assert_eq!(
        main_gate,
        repo.main.join("build").join("gate").join(".lock")
    );
    assert_eq!(worktree_gate, main_gate);
    assert_eq!(nested_gate, main_gate);

    let mut main_cmd = gate_lock_cmd(&main_gate, false, &[]);
    main_cmd.current_dir(&repo.main);
    let (main_grant, _) = GrantChild::spawn(main_cmd).recv_grant_ok(TIMEOUT);

    // Non-waiting gate-lock from linked worktree refuses and names holder PID.
    let mut refuse_cmd = gate_lock_cmd(&worktree_gate, false, &[]);
    refuse_cmd.current_dir(&repo.worktree);
    let refused = GrantChild::spawn(refuse_cmd).expect_refusal(TIMEOUT);
    assert!(refused.stdout.is_empty(), "stdout={:?}", refused.stdout);
    let self_pid = std::process::id().to_string();
    assert!(
        refused.stderr.contains(&self_pid)
            && refused
                .stderr
                .contains(main_gate.to_string_lossy().as_ref()),
        "worktree gate refusal should name holder pid {self_pid} and shared gate lock: {:?}",
        refused.stderr
    );

    // Waiting gate-lock from nested worktree subdir waits on stdout then acquires.
    let mut wait_cmd = gate_lock_cmd(&nested_gate, true, &[]);
    wait_cmd.current_dir(&repo.nested);
    let mut waiter = GrantChild::spawn(wait_cmd);
    let expected_wait = gate_wait_line(&main_gate);
    waiter.read_stdout_until(TIMEOUT, |line| line.trim() == expected_wait);
    wait_for_kernel_waiter(&main_gate, waiter.pid(), TIMEOUT);
    assert!(waiter.is_alive());

    main_grant.fds.close_all();
    let (worktree_grant, out) = waiter.recv_grant_ok(TIMEOUT);
    assert!(out.stderr.is_empty(), "stderr={:?}", out.stderr);
    assert_eq!(worktree_grant.grant.path, main_gate);
    assert_eq!(worktree_grant.grant.lock_class, "gate");
    assert_eq!(worktree_grant.grant.count, 1);
    assert_eq!(probe_lock_state(&main_gate), LockState::HeldExclusive);

    worktree_grant.fds.close_all();
    crate::support::assert_released(&main_gate);
}
