//! Black-box integration tests for `psiv-gate lock acquire --class ... [--gate] fd`:
//! exact descriptor counts, class/slot metadata, descriptor survival & CLOEXEC,
//! nested/inherited marked grants, linked-worktree heavy-lock sharing, and active
//! shared/exclusive raw self-held descriptor refusal.

use crate::harness::{
    CAPTURE_SLOTS_ENV, GATE_BIN, HELD_CLASS_ENV, HELD_ENV, HELD_SLOTS_ENV, HOST_BUDGET,
    LockFixture, RUNNER_WAIT_ENV, TIMEOUT, UNITS_ENV, clean_command,
};
use crate::probes::{LockState, held_numbered_files, probe_lock_state, wait_for_queued};
use crate::support::{
    GrantChild, WorktreeFixture, acquire_cmd, acquire_immediate, assert_cloexec, fd_flock_mode,
    list_files,
};
use psiv_gate::flock::LockMode;
use std::fs;

#[test]
fn acquire_grant_metadata_fd_counts_and_survival_across_classes_and_budgets() {
    let fx = LockFixture::new("grant-acquire-counts");
    let waits = fx.root().join("waits");
    fs::create_dir_all(&waits).expect("create waits dir");
    let waits_str = waits.to_string_lossy().into_owned();

    // 1. Exclusive with custom slot cap and budget: 1 exclusive main fd, slots = cap.
    let (excl, out) = acquire_immediate(
        &fx,
        "exclusive",
        &[],
        &[
            (CAPTURE_SLOTS_ENV, "4"),
            (UNITS_ENV, HOST_BUDGET),
            (RUNNER_WAIT_ENV, waits_str.as_str()),
        ],
    );
    assert!(out.stdout.is_empty(), "stdout={:?}", out.stdout);
    assert!(out.stderr.is_empty(), "stderr={:?}", out.stderr);
    assert_eq!(excl.grant.path.as_path(), fx.lock());
    assert_eq!(excl.grant.lock_class, "exclusive");
    assert_eq!(excl.grant.slots, 4);
    assert!(!excl.grant.nested);
    assert_eq!(excl.grant.count, 1);
    assert_eq!(excl.fds.len(), 1);
    assert_cloexec(excl.fds.as_slice()[0]);
    assert_eq!(fd_flock_mode(excl.fds.as_slice()[0]), Some(LockMode::Write));
    assert_eq!(probe_lock_state(fx.lock()), LockState::HeldExclusive);
    assert!(
        list_files(&waits).is_empty(),
        "uncontested acquire must not create a PROJ_WAIT_DIR file"
    );
    excl.fds.close_all();
    crate::support::assert_released(fx.lock());

    // 2. Shared `build` without budget: 1 shared main fd + 1 exclusive `.classN` fd.
    let (build_unbudgeted, _) = acquire_immediate(&fx, "build", &[], &[]);
    assert_eq!(build_unbudgeted.grant.lock_class, "build");
    assert_eq!(build_unbudgeted.grant.slots, 0);
    assert!(!build_unbudgeted.grant.nested);
    assert_eq!(build_unbudgeted.grant.count, 2);
    assert_eq!(build_unbudgeted.fds.len(), 2);
    for &fd in build_unbudgeted.fds.as_slice() {
        assert_cloexec(fd);
    }
    assert_eq!(
        fd_flock_mode(build_unbudgeted.fds.as_slice()[0]),
        Some(LockMode::Read)
    );
    assert_eq!(
        fd_flock_mode(build_unbudgeted.fds.as_slice()[1]),
        Some(LockMode::Write)
    );
    assert_eq!(probe_lock_state(fx.lock()), LockState::HeldShared);
    assert_eq!(held_numbered_files(fx.lock(), "class").len(), 1);
    assert!(held_numbered_files(fx.lock(), "unit").is_empty());
    build_unbudgeted.fds.close_all();
    crate::support::assert_released(fx.lock());
    assert!(held_numbered_files(fx.lock(), "class").is_empty());

    // 3. Budgeted shared classes: exact `1 + units` descriptor count and survival.
    for (class, expected_units) in [
        ("build", 7usize),
        ("extension", 12usize),
        ("python", 3usize),
        ("pack", 1usize),
    ] {
        let (grant, _) = acquire_immediate(&fx, class, &[], &[(UNITS_ENV, HOST_BUDGET)]);
        assert_eq!(grant.grant.lock_class, class);
        assert_eq!(grant.grant.slots, 0);
        assert!(!grant.grant.nested);
        assert_eq!(grant.grant.count, 1 + expected_units);
        assert_eq!(grant.fds.len(), 1 + expected_units);
        assert_eq!(
            fd_flock_mode(grant.fds.as_slice()[0]),
            Some(LockMode::Read),
            "{class} main fd must be shared"
        );
        for &fd in &grant.fds.as_slice()[1..] {
            assert_cloexec(fd);
            assert_eq!(
                fd_flock_mode(fd),
                Some(LockMode::Write),
                "{class} unit fd must be exclusive"
            );
        }
        assert_eq!(probe_lock_state(fx.lock()), LockState::HeldShared);
        assert_eq!(held_numbered_files(fx.lock(), "unit").len(), expected_units);
        assert!(held_numbered_files(fx.lock(), "class").is_empty());
        grant.fds.close_all();
        crate::support::assert_released(fx.lock());
        assert!(held_numbered_files(fx.lock(), "unit").is_empty());
    }

    // 4. Multi-slot `capture` with budget (1 main + 2 slots + 2 units = 5) and without (1 + 2 + 1 = 4).
    let (capture_budgeted, _) = acquire_immediate(
        &fx,
        "capture",
        &["--slots", "2"],
        &[(CAPTURE_SLOTS_ENV, "3"), (UNITS_ENV, HOST_BUDGET)],
    );
    assert_eq!(capture_budgeted.grant.lock_class, "capture");
    assert_eq!(capture_budgeted.grant.slots, 2);
    assert!(!capture_budgeted.grant.nested);
    assert_eq!(capture_budgeted.grant.count, 5);
    assert_eq!(capture_budgeted.fds.len(), 5);
    assert_eq!(held_numbered_files(fx.lock(), "capture").len(), 2);
    assert_eq!(held_numbered_files(fx.lock(), "unit").len(), 2);
    capture_budgeted.fds.close_all();
    crate::support::assert_released(fx.lock());
    assert!(held_numbered_files(fx.lock(), "capture").is_empty());
    assert!(held_numbered_files(fx.lock(), "unit").is_empty());

    let (capture_no_budget, _) = acquire_immediate(
        &fx,
        "capture",
        &["--slots", "2"],
        &[(CAPTURE_SLOTS_ENV, "3")],
    );
    assert_eq!(capture_no_budget.grant.lock_class, "capture");
    assert_eq!(capture_no_budget.grant.slots, 2);
    assert!(!capture_no_budget.grant.nested);
    assert_eq!(capture_no_budget.grant.count, 4);
    assert_eq!(capture_no_budget.fds.len(), 4);
    assert_eq!(held_numbered_files(fx.lock(), "capture").len(), 2);
    assert_eq!(held_numbered_files(fx.lock(), "class").len(), 1);
    capture_no_budget.fds.close_all();
    crate::support::assert_released(fx.lock());

    // 5. Exclusive `--gate` fast-grants with default slot cap (3).
    let (gate_excl, out) = acquire_immediate(&fx, "exclusive", &["--gate"], &[]);
    assert!(out.stdout.is_empty(), "stdout={:?}", out.stdout);
    assert!(out.stderr.is_empty(), "stderr={:?}", out.stderr);
    assert_eq!(gate_excl.grant.lock_class, "exclusive");
    assert_eq!(gate_excl.grant.slots, 3);
    assert!(!gate_excl.grant.nested);
    assert_eq!(gate_excl.grant.count, 1);
    assert_eq!(gate_excl.fds.len(), 1);
    gate_excl.fds.close_all();
    crate::support::assert_released(fx.lock());
}

#[test]
fn acquire_nested_under_marked_holder_returns_zero_fds_and_outer_metadata() {
    let fx = LockFixture::new("grant-acquire-nested");
    let lock_str = fx.lock_str();

    // Outer exclusive grant actively held in this process.
    let (outer_excl, _) = acquire_immediate(&fx, "exclusive", &[], &[(CAPTURE_SLOTS_ENV, "5")]);

    // Nested shared class under marked exclusive holder inherits outer class & cap with 0 fds.
    let (nested_build, out) = acquire_immediate(
        &fx,
        "build",
        &[],
        &[
            (HELD_ENV, lock_str.as_str()),
            (HELD_CLASS_ENV, "exclusive"),
            (CAPTURE_SLOTS_ENV, "5"),
        ],
    );
    assert!(out.stdout.is_empty() && out.stderr.is_empty());
    assert_eq!(nested_build.grant.path.as_path(), fx.lock());
    assert_eq!(nested_build.grant.lock_class, "exclusive");
    assert_eq!(nested_build.grant.slots, 5);
    assert!(nested_build.grant.nested);
    assert_eq!(nested_build.grant.count, 0);
    assert!(nested_build.fds.is_empty());

    // Nested capture under exclusive honors raised slot cap and refuses excess slots.
    let (nested_capture, _) = acquire_immediate(
        &fx,
        "capture",
        &["--slots", "4"],
        &[
            (HELD_ENV, lock_str.as_str()),
            (HELD_CLASS_ENV, "exclusive"),
            (CAPTURE_SLOTS_ENV, "5"),
        ],
    );
    assert_eq!(nested_capture.grant.lock_class, "exclusive");
    assert_eq!(nested_capture.grant.slots, 5);
    assert!(nested_capture.grant.nested);
    assert_eq!(nested_capture.grant.count, 0);

    let too_many = GrantChild::spawn(acquire_cmd(
        &fx,
        "capture",
        &["--slots", "6"],
        &[
            (HELD_ENV, lock_str.as_str()),
            (HELD_CLASS_ENV, "exclusive"),
            (CAPTURE_SLOTS_ENV, "5"),
        ],
    ))
    .expect_refusal(TIMEOUT);
    assert!(
        too_many
            .stderr
            .contains("6 capture slots requested under a holder with 5"),
        "unexpected stderr: {:?}",
        too_many.stderr
    );

    // Missing HELD_CLASS_ENV defaults to `exclusive`.
    let (nested_default, _) = acquire_immediate(
        &fx,
        "python",
        &[],
        &[(HELD_ENV, lock_str.as_str()), (CAPTURE_SLOTS_ENV, "5")],
    );
    assert_eq!(nested_default.grant.lock_class, "exclusive");
    assert!(nested_default.grant.nested);
    assert_eq!(nested_default.grant.count, 0);
    outer_excl.fds.close_all();

    // Outer capture grant with 2 slots: same class within slots nests; more slots or other classes refuse.
    let (outer_capture, _) = acquire_immediate(
        &fx,
        "capture",
        &["--slots", "2"],
        &[(CAPTURE_SLOTS_ENV, "4")],
    );
    let (nested_same_capture, _) = acquire_immediate(
        &fx,
        "capture",
        &["--slots", "2"],
        &[
            (HELD_ENV, lock_str.as_str()),
            (HELD_CLASS_ENV, "capture"),
            (HELD_SLOTS_ENV, "2"),
            (CAPTURE_SLOTS_ENV, "4"),
        ],
    );
    assert_eq!(nested_same_capture.grant.lock_class, "capture");
    assert_eq!(nested_same_capture.grant.slots, 2);
    assert!(nested_same_capture.grant.nested);
    assert_eq!(nested_same_capture.grant.count, 0);

    let over_parent_slots = GrantChild::spawn(acquire_cmd(
        &fx,
        "capture",
        &["--slots", "3"],
        &[
            (HELD_ENV, lock_str.as_str()),
            (HELD_CLASS_ENV, "capture"),
            (HELD_SLOTS_ENV, "2"),
            (CAPTURE_SLOTS_ENV, "4"),
        ],
    ))
    .expect_refusal(TIMEOUT);
    assert!(
        over_parent_slots
            .stderr
            .contains("3 capture slots requested under a holder with 2"),
        "stderr={:?}",
        over_parent_slots.stderr
    );

    for bad_class in ["build", "exclusive"] {
        let cross = GrantChild::spawn(acquire_cmd(
            &fx,
            bad_class,
            &[],
            &[
                (HELD_ENV, lock_str.as_str()),
                (HELD_CLASS_ENV, "capture"),
                (HELD_SLOTS_ENV, "2"),
            ],
        ))
        .expect_refusal(TIMEOUT);
        assert!(
            cross.stderr.contains("capture-class holder"),
            "cross-class {bad_class} under capture should refuse: {:?}",
            cross.stderr
        );
    }
    outer_capture.fds.close_all();

    // Outer shared build grant: build nests with slots=0; python refuses.
    let (outer_build, _) = acquire_immediate(&fx, "build", &[], &[]);
    let (nested_same_build, _) = acquire_immediate(
        &fx,
        "build",
        &[],
        &[(HELD_ENV, lock_str.as_str()), (HELD_CLASS_ENV, "build")],
    );
    assert_eq!(nested_same_build.grant.lock_class, "build");
    assert_eq!(nested_same_build.grant.slots, 0);
    assert!(nested_same_build.grant.nested);
    assert_eq!(nested_same_build.grant.count, 0);

    let cross_build = GrantChild::spawn(acquire_cmd(
        &fx,
        "python",
        &[],
        &[(HELD_ENV, lock_str.as_str()), (HELD_CLASS_ENV, "build")],
    ))
    .expect_refusal(TIMEOUT);
    assert!(
        cross_build.stderr.contains("build-class holder"),
        "stderr={:?}",
        cross_build.stderr
    );
    outer_build.fds.close_all();
}

#[test]
fn acquire_shares_main_heavy_lock_across_linked_worktrees() {
    let repo = WorktreeFixture::new("grant-acquire-worktree");
    let expected_heavy = repo.main.join("build").join("continuation-heavy.lock");
    assert_eq!(repo.query_lock_path(&repo.main, &[]), expected_heavy);
    assert_eq!(repo.query_lock_path(&repo.worktree, &[]), expected_heavy);

    // Without PSIV_HEAVY_LOCK, main checkout acquires `<main>/build/continuation-heavy.lock`.
    let mut main_cmd = clean_command(GATE_BIN);
    main_cmd
        .current_dir(&repo.main)
        .args(["lock", "acquire", "--class", "exclusive"]);
    let (main_grant, _) = GrantChild::spawn(main_cmd).recv_grant_ok(TIMEOUT);
    assert_eq!(main_grant.grant.path, expected_heavy);
    assert_eq!(main_grant.grant.count, 1);

    assert_eq!(probe_lock_state(&expected_heavy), LockState::HeldExclusive);
    // A grant held by the client itself must be rejected before queueing.
    // Contend with a sibling on the main checkout's lock instead.
    main_grant.fds.close_all();
    crate::support::assert_released(&expected_heavy);
    let mut holder = crate::support::spawn_raw_holder(&expected_heavy, true, None);

    // Linked worktree acquires `--gate` against the exact same heavy lock without PSIV_HEAVY_LOCK.
    let mut wt_cmd = clean_command(GATE_BIN);
    wt_cmd
        .current_dir(&repo.nested)
        .args(["lock", "acquire", "--class", "exclusive", "--gate"]);
    let mut waiter = GrantChild::spawn(wt_cmd);
    let wait_line = waiter.read_stdout_until(TIMEOUT, |line| {
        line.contains(expected_heavy.to_string_lossy().as_ref())
            && line.contains("this waiter: exclusive, gate")
    });
    assert!(
        wait_line.contains("0 waiter(s) ahead"),
        "unexpected worktree wait line: {wait_line:?}"
    );
    wait_for_queued(&expected_heavy, waiter.pid(), TIMEOUT);
    assert!(waiter.is_alive());

    holder.release_ok(TIMEOUT);
    let (wt_grant, out) = waiter.recv_grant_ok(TIMEOUT);
    assert!(out.stderr.is_empty(), "stderr={:?}", out.stderr);
    assert_eq!(wt_grant.grant.path, expected_heavy);
    assert_eq!(wt_grant.grant.lock_class, "exclusive");
    assert_eq!(wt_grant.grant.count, 1);
    wt_grant.fds.close_all();
    crate::support::assert_released(&expected_heavy);
}

#[test]
fn acquire_refuses_active_raw_self_held_exclusive_and_shared_for_exclusive_and_excl_for_shared() {
    let cases = [
        ("direct-excl-for-excl", true, false, "exclusive"),
        ("direct-shared-for-excl", false, false, "exclusive"),
        ("direct-excl-for-build", true, false, "build"),
        ("hardlink-excl-for-excl", true, true, "exclusive"),
        ("hardlink-shared-for-excl", false, true, "exclusive"),
        ("hardlink-excl-for-build", true, true, "build"),
    ];

    for (label, raw_exclusive, use_hard_link, req_class) in cases {
        let fx = LockFixture::new(&format!("grant-self-raw-{label}"));
        fs::write(fx.lock(), "").expect("seed lock file");
        let hold_path = if use_hard_link {
            let link = fx.root().join("build").join("raw-alias.lock");
            fs::hard_link(fx.lock(), &link).expect("create hard link");
            link
        } else {
            fx.lock().to_path_buf()
        };

        let child = GrantChild::spawn_under_raw_self_held(
            fx.lock(),
            &hold_path,
            raw_exclusive,
            &["acquire", "--class", req_class],
            &[],
        );
        let child_pid = child.pid().to_string();
        let out = child.expect_refusal(TIMEOUT);
        assert!(
            out.stdout.ends_with("starting lock CLI\n"),
            "{label}: stdout={:?}",
            out.stdout
        );
        assert!(
            out.stderr.contains(&fx.lock_str()) && out.stderr.contains(&child_pid),
            "{label}: expected lock path and self pid {child_pid} in refusal stderr: {:?}",
            out.stderr
        );
        assert_eq!(
            probe_lock_state(fx.lock()),
            LockState::Free,
            "{label}: lock must be free after refused helper exits"
        );
    }
}

/// Regression test for the self-held raw `LOCK_SH` + shared-class admission bug:
/// an unmarked inherited raw shared `flock(2)` (direct or hard link) must be
/// refused with exit 2 even when requesting a shared class (`build`), rather
/// than taking a second `LOCK_SH` on the fast path before checking `held_by_self`.
#[test]
fn acquire_refuses_active_raw_self_held_shared_descriptor_for_shared_class() {
    for (label, use_hard_link) in [("direct", false), ("hardlink", true)] {
        let fx = LockFixture::new(&format!("grant-self-raw-sh-sh-{label}"));
        fs::write(fx.lock(), "").expect("seed lock file");
        let hold_path = if use_hard_link {
            let link = fx.root().join("build").join("raw-shared-alias.lock");
            fs::hard_link(fx.lock(), &link).expect("create hard link");
            link
        } else {
            fx.lock().to_path_buf()
        };

        let child = GrantChild::spawn_under_raw_self_held(
            fx.lock(),
            &hold_path,
            false,
            &["acquire", "--class", "build"],
            &[],
        );
        let child_pid = child.pid().to_string();
        let out = child.expect_refusal(TIMEOUT);
        assert!(
            out.stdout.ends_with("starting lock CLI\n"),
            "{label}: stdout={:?}",
            out.stdout
        );
        assert!(
            out.stderr.contains(&fx.lock_str()) && out.stderr.contains(&child_pid),
            "{label}: expected lock path and self pid {child_pid} in refusal stderr: {:?}",
            out.stderr
        );
        assert_eq!(probe_lock_state(fx.lock()), LockState::Free);
    }
}

/// The requester's own compatible shared lock is *not* inherited by the
/// helper. Looking only in the helper's fdinfo misses this deadlock hazard.
#[test]
fn acquire_refuses_a_parent_shared_lock_even_on_a_cloexec_descriptor() {
    use std::os::fd::AsRawFd;
    let fx = LockFixture::new("grant-refuse-parent-shared");
    let file = fs::File::create(fx.lock()).unwrap();
    file.try_lock_shared().unwrap();
    assert_cloexec(file.as_raw_fd());
    let refused = GrantChild::spawn(acquire_cmd(&fx, "build", &[], &[])).expect_refusal(TIMEOUT);
    assert!(
        refused.stderr.contains(&std::process::id().to_string()),
        "{refused:?}"
    );
    assert!(refused.stderr.contains(&fx.lock_str()), "{refused:?}");
    assert_eq!(probe_lock_state(fx.lock()), LockState::HeldShared);
    file.unlock().unwrap();
    assert_eq!(probe_lock_state(fx.lock()), LockState::Free);
}
