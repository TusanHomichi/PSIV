//! Queue ordering, priority/gate rank scheduling, head kernel blocking,
//! starvation prevention, stray-file preservation, and killed-waiter pruning.

use crate::harness::{LockFixture, PRIORITY_ENV, TIMEOUT};
use crate::probes::{
    kernel_waiter_pids, live_queue_entries_for_pid, queue_dir, wait_for_kernel_waiter,
};
use nix::sys::signal::Signal;
use std::fs;

#[test]
fn priority_waiter_acquires_before_earlier_normal_waiter() {
    let fx = LockFixture::new("lock-queue-priority");
    let mut holder = fx.spawn_holder("exclusive", &[], &[]);
    let (first, _) = fx.spawn_waiter("first", "exclusive", &[], &[]);
    let (second, _) = fx.spawn_waiter("second", "exclusive", &["--priority"], &[]);
    assert!(fx.granted().is_empty(), "a holder must never be preempted");

    holder.release_ok(TIMEOUT);
    assert_eq!(fx.finish(&mut [first, second]), vec!["second", "first"]);
}

#[test]
fn without_priority_arrival_order_holds() {
    let fx = LockFixture::new("lock-queue-fifo");
    let mut holder = fx.spawn_holder("exclusive", &[], &[]);
    let (first, _) = fx.spawn_waiter("first", "exclusive", &[], &[]);
    let (second, _) = fx.spawn_waiter("second", "exclusive", &[], &[]);
    assert!(fx.granted().is_empty());

    holder.release_ok(TIMEOUT);
    assert_eq!(fx.finish(&mut [first, second]), vec!["first", "second"]);
}

#[test]
fn priority_env_marks_waiter_as_priority() {
    let fx = LockFixture::new("lock-queue-priority-env");
    let mut holder = fx.spawn_holder("exclusive", &[], &[]);
    let (first, _) = fx.spawn_waiter("first", "exclusive", &[], &[]);
    let (second, second_line) = fx.spawn_waiter("second", "exclusive", &[], &[(PRIORITY_ENV, "1")]);
    assert!(
        second_line.contains("priority"),
        "env priority waiter should announce priority: {second_line:?}"
    );

    holder.release_ok(TIMEOUT);
    assert_eq!(fx.finish(&mut [first, second]), vec!["second", "first"]);
}

#[test]
fn waiter_updates_stderr_when_priority_waiter_queues_ahead() {
    let fx = LockFixture::new("lock-queue-update");
    let mut holder = fx.spawn_holder("exclusive", &[], &[]);
    let (mut first, first_line) = fx.spawn_waiter("first", "exclusive", &[], &[]);
    assert!(
        first_line.contains("0 waiter(s) ahead"),
        "first waiter should see 0 ahead initially: {first_line:?}"
    );
    let (second, second_line) = fx.spawn_waiter("second", "exclusive", &["--priority"], &[]);
    assert!(
        second_line.contains("0 waiter(s) ahead"),
        "priority waiter should see 0 ahead: {second_line:?}"
    );

    let updated = first.read_stderr_until(TIMEOUT, |line| {
        line.contains("1 waiter(s) ahead") && line.contains("priority")
    });
    assert!(
        updated.contains("1 of them priority"),
        "unexpected update line: {updated:?}"
    );

    holder.release_ok(TIMEOUT);
    assert_eq!(fx.finish(&mut [first, second]), vec!["second", "first"]);
}

#[test]
fn head_waits_in_kernel_flock_and_non_head_does_not() {
    let fx = LockFixture::new("lock-queue-kernel-head");
    let mut holder = fx.spawn_holder("exclusive", &[], &[]);
    let (first, _) = fx.spawn_waiter("first", "exclusive", &[], &[]);
    let (second, _) = fx.spawn_waiter("second", "exclusive", &[], &[]);

    wait_for_kernel_waiter(fx.lock(), first.pid(), TIMEOUT);
    assert!(
        !kernel_waiter_pids(fx.lock()).contains(&second.pid()),
        "only the queue head may block in kernel flock(2)"
    );

    holder.release_ok(TIMEOUT);
    assert_eq!(fx.finish(&mut [first, second]), vec!["first", "second"]);
}

#[test]
fn displaced_head_yields_to_arriving_priority_waiter() {
    let fx = LockFixture::new("lock-queue-displace-head");
    let mut holder = fx.spawn_holder("exclusive", &[], &[]);
    let (mut first, _) = fx.spawn_waiter("first", "exclusive", &[], &[]);
    wait_for_kernel_waiter(fx.lock(), first.pid(), TIMEOUT);

    let (second, _) = fx.spawn_waiter("second", "exclusive", &["--priority"], &[]);
    wait_for_kernel_waiter(fx.lock(), second.pid(), TIMEOUT);
    first.read_stderr_until(TIMEOUT, |line| line.contains("1 waiter(s) ahead"));

    holder.release_ok(TIMEOUT);
    assert_eq!(fx.finish(&mut [first, second]), vec!["second", "first"]);
}

#[test]
fn priority_waiter_yields_to_live_rank_zero_gate_entry() {
    let fx = LockFixture::new("lock-queue-gate-rank");
    let mut holder = fx.spawn_holder("exclusive", &[], &[]);
    let mut gate = fx.spawn_raw_queue_entry(0, 1, "exclusive");

    let (mut prio, prio_line) = fx.spawn_waiter("prio", "exclusive", &["--priority"], &[]);
    assert!(
        prio_line.contains("1 gate(s)"),
        "priority waiter should count rank-0 gate waiter ahead: {prio_line:?}"
    );

    // Release the holder while the rank-0 gate entry remains live: prio must stay queued.
    holder.release_ok(TIMEOUT);
    let (behind, behind_line) = fx.spawn_waiter("behind", "exclusive", &[], &[]);
    assert!(
        behind_line.contains("1 gate(s)"),
        "later normal waiter should still see the gate waiter ahead: {behind_line:?}"
    );
    assert!(
        prio.is_alive(),
        "priority waiter must yield to live rank-0 gate entry"
    );
    assert!(!live_queue_entries_for_pid(fx.lock(), prio.pid()).is_empty());
    assert!(fx.granted().is_empty());

    gate.release_ok(TIMEOUT);
    assert_eq!(fx.finish(&mut [prio, behind]), vec!["prio", "behind"]);

    // Negative control: a live rank-2 entry does NOT hold back a `--priority` waiter.
    let mut holder2 = fx.spawn_holder("exclusive", &[], &[]);
    let mut normal_raw = fx.spawn_raw_queue_entry(2, 1, "exclusive");
    let (prio2, prio2_line) = fx.spawn_waiter("prio2", "exclusive", &["--priority"], &[]);
    assert!(
        prio2_line.contains("0 waiter(s) ahead"),
        "priority waiter should queue ahead of rank-2 entry: {prio2_line:?}"
    );
    holder2.release_ok(TIMEOUT);
    assert_eq!(fx.finish(&mut [prio2]), vec!["prio", "behind", "prio2"]);
    normal_raw.release_ok(TIMEOUT);
}

#[test]
fn capture_arrival_queues_behind_waiting_exclusive_run() {
    let fx = LockFixture::new("lock-queue-no-starve");
    let mut capture = fx.spawn_holder("capture", &[], &[]);
    let (exclusive, _) = fx.spawn_waiter("exclusive", "exclusive", &[], &[]);
    // Must queue behind `exclusive` rather than sharing immediately with `capture`.
    let (later, later_line) = fx.spawn_waiter("later", "capture", &[], &[]);
    assert!(
        later_line.contains("1 waiter(s) ahead"),
        "capture arrival should queue behind waiting exclusive run: {later_line:?}"
    );

    capture.release_ok(TIMEOUT);
    assert_eq!(
        fx.finish(&mut [exclusive, later]),
        vec!["exclusive", "later"]
    );
}

#[test]
fn stray_files_in_queue_are_ignored_and_kept_and_dead_entry_is_pruned() {
    let fx = LockFixture::new("lock-queue-stray");
    let qdir = queue_dir(fx.lock());
    fs::create_dir_all(&qdir).expect("create queue dir");
    let strays = ["0-000000000001-1-unknown", "1-abc", "notes.txt"];
    for name in strays {
        fs::write(qdir.join(name), "not a waiter\n").expect("write stray file");
    }
    // Unlocked valid-format entry from a dead waiter must be pruned without blocking.
    let stale = qdir.join("0-000000000001-999999-exclusive");
    fs::write(&stale, "").expect("write stale dead entry");

    let mut holder = fx.spawn_holder("exclusive", &[], &[]);
    let (waiter, _) = fx.spawn_waiter("waiter", "exclusive", &[], &[]);
    holder.release_ok(TIMEOUT);
    assert_eq!(fx.finish(&mut [waiter]), vec!["waiter"]);

    let mut remaining: Vec<String> = fs::read_dir(&qdir)
        .expect("read queue dir")
        .map(|entry| {
            entry
                .expect("dir entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    remaining.sort();
    assert_eq!(remaining, strays);
    assert!(!stale.exists(), "unlocked dead queue entry must be pruned");
    for name in strays {
        assert_eq!(
            fs::read_to_string(qdir.join(name)).expect("read stray"),
            "not a waiter\n"
        );
    }
}

#[test]
fn killed_waiter_does_not_block_queue() {
    let fx = LockFixture::new("lock-queue-sigkill");
    let mut holder = fx.spawn_holder("exclusive", &[], &[]);
    let (mut dead, _) = fx.spawn_waiter("dead", "exclusive", &[], &[]);
    let dead_pid = dead.pid();
    dead.kill_and_wait(TIMEOUT);

    let (alive, alive_line) = fx.spawn_waiter("alive", "exclusive", &[], &[]);
    assert!(
        alive_line.contains("0 waiter(s) ahead"),
        "dead waiter should be pruned before counting ahead: {alive_line:?}"
    );
    assert!(
        live_queue_entries_for_pid(fx.lock(), dead_pid).is_empty(),
        "killed waiter must leave no live queue entry"
    );

    holder.release_ok(TIMEOUT);
    assert_eq!(fx.finish(&mut [alive]), vec!["alive"]);
}

#[test]
fn sigterm_waiter_exits_and_does_not_block_queue() {
    let fx = LockFixture::new("lock-queue-sigterm");
    let mut holder = fx.spawn_holder("exclusive", &[], &[]);
    let (mut aborted, _) = fx.spawn_waiter("aborted", "exclusive", &[], &[]);
    let aborted_pid = aborted.pid();
    aborted.send_signal(Signal::SIGTERM);
    let status = aborted.wait_status(TIMEOUT);
    assert!(!status.success(), "terminated waiter must exit non-zero");

    let (alive, alive_line) = fx.spawn_waiter("alive", "exclusive", &[], &[]);
    assert!(
        alive_line.contains("0 waiter(s) ahead"),
        "aborted waiter must not block subsequent waiters: {alive_line:?}"
    );
    assert!(live_queue_entries_for_pid(fx.lock(), aborted_pid).is_empty());

    holder.release_ok(TIMEOUT);
    assert_eq!(fx.finish(&mut [alive]), vec!["alive"]);
}
