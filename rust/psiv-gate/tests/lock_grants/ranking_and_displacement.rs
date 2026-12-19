//! Black-box integration tests for `lock acquire` queue ranking (`--gate` vs
//! fast rank, overtaking `--priority` and normal, `stdout` vs `stderr` channel
//! routing, `PROJ_WAIT_DIR` liveness/cleanup), displacement of a
//! resource-constrained (`ResourcesBusy`) shared head, and concurrent release
//! of compatible queued shared waiters.

use crate::harness::{
    CAPTURE_SLOTS_ENV, HOST_BUDGET, LockFixture, RUNNER_WAIT_ENV, TIMEOUT, UNITS_ENV,
};
use crate::probes::{
    LockState, held_numbered_files, is_flock_held, live_queue_entries_for_pid, probe_lock_state,
    wait_for_kernel_waiter, wait_for_queued,
};
use crate::support::{
    GrantChild, acquire_cmd, independent_holder, list_files, wait_for_locked_wait_files,
    wait_until_pid_holds_lock, wait_until_pid_releases_lock,
};
use psiv_gate::admission::{Queue, QueueRank};
use psiv_gate::flock::LockMode;
use psiv_gate::lock_reporting::heavy_lock_runner_label;
use std::fs;

#[test]
fn acquire_gate_overtakes_priority_and_normal_and_reports_on_stdout() {
    let fx = LockFixture::new("grant-rank-gate");
    let waits = fx.root().join("waits");
    fs::create_dir_all(&waits).expect("create waits dir");
    let waits_str = waits.to_string_lossy().into_owned();

    let mut holder = independent_holder(&fx, "exclusive", &[]);

    let mut normal = GrantChild::spawn(acquire_cmd(&fx, "exclusive", &[], &[]));
    let normal_first = normal.read_stderr_line(TIMEOUT);
    assert!(
        normal_first.contains("0 waiter(s) ahead")
            && normal_first.contains("this waiter: exclusive"),
        "normal initial line: {normal_first:?}"
    );
    wait_for_queued(fx.lock(), normal.pid(), TIMEOUT);

    let mut priority = GrantChild::spawn(acquire_cmd(&fx, "exclusive", &["--priority"], &[]));
    let prio_first = priority.read_stderr_line(TIMEOUT);
    assert!(
        prio_first.contains("0 waiter(s) ahead")
            && prio_first.contains("this waiter: exclusive, priority"),
        "priority initial line: {prio_first:?}"
    );
    wait_for_queued(fx.lock(), priority.pid(), TIMEOUT);
    normal.read_stderr_until(TIMEOUT, |line| {
        line.contains("1 waiter(s) ahead, 1 of them priority, 0 gate(s)")
    });

    // Full gate arrives last at rank 0 (`--gate`), reporting on stdout + PROJ_WAIT_DIR.
    let mut gate = GrantChild::spawn(acquire_cmd(
        &fx,
        "exclusive",
        &["--gate"],
        &[(RUNNER_WAIT_ENV, waits_str.as_str())],
    ));
    let gate_stdout = gate.read_stdout_until(TIMEOUT, |line| {
        line.contains(&fx.lock_str())
            && line.contains("0 waiter(s) ahead, 0 of them priority, 0 gate(s)")
            && line.contains("this waiter: exclusive, gate")
    });
    assert!(
        gate_stdout.contains("holder diagnostics pending"),
        "gate wait line should report diagnostics pending initially: {gate_stdout:?}"
    );
    wait_for_queued(fx.lock(), gate.pid(), TIMEOUT);
    wait_for_kernel_waiter(fx.lock(), gate.pid(), TIMEOUT);

    // Queue order must be [gate (rank 0), priority (rank 1), normal (rank 2)].
    let snapshot = Queue::open(fx.lock())
        .expect("open queue")
        .snapshot()
        .expect("snapshot queue");
    let order: Vec<(u32, QueueRank)> = snapshot.iter().map(|e| (e.pid, e.rank)).collect();
    assert_eq!(
        order,
        vec![
            (gate.pid(), QueueRank::Gate),
            (priority.pid(), QueueRank::Priority),
            (normal.pid(), QueueRank::Normal),
        ]
    );

    // Both earlier waiters update their stderr counts for the gate ahead of them.
    priority.read_stderr_until(TIMEOUT, |line| {
        line.contains("1 waiter(s) ahead, 0 of them priority, 1 gate(s)")
    });
    normal.read_stderr_until(TIMEOUT, |line| {
        line.contains("2 waiter(s) ahead, 1 of them priority, 1 gate(s)")
    });

    // PROJ_WAIT_DIR holds a locked path-free file for the waiting `--gate` acquire.
    let wait_files = wait_for_locked_wait_files(&waits, 1);
    let body = fs::read_to_string(&wait_files[0]).expect("read wait file");
    assert_eq!(body, format!("{}\n", heavy_lock_runner_label("exclusive")));
    assert!(!body.contains('/') && !body.contains(&fx.lock_str()));
    assert!(is_flock_held(&wait_files[0]));

    // Release outer holder: gate grants first while priority and normal stay queued.
    holder.release_ok(TIMEOUT);
    let (gate_grant, gate_out) = gate.recv_grant_ok(TIMEOUT);
    assert!(
        gate_out.stderr.is_empty(),
        "--gate wait lines must go to stdout, not stderr: {:?}",
        gate_out.stderr
    );
    assert_eq!(gate_grant.grant.lock_class, "exclusive");
    assert_eq!(gate_grant.grant.count, 1);
    assert!(
        list_files(&waits).is_empty(),
        "PROJ_WAIT_DIR file must be cleaned up when --gate is granted"
    );
    assert!(
        priority.is_alive() && !live_queue_entries_for_pid(fx.lock(), priority.pid()).is_empty()
    );
    assert!(normal.is_alive() && !live_queue_entries_for_pid(fx.lock(), normal.pid()).is_empty());

    // Release gate: priority grants second while normal stays queued.
    gate_grant.fds.close_all();
    let (prio_grant, prio_out) = priority.recv_grant_ok(TIMEOUT);
    assert!(
        prio_out.stdout.is_empty(),
        "non-gate acquire must keep stdout empty: {:?}",
        prio_out.stdout
    );
    assert_eq!(prio_grant.grant.count, 1);
    assert!(normal.is_alive() && !live_queue_entries_for_pid(fx.lock(), normal.pid()).is_empty());

    // Release priority: normal grants last.
    prio_grant.fds.close_all();
    let (normal_grant, normal_out) = normal.recv_grant_ok(TIMEOUT);
    assert!(
        normal_out.stdout.is_empty(),
        "normal acquire must keep stdout empty: {:?}",
        normal_out.stdout
    );
    assert_eq!(normal_grant.grant.count, 1);
    normal_grant.fds.close_all();
    crate::support::assert_released(fx.lock());
}

#[test]
fn acquire_fast_rank_without_gate_queues_below_priority_and_reports_on_stderr() {
    let fx = LockFixture::new("grant-rank-fast");
    let mut holder = independent_holder(&fx, "exclusive", &[]);

    let mut normal = GrantChild::spawn(acquire_cmd(&fx, "exclusive", &[], &[]));
    normal.read_stderr_line(TIMEOUT);
    wait_for_queued(fx.lock(), normal.pid(), TIMEOUT);

    let mut priority = GrantChild::spawn(acquire_cmd(&fx, "exclusive", &["--priority"], &[]));
    priority.read_stderr_line(TIMEOUT);
    wait_for_queued(fx.lock(), priority.pid(), TIMEOUT);

    // Fast-tier acquisition omits `--gate`: queues at Normal rank behind both waiters.
    let mut fast = GrantChild::spawn(acquire_cmd(&fx, "exclusive", &[], &[]));
    let fast_stderr = fast.read_stderr_line(TIMEOUT);
    assert!(
        fast_stderr.contains("2 waiter(s) ahead, 1 of them priority, 0 gate(s)")
            && fast_stderr.contains("this waiter: exclusive")
            && !fast_stderr.contains("exclusive, gate"),
        "fast-tier waiter should queue at normal rank on stderr: {fast_stderr:?}"
    );
    wait_for_queued(fx.lock(), fast.pid(), TIMEOUT);

    let snapshot = Queue::open(fx.lock())
        .expect("open queue")
        .snapshot()
        .expect("snapshot queue");
    let order: Vec<(u32, QueueRank)> = snapshot.iter().map(|e| (e.pid, e.rank)).collect();
    assert_eq!(
        order,
        vec![
            (priority.pid(), QueueRank::Priority),
            (normal.pid(), QueueRank::Normal),
            (fast.pid(), QueueRank::Normal),
        ]
    );

    holder.release_ok(TIMEOUT);
    let (prio_grant, _) = priority.recv_grant_ok(TIMEOUT);
    assert!(normal.is_alive() && fast.is_alive());

    prio_grant.fds.close_all();
    let (normal_grant, _) = normal.recv_grant_ok(TIMEOUT);
    assert!(fast.is_alive());

    normal_grant.fds.close_all();
    let (fast_grant, fast_out) = fast.recv_grant_ok(TIMEOUT);
    assert!(
        fast_out.stdout.is_empty(),
        "fast-tier acquire without --gate must keep stdout empty: {:?}",
        fast_out.stdout
    );
    assert_eq!(fast_grant.grant.lock_class, "exclusive");
    assert_eq!(fast_grant.grant.count, 1);
    fast_grant.fds.close_all();
    crate::support::assert_released(fx.lock());
}

#[test]
fn acquire_gate_displaces_resource_constrained_shared_head() {
    let fx = LockFixture::new("grant-displace-gate");
    let env = [(CAPTURE_SLOTS_ENV, "3"), (UNITS_ENV, HOST_BUDGET)];

    // Hold `extension` (12 of 16 units; 4 units remain, shared main lock).
    let mut extension = independent_holder(&fx, "extension", &env);
    assert_eq!(held_numbered_files(fx.lock(), "unit").len(), 12);

    // `build` needs 7 units (> 4 free): becomes head and holds LOCK_SH in ResourcesBusy.
    let mut build_w = GrantChild::spawn(acquire_cmd(&fx, "build", &[], &env));
    let build_first = build_w.read_stderr_line(TIMEOUT);
    assert!(
        build_first.contains("0 waiter(s) ahead"),
        "build should start as queue head: {build_first:?}"
    );
    wait_for_queued(fx.lock(), build_w.pid(), TIMEOUT);
    wait_until_pid_holds_lock(fx.lock(), build_w.pid(), LockMode::Read, TIMEOUT);
    assert!(build_w.is_alive());

    // `--gate` arrives at rank 0: `build` must drop its held LOCK_SH main descriptor
    // so `--gate` can become head and block for LOCK_EX behind only `extension`.
    let mut gate_w = GrantChild::spawn(acquire_cmd(&fx, "exclusive", &["--gate"], &env));
    gate_w.read_stdout_until(TIMEOUT, |line| {
        line.contains("0 waiter(s) ahead") && line.contains("this waiter: exclusive, gate")
    });
    wait_for_queued(fx.lock(), gate_w.pid(), TIMEOUT);

    wait_until_pid_releases_lock(fx.lock(), build_w.pid(), TIMEOUT);
    build_w.read_stderr_until(TIMEOUT, |line| {
        line.contains("1 waiter(s) ahead") && line.contains("1 gate(s)")
    });
    wait_for_kernel_waiter(fx.lock(), gate_w.pid(), TIMEOUT);

    // Releasing `extension` immediately grants `--gate` ahead of `build`.
    extension.release_ok(TIMEOUT);
    let (gate_grant, gate_out) = gate_w.recv_grant_ok(TIMEOUT);
    assert!(gate_out.stderr.is_empty(), "stderr={:?}", gate_out.stderr);
    assert_eq!(gate_grant.grant.lock_class, "exclusive");
    assert_eq!(gate_grant.grant.count, 1);
    assert!(
        build_w.is_alive() && !live_queue_entries_for_pid(fx.lock(), build_w.pid()).is_empty(),
        "displaced build waiter must wait behind granted gate"
    );

    // Releasing `--gate` grants `build` with all 8 descriptors (1 main + 7 units).
    gate_grant.fds.close_all();
    let (build_grant, build_out) = build_w.recv_grant_ok(TIMEOUT);
    assert!(build_out.stdout.is_empty(), "stdout={:?}", build_out.stdout);
    assert_eq!(build_grant.grant.lock_class, "build");
    assert_eq!(build_grant.grant.count, 8);
    assert_eq!(held_numbered_files(fx.lock(), "unit").len(), 7);
    build_grant.fds.close_all();
    crate::support::assert_released(fx.lock());
}

#[test]
fn acquire_priority_fitting_shared_waiter_displaces_resource_constrained_head_and_grants_immediately()
 {
    let fx = LockFixture::new("grant-displace-shared");
    let env = [(CAPTURE_SLOTS_ENV, "3"), (UNITS_ENV, HOST_BUDGET)];

    // Hold `extension` (12 of 16 units; 4 units free).
    let mut extension = independent_holder(&fx, "extension", &env);

    // `build` (7 units, rank 2) queues as head and enters ResourcesBusy holding LOCK_SH.
    let mut build_w = GrantChild::spawn(acquire_cmd(&fx, "build", &[], &env));
    build_w.read_stderr_line(TIMEOUT);
    wait_for_queued(fx.lock(), build_w.pid(), TIMEOUT);
    wait_until_pid_holds_lock(fx.lock(), build_w.pid(), LockMode::Read, TIMEOUT);

    // `python --priority` (3 units <= 4 free, rank 1) overtakes `build` and grants
    // immediately while `extension` is still held.
    let (python_grant, python_out) =
        GrantChild::spawn(acquire_cmd(&fx, "python", &["--priority"], &env)).recv_grant_ok(TIMEOUT);
    assert!(
        python_out.stdout.is_empty(),
        "stdout={:?}",
        python_out.stdout
    );
    assert_eq!(python_grant.grant.lock_class, "python");
    assert_eq!(python_grant.grant.count, 4);
    assert_eq!(held_numbered_files(fx.lock(), "unit").len(), 15);
    assert!(
        build_w.is_alive() && !live_queue_entries_for_pid(fx.lock(), build_w.pid()).is_empty(),
        "resource-constrained build waiter must stay queued while 15/16 units are held"
    );

    // Releasing `extension` frees 12 units (13 free): `build` grants beside `python`.
    extension.release_ok(TIMEOUT);
    let (build_grant, _) = build_w.recv_grant_ok(TIMEOUT);
    assert_eq!(build_grant.grant.lock_class, "build");
    assert_eq!(build_grant.grant.count, 8);
    assert_eq!(held_numbered_files(fx.lock(), "unit").len(), 10);

    python_grant.fds.close_all();
    build_grant.fds.close_all();
    crate::support::assert_released(fx.lock());
    assert!(held_numbered_files(fx.lock(), "unit").is_empty());
}

#[test]
fn acquire_compatible_queued_shared_waiters_run_concurrently_after_exclusive_release() {
    let fx = LockFixture::new("grant-concurrent-shared");
    let env = [(CAPTURE_SLOTS_ENV, "3"), (UNITS_ENV, HOST_BUDGET)];

    let mut exclusive = independent_holder(&fx, "exclusive", &env);

    let mut build_w = GrantChild::spawn(acquire_cmd(&fx, "build", &[], &env));
    build_w.read_stderr_line(TIMEOUT);
    wait_for_queued(fx.lock(), build_w.pid(), TIMEOUT);

    let mut capture_w = GrantChild::spawn(acquire_cmd(&fx, "capture", &["--slots", "2"], &env));
    capture_w.read_stderr_line(TIMEOUT);
    wait_for_queued(fx.lock(), capture_w.pid(), TIMEOUT);

    // Once exclusive releases, both compatible shared waiters grant concurrently.
    exclusive.release_ok(TIMEOUT);
    let (build_grant, _) = build_w.recv_grant_ok(TIMEOUT);
    let (capture_grant, _) = capture_w.recv_grant_ok(TIMEOUT);

    assert_eq!(build_grant.grant.lock_class, "build");
    assert_eq!(build_grant.grant.count, 8);
    assert_eq!(capture_grant.grant.lock_class, "capture");
    assert_eq!(capture_grant.grant.slots, 2);
    assert_eq!(capture_grant.grant.count, 5);
    assert_eq!(probe_lock_state(fx.lock()), LockState::HeldShared);
    assert_eq!(held_numbered_files(fx.lock(), "capture").len(), 2);
    assert_eq!(held_numbered_files(fx.lock(), "unit").len(), 9);

    build_grant.fds.close_all();
    capture_grant.fds.close_all();
    crate::support::assert_released(fx.lock());
    assert!(held_numbered_files(fx.lock(), "capture").is_empty());
    assert!(held_numbered_files(fx.lock(), "unit").is_empty());
}
