//! Black-box integration tests for client socket errors, pre-exec and mid-wait
//! closed client sockets, `SIGTERM` cancellation, `PROJ_WAIT_DIR` cleanup on
//! cancel, and `PR_SET_PDEATHSIG` cleanup when the owning client process dies.

use crate::harness::{
    EXIT_HELD_BY_PARENT, HEAVY_LOCK_ENV, HOST_BUDGET, LockFixture, RUNNER_WAIT_ENV, TIMEOUT,
    UNITS_ENV,
};
use crate::probes::{
    LockState, held_numbered_files, is_flock_held, live_queue_entries_for_pid, probe_lock_state,
    wait_for_kernel_waiter, wait_for_queued,
};
use crate::support::{
    BlockingGate, GrantChild, RunnerWaitProbe, acquire_cmd, gate_lock_cmd, independent_holder,
    list_files, spawn_pdeathsig_client_proxy, wait_for_locked_wait_files,
    wait_until_pid_dead_and_unblocked,
};
use nix::sys::signal::Signal;
use psiv_gate::admission::queue_dir;
use psiv_gate::lock_reporting::gate_wait_line;
use std::fs;

#[test]
fn pre_closed_unexpected_data_and_non_seqpacket_sockets_refuse_without_acquiring() {
    let fx = LockFixture::new("grant-socket-errors");
    let gate_path = fx.root().join("build").join("gate").join(".lock");

    // 1. Pre-closed client socket: bind_to_client refuses before creating the lock or queue.
    let mut acquire_closed =
        GrantChild::spawn_with_closed_peer(acquire_cmd(&fx, "exclusive", &[], &[]));
    let out = acquire_closed.wait_with_output(TIMEOUT);
    assert_eq!(out.status.code(), Some(EXIT_HELD_BY_PARENT));
    assert!(
        out.stderr.contains("lock client closed the handoff socket"),
        "stderr={:?}",
        out.stderr
    );
    assert!(
        !fx.lock().exists(),
        "pre-closed acquire must not create lock"
    );
    assert!(
        !queue_dir(fx.lock()).exists(),
        "pre-closed acquire must not create queue dir"
    );

    let mut gate_closed = GrantChild::spawn_with_closed_peer(gate_lock_cmd(&gate_path, false, &[]));
    let out = gate_closed.wait_with_output(TIMEOUT);
    assert_eq!(out.status.code(), Some(EXIT_HELD_BY_PARENT));
    assert!(
        out.stderr.contains("lock client closed the handoff socket"),
        "stderr={:?}",
        out.stderr
    );
    assert!(
        !gate_path.exists(),
        "pre-closed gate-lock must not create lock"
    );

    // 2. Unexpected client payload on grant socket: refused before touching lock.
    let out = GrantChild::spawn_with_prefilled_peer(acquire_cmd(&fx, "exclusive", &[], &[]), b"hi")
        .expect_refusal(TIMEOUT);
    assert!(
        out.stderr
            .contains("unexpected request on the grant socket"),
        "stderr={:?}",
        out.stderr
    );
    assert!(!fx.lock().exists());

    let out = GrantChild::spawn_with_prefilled_peer(gate_lock_cmd(&gate_path, false, &[]), b"hi")
        .expect_refusal(TIMEOUT);
    assert!(
        out.stderr
            .contains("unexpected request on the grant socket"),
        "stderr={:?}",
        out.stderr
    );
    assert!(!gate_path.exists());

    // 3. Connected SOCK_STREAM (wrong socket type): reject before opening either lock.
    let mut stream_acq = GrantChild::spawn_with_stream_socket(acquire_cmd(
        &fx,
        "build",
        &[],
        &[(UNITS_ENV, HOST_BUDGET)],
    ));
    let out = stream_acq.wait_with_output(TIMEOUT);
    assert_eq!(out.status.code(), Some(EXIT_HELD_BY_PARENT));
    assert!(
        out.stderr.contains("SOCK_SEQPACKET"),
        "expected SOCK_SEQPACKET rejection: {:?}",
        out.stderr
    );
    assert_eq!(probe_lock_state(fx.lock()), LockState::Absent);
    assert!(
        held_numbered_files(fx.lock(), "unit").is_empty(),
        "rejected handoff must not hold any unit files"
    );

    let mut stream_gate =
        GrantChild::spawn_with_stream_socket(gate_lock_cmd(&gate_path, false, &[]));
    let out = stream_gate.wait_with_output(TIMEOUT);
    assert_eq!(out.status.code(), Some(EXIT_HELD_BY_PARENT));
    assert!(
        out.stderr.contains("SOCK_SEQPACKET"),
        "expected SOCK_SEQPACKET rejection: {:?}",
        out.stderr
    );
    assert_eq!(probe_lock_state(&gate_path), LockState::Absent);
}

#[test]
fn closed_client_socket_mid_wait_releases_locks_on_epipe_and_unblocks_next_waiter() {
    let fx = LockFixture::new("grant-closed-mid-wait");
    let waits = fx.root().join("waits");
    fs::create_dir_all(&waits).expect("create waits dir");
    let waits_str = waits.to_string_lossy().into_owned();
    let env = [
        (UNITS_ENV, HOST_BUDGET),
        (RUNNER_WAIT_ENV, waits_str.as_str()),
    ];

    // Part A: `lock acquire` (multi-fd budgeted `build`, 8 descriptors).
    let mut holder = independent_holder(&fx, "exclusive", &[(UNITS_ENV, HOST_BUDGET)]);
    let mut abandoned = GrantChild::spawn(acquire_cmd(&fx, "build", &[], &env));
    abandoned.read_stderr_line(TIMEOUT);
    wait_for_queued(fx.lock(), abandoned.pid(), TIMEOUT);
    let _ = wait_for_locked_wait_files(&waits, 1);

    let mut follower = GrantChild::spawn(acquire_cmd(
        &fx,
        "exclusive",
        &[],
        &[(UNITS_ENV, HOST_BUDGET)],
    ));
    follower.read_stderr_line(TIMEOUT);
    wait_for_queued(fx.lock(), follower.pid(), TIMEOUT);

    // Close the client socket while `abandoned` is waiting, then release the holder.
    abandoned.close_client_socket();
    holder.release_ok(TIMEOUT);

    let abandoned_out = abandoned.wait_with_output(TIMEOUT);
    assert_eq!(
        abandoned_out.status.code(),
        Some(EXIT_HELD_BY_PARENT),
        "closed peer must fail send_grant cleanly with exit 2 (MSG_NOSIGNAL), not SIGPIPE: status={:?} stderr={:?}",
        abandoned_out.status,
        abandoned_out.stderr
    );
    assert!(
        list_files(&waits).is_empty(),
        "PROJ_WAIT_DIR file must be removed when abandoned acquire exits"
    );

    let (follower_grant, _) = follower.recv_grant_ok(TIMEOUT);
    assert_eq!(follower_grant.grant.lock_class, "exclusive");
    assert_eq!(follower_grant.grant.count, 1);
    assert!(
        held_numbered_files(fx.lock(), "unit").is_empty(),
        "abandoned multi-fd build grant must release every unit file on EPIPE"
    );
    follower_grant.fds.close_all();
    crate::support::assert_released(fx.lock());

    // Part B: `lock gate-lock --wait`.
    let gate_path = fx.root().join("build").join("gate").join(".lock");
    let gate_holder = BlockingGate::acquire(gate_lock_cmd(&gate_path, false, &[]));

    let mut gate_abandoned = GrantChild::spawn(gate_lock_cmd(
        &gate_path,
        true,
        &[(RUNNER_WAIT_ENV, waits_str.as_str())],
    ));
    let expected_wait = gate_wait_line(&gate_path);
    gate_abandoned.read_stdout_until(TIMEOUT, |line| line.trim() == expected_wait);
    wait_for_kernel_waiter(&gate_path, gate_abandoned.pid(), TIMEOUT);
    let _ = wait_for_locked_wait_files(&waits, 1);

    // Close the client socket while waiting, then release the holder so this
    // sole waiter acquires, observes EPIPE on send_grant, and frees the lock.
    gate_abandoned.close_client_socket();
    gate_holder.release();

    let gate_abandoned_out = gate_abandoned.wait_with_output(TIMEOUT);
    assert_eq!(
        gate_abandoned_out.status.code(),
        Some(EXIT_HELD_BY_PARENT),
        "gate-lock with closed peer must fail send_grant cleanly with exit 2: status={:?} stderr={:?}",
        gate_abandoned_out.status,
        gate_abandoned_out.stderr
    );
    assert!(
        list_files(&waits).is_empty(),
        "PROJ_WAIT_DIR file must be removed when abandoned gate-lock exits"
    );
    assert_eq!(
        probe_lock_state(&gate_path),
        LockState::Free,
        "abandoned gate-lock must release its exclusive flock after EPIPE"
    );

    let (gate_next_grant, _) =
        GrantChild::spawn(gate_lock_cmd(&gate_path, false, &[])).recv_grant_ok(TIMEOUT);
    assert_eq!(gate_next_grant.grant.lock_class, "gate");
    assert_eq!(gate_next_grant.grant.count, 1);
    gate_next_grant.fds.close_all();
    crate::support::assert_released(&gate_path);
}

#[test]
fn sigterm_cancellation_mid_wait_unblocks_queue_and_releases_wait_files() {
    let fx = LockFixture::new("grant-sigterm-cancel");
    let waits = fx.root().join("waits");
    fs::create_dir_all(&waits).expect("create waits dir");
    let waits_str = waits.to_string_lossy().into_owned();

    // Part A: `lock acquire`.
    let mut holder = independent_holder(&fx, "exclusive", &[]);
    let mut victim = GrantChild::spawn(acquire_cmd(
        &fx,
        "exclusive",
        &[],
        &[(RUNNER_WAIT_ENV, waits_str.as_str())],
    ));
    let victim_pid = victim.pid();
    victim.read_stderr_line(TIMEOUT);
    wait_for_queued(fx.lock(), victim_pid, TIMEOUT);
    let wait_files = wait_for_locked_wait_files(&waits, 1);

    let mut follower = GrantChild::spawn(acquire_cmd(&fx, "exclusive", &[], &[]));
    follower.read_stderr_line(TIMEOUT);
    wait_for_queued(fx.lock(), follower.pid(), TIMEOUT);

    victim.send_signal(Signal::SIGTERM);
    let victim_out = victim.expect_eof_and_exit(TIMEOUT);
    assert!(
        !victim_out.status.success(),
        "cancelled acquire must exit non-zero"
    );
    assert!(live_queue_entries_for_pid(fx.lock(), victim_pid).is_empty());
    assert!(
        !is_flock_held(&wait_files[0]),
        "cancelled acquire's PROJ_WAIT_DIR file must immediately stop being flocked"
    );

    holder.release_ok(TIMEOUT);
    let (follower_grant, _) = follower.recv_grant_ok(TIMEOUT);
    assert_eq!(follower_grant.grant.count, 1);
    follower_grant.fds.close_all();
    crate::support::assert_released(fx.lock());

    // Part B: `lock gate-lock --wait`.
    let gate_waits = fx.root().join("gate-waits");
    fs::create_dir_all(&gate_waits).expect("create gate waits dir");
    let gate_waits_str = gate_waits.to_string_lossy().into_owned();
    let gate_path = fx.root().join("build").join("gate").join(".lock");
    let gate_holder = BlockingGate::acquire(gate_lock_cmd(&gate_path, false, &[]));

    let mut gate_victim = GrantChild::spawn(gate_lock_cmd(
        &gate_path,
        true,
        &[(RUNNER_WAIT_ENV, gate_waits_str.as_str())],
    ));
    let expected_wait = gate_wait_line(&gate_path);
    gate_victim.read_stdout_until(TIMEOUT, |line| line.trim() == expected_wait);
    wait_for_kernel_waiter(&gate_path, gate_victim.pid(), TIMEOUT);
    let gate_wait_files = wait_for_locked_wait_files(&gate_waits, 1);

    gate_victim.send_signal(Signal::SIGTERM);
    let gate_victim_out = gate_victim.expect_eof_and_exit(TIMEOUT);
    assert!(
        !gate_victim_out.status.success(),
        "cancelled gate-lock must exit non-zero"
    );
    assert!(
        !is_flock_held(&gate_wait_files[0]),
        "cancelled gate-lock's PROJ_WAIT_DIR file must immediately stop being flocked"
    );

    gate_holder.release();
    crate::support::assert_released(&gate_path);
}

#[test]
fn runner_release_checks_the_original_inode_even_after_unlink() {
    let fx = LockFixture::new("runner-unlinked");
    let path = fx.root().join("wait-file");
    let holder = fs::File::create(&path).unwrap();
    holder.try_lock().unwrap();
    let probe = RunnerWaitProbe::locked(&path);
    fs::remove_file(&path).unwrap();
    assert_eq!(probe_lock_state(&path), LockState::Absent);
    assert!(!probe.released(), "the unlinked file is still locked");
    holder.unlock().unwrap();
    assert!(probe.released());
}

#[test]
fn client_death_triggers_pdeathsig_for_waiting_acquire_and_gate_lock() {
    let fx = LockFixture::new("grant-pdeathsig");
    let lock_str = fx.lock_str();

    // Part A: client dies while `lock acquire` is blocked in queue/kernel flock.
    let acq_waits = fx.root().join("acq-waits");
    fs::create_dir_all(&acq_waits).expect("create acq waits dir");
    let acq_waits_str = acq_waits.to_string_lossy().into_owned();

    let mut holder = independent_holder(&fx, "exclusive", &[]);
    let (mut acq_proxy, acq_waiter_pid) = spawn_pdeathsig_client_proxy(
        &["acquire", "--class", "exclusive"],
        &[
            (HEAVY_LOCK_ENV, lock_str.as_str()),
            (RUNNER_WAIT_ENV, acq_waits_str.as_str()),
        ],
    );
    wait_for_queued(fx.lock(), acq_waiter_pid, TIMEOUT);
    wait_for_kernel_waiter(fx.lock(), acq_waiter_pid, TIMEOUT);
    let acq_wait_files = wait_for_locked_wait_files(&acq_waits, 1);
    let acq_probe = RunnerWaitProbe::locked(&acq_wait_files[0]);

    // Kill the owning client directly with SIGKILL (without closing stdin first)
    // so only PR_SET_PDEATHSIG(SIGKILL) can terminate the blocked waiter.
    acq_proxy.send_signal(Signal::SIGKILL);
    let _ = acq_proxy.wait_status(TIMEOUT);
    wait_until_pid_dead_and_unblocked(fx.lock(), acq_waiter_pid, &acq_probe, TIMEOUT);
    assert!(
        !is_flock_held(&acq_wait_files[0]),
        "dead client's acquire waiter must release its PROJ_WAIT_DIR flock"
    );

    // Next waiter sees 0 ahead and acquires cleanly once holder releases.
    let mut next = GrantChild::spawn(acquire_cmd(&fx, "exclusive", &[], &[]));
    let next_line = next.read_stderr_line(TIMEOUT);
    assert!(
        next_line.contains("0 waiter(s) ahead"),
        "dead pdeathsig waiter must be pruned: {next_line:?}"
    );
    holder.release_ok(TIMEOUT);
    let (next_grant, _) = next.recv_grant_ok(TIMEOUT);
    assert_eq!(next_grant.grant.count, 1);
    next_grant.fds.close_all();

    // Part B: client dies while `lock gate-lock --wait` is blocked in kernel flock.
    let gate_waits = fx.root().join("gate-waits");
    fs::create_dir_all(&gate_waits).expect("create gate waits dir");
    let gate_waits_str = gate_waits.to_string_lossy().into_owned();
    let gate_path = fx.root().join("build").join("gate").join(".lock");
    let gate_str = gate_path.to_string_lossy().into_owned();

    let gate_holder = BlockingGate::acquire(gate_lock_cmd(&gate_path, false, &[]));
    let (mut gate_proxy, gate_waiter_pid) = spawn_pdeathsig_client_proxy(
        &["gate-lock", "--lock-file", gate_str.as_str(), "--wait"],
        &[(RUNNER_WAIT_ENV, gate_waits_str.as_str())],
    );
    wait_for_kernel_waiter(&gate_path, gate_waiter_pid, TIMEOUT);
    let gate_wait_files = wait_for_locked_wait_files(&gate_waits, 1);
    let gate_probe = RunnerWaitProbe::locked(&gate_wait_files[0]);

    gate_proxy.send_signal(Signal::SIGKILL);
    let _ = gate_proxy.wait_status(TIMEOUT);
    wait_until_pid_dead_and_unblocked(&gate_path, gate_waiter_pid, &gate_probe, TIMEOUT);
    assert!(
        !is_flock_held(&gate_wait_files[0]),
        "dead client's gate-lock waiter must release its PROJ_WAIT_DIR flock"
    );

    gate_holder.release();
    crate::support::assert_released(&gate_path);
}
