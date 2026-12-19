//! Memory-budget accounting (`PSIV_LOCK_UNITS`), shared-class coexistence,
//! cross-class nesting, budget mismatches, and unbudgeted class-file behavior.

use crate::harness::{
    BUILD_UNITS, CAPTURE_SLOTS_ENV, CAPTURE_UNITS, EXIT_HELD_BY_PARENT, EXTENSION_UNITS, GATE_BIN,
    HOST_BUDGET, LockFixture, PACK_UNITS, PYTHON_UNITS, SHARED_CLASSES, TIMEOUT, UNITS_ENV,
    run_output_timeout, wait_until,
};
use crate::helper::{probe_env_helper_envs, self_helper_argv};
use crate::probes::{LockState, held_numbered_files, probe_lock_state, sidecar_path};
use std::fs;

#[test]
fn class_unit_counts_match_measured_table() {
    let fx = LockFixture::new("lock-budget-table");
    let budget = [(UNITS_ENV, HOST_BUDGET)];

    let cases: [(&str, &[&str], usize, usize, LockState); 7] = [
        ("build", &[], BUILD_UNITS, 0, LockState::HeldShared),
        ("extension", &[], EXTENSION_UNITS, 0, LockState::HeldShared),
        ("capture", &[], CAPTURE_UNITS, 1, LockState::HeldShared),
        (
            "capture",
            &["--slots", "2"],
            CAPTURE_UNITS * 2,
            2,
            LockState::HeldShared,
        ),
        ("python", &[], PYTHON_UNITS, 0, LockState::HeldShared),
        ("pack", &[], PACK_UNITS, 0, LockState::HeldShared),
        ("exclusive", &[], 0, 0, LockState::HeldExclusive),
    ];

    for (lock_class, flags, expected_units, expected_slots, expected_state) in cases {
        let mut holder = fx.spawn_holder(lock_class, flags, &budget);
        assert_eq!(
            probe_lock_state(fx.lock()),
            expected_state,
            "class={lock_class} flags={flags:?}"
        );
        assert_eq!(
            held_numbered_files(fx.lock(), "unit").len(),
            expected_units,
            "unit count mismatch for class={lock_class} flags={flags:?}"
        );
        assert_eq!(
            held_numbered_files(fx.lock(), "capture").len(),
            expected_slots,
            "capture slot count mismatch for class={lock_class} flags={flags:?}"
        );
        holder.release_ok(TIMEOUT);
        assert!(held_numbered_files(fx.lock(), "unit").is_empty());
        assert!(held_numbered_files(fx.lock(), "capture").is_empty());
        crate::probes::assert_released(fx.lock());
    }
}

#[test]
fn build_and_capture_share_budget_and_insufficient_budget_waits() {
    let fx = LockFixture::new("lock-budget-share");
    let host = [(UNITS_ENV, HOST_BUDGET)];
    let mut capture = fx.spawn_holder("capture", &[], &host);
    let fast = fx.immediate("build", "build", &[], &host);
    assert_eq!(fast.status.code(), Some(0), "stderr={:?}", fast.stderr);
    assert!(
        !fast.stderr.to_ascii_lowercase().contains("waiting"),
        "build should not wait beside capture under host budget: {:?}",
        fast.stderr
    );
    assert_eq!(fx.granted(), vec!["build"]);

    let mut build = fx.spawn_holder("build", &[], &host);
    assert_eq!(
        held_numbered_files(fx.lock(), "unit").len(),
        CAPTURE_UNITS + BUILD_UNITS
    );
    build.release_ok(TIMEOUT);
    capture.release_ok(TIMEOUT);

    // Negative control: under budget=12 (extension alone), capture makes extension wait.
    let tight_fx = LockFixture::new("lock-budget-tight");
    let tight_str = EXTENSION_UNITS.to_string();
    let tight = [(UNITS_ENV, tight_str.as_str())];
    let mut g = tight_fx.spawn_holder("capture", &[], &tight);
    let (mut ext, _) = tight_fx.spawn_waiter("ext", "extension", &[], &tight);
    assert!(ext.is_alive());
    assert!(tight_fx.granted().is_empty());
    g.release_ok(TIMEOUT);
    assert_eq!(tight_fx.finish(&mut [ext]), vec!["ext"]);
}

#[test]
fn exclusive_excludes_every_shared_class_and_shared_excludes_exclusive() {
    let fx = LockFixture::new("lock-budget-excl-all");
    let host = [(UNITS_ENV, HOST_BUDGET)];

    // Negative control: with no holder, each shared class starts immediately.
    for lock_class in SHARED_CLASSES {
        let out = fx.immediate(&format!("free-{lock_class}"), lock_class, &[], &host);
        assert_eq!(out.status.code(), Some(0), "stderr={:?}", out.stderr);
        assert!(
            !out.stderr.to_ascii_lowercase().contains("waiting"),
            "free {lock_class} should not wait: {:?}",
            out.stderr
        );
    }

    let fx2 = LockFixture::new("lock-budget-excl-pairs");
    let mut expected = Vec::new();
    for lock_class in SHARED_CLASSES {
        let mut excl = fx2.spawn_holder("exclusive", &[], &host);
        let (shared_waiter, _) = fx2.spawn_waiter(lock_class, lock_class, &[], &host);
        excl.release_ok(TIMEOUT);
        expected.push(lock_class.to_owned());
        assert_eq!(fx2.finish(&mut [shared_waiter]), expected);

        let mut shared = fx2.spawn_holder(lock_class, &[], &host);
        let label = format!("exclusive-after-{lock_class}");
        let (excl_waiter, _) = fx2.spawn_waiter(&label, "exclusive", &[], &host);
        shared.release_ok(TIMEOUT);
        expected.push(label);
        assert_eq!(fx2.finish(&mut [excl_waiter]), expected);
    }
}

#[test]
fn full_budget_makes_every_shared_arrival_wait() {
    let fx = LockFixture::new("lock-budget-full");
    let pair_units = EXTENSION_UNITS + CAPTURE_UNITS;
    let pair_str = pair_units.to_string();
    let pair = [(UNITS_ENV, pair_str.as_str())];

    let mut ext = fx.spawn_holder("extension", &[], &pair);
    let mut capture = fx.spawn_holder("capture", &[], &pair);
    assert_eq!(held_numbered_files(fx.lock(), "unit").len(), pair_units);

    let (mut second_capture, _) = fx.spawn_waiter("second-capture", "capture", &[], &pair);
    assert!(second_capture.is_alive());
    assert!(held_numbered_files(fx.lock(), "unit").len() <= pair_units);
    assert!(fx.granted().is_empty());

    capture.release_ok(TIMEOUT);
    assert_eq!(fx.finish(&mut [second_capture]), vec!["second-capture"]);

    let (mut second_ext, _) = fx.spawn_waiter("second-ext", "extension", &[], &pair);
    assert!(second_ext.is_alive());
    assert_eq!(fx.granted(), vec!["second-capture"]);

    ext.release_ok(TIMEOUT);
    assert_eq!(
        fx.finish(&mut [second_ext]),
        vec!["second-capture", "second-ext"]
    );
}

#[test]
fn mixed_workload_shares_host_budget_with_negative_controls() {
    // 1. Host budget 16: build (7) + 2 capture (2) + python (3) = 12 fit; second build waits.
    let fx = LockFixture::new("lock-budget-mixed");
    let host = [(UNITS_ENV, HOST_BUDGET)];
    let mut b = fx.spawn_holder("build", &[], &host);
    let mut g1 = fx.spawn_holder("capture", &[], &host);
    let mut g2 = fx.spawn_holder("capture", &[], &host);
    let mut py = fx.spawn_holder("python", &[], &host);
    assert_eq!(
        held_numbered_files(fx.lock(), "unit").len(),
        BUILD_UNITS + 2 * CAPTURE_UNITS + PYTHON_UNITS
    );
    assert_eq!(held_numbered_files(fx.lock(), "capture").len(), 2);

    let (mut b2, _) = fx.spawn_waiter("second-build", "build", &[], &host);
    assert!(b2.is_alive());
    assert!(fx.granted().is_empty());
    b.release_ok(TIMEOUT);
    assert_eq!(fx.finish(&mut [b2]), vec!["second-build"]);
    g1.release_ok(TIMEOUT);
    g2.release_ok(TIMEOUT);
    py.release_ok(TIMEOUT);

    // 2. Negative control (1 unit short): extension (12) + 2 capture (2) = 14 under 16 makes python (3) wait.
    let short_fx = LockFixture::new("lock-budget-short");
    let short_units = EXTENSION_UNITS + 2 * CAPTURE_UNITS + PYTHON_UNITS - 1;
    let short_str = short_units.to_string();
    let short = [(UNITS_ENV, short_str.as_str())];
    let mut ext = short_fx.spawn_holder("extension", &[], &short);
    let mut sg1 = short_fx.spawn_holder("capture", &[], &short);
    let mut sg2 = short_fx.spawn_holder("capture", &[], &short);
    let (mut suite, _) = short_fx.spawn_waiter("suite", "python", &[], &short);
    assert!(suite.is_alive());
    assert!(short_fx.granted().is_empty());
    ext.release_ok(TIMEOUT);
    assert_eq!(short_fx.finish(&mut [suite]), vec!["suite"]);
    sg1.release_ok(TIMEOUT);
    sg2.release_ok(TIMEOUT);

    // 3. Negative control (room for 2 builds): budget 19 admits second build immediately.
    let room_fx = LockFixture::new("lock-budget-room");
    let room_units = BUILD_UNITS * 2 + 2 * CAPTURE_UNITS + PYTHON_UNITS;
    let room_str = room_units.to_string();
    let room = [(UNITS_ENV, room_str.as_str())];
    let mut rb = room_fx.spawn_holder("build", &[], &room);
    let mut rg1 = room_fx.spawn_holder("capture", &[], &room);
    let mut rg2 = room_fx.spawn_holder("capture", &[], &room);
    let mut rpy = room_fx.spawn_holder("python", &[], &room);
    let fast = room_fx.immediate("second-build", "build", &[], &room);
    assert_eq!(fast.status.code(), Some(0), "stderr={:?}", fast.stderr);
    assert!(!fast.stderr.to_ascii_lowercase().contains("waiting"));
    rb.release_ok(TIMEOUT);
    rg1.release_ok(TIMEOUT);
    rg2.release_ok(TIMEOUT);
    rpy.release_ok(TIMEOUT);
}

#[test]
fn extension_fits_beside_three_capture_runs_and_multi_slot_capture_budget_accounting() {
    let fx = LockFixture::new("lock-budget-ext-capture");
    let host = [(UNITS_ENV, HOST_BUDGET)];
    let mut g1 = fx.spawn_holder("capture", &[], &host);
    let mut g2 = fx.spawn_holder("capture", &[], &host);
    let mut g3 = fx.spawn_holder("capture", &[], &host);
    let ext_fast = fx.immediate("ext", "extension", &[], &host);
    assert_eq!(
        ext_fast.status.code(),
        Some(0),
        "stderr={:?}",
        ext_fast.stderr
    );
    assert!(!ext_fast.stderr.to_ascii_lowercase().contains("waiting"));
    assert_eq!(
        held_numbered_files(fx.lock(), "unit").len(),
        3 * CAPTURE_UNITS
    );
    g1.release_ok(TIMEOUT);
    g2.release_ok(TIMEOUT);
    g3.release_ok(TIMEOUT);

    // Negative control: extension (12) waits for build (7) under budget 16 (12 + 7 > 16).
    let mut build = fx.spawn_holder("build", &[], &host);
    let (mut ext_wait, _) = fx.spawn_waiter("ext-wait", "extension", &[], &host);
    assert!(ext_wait.is_alive());
    build.release_ok(TIMEOUT);
    assert_eq!(fx.finish(&mut [ext_wait]), vec!["ext", "ext-wait"]);

    // Multi-slot capture budget accounting: 12 + 2 = 14 fits under budget 14.
    let fit_fx = LockFixture::new("lock-budget-capture-slots-fit");
    let fit_env = [(UNITS_ENV, "14"), (CAPTURE_SLOTS_ENV, "3")];
    let mut ext14 = fit_fx.spawn_holder("extension", &[], &fit_env);
    let mut g2slot = fit_fx.spawn_holder("capture", &["--slots", "2"], &fit_env);
    assert_eq!(held_numbered_files(fit_fx.lock(), "unit").len(), 14);
    assert_eq!(held_numbered_files(fit_fx.lock(), "capture").len(), 2);
    g2slot.release_ok(TIMEOUT);
    ext14.release_ok(TIMEOUT);

    // Under budget 13, extension (12) leaves only 1 unit so `capture --slots 2` must wait
    // and release any probed capture slots while waiting.
    let tight_fx = LockFixture::new("lock-budget-capture-slots-tight");
    let tight_env = [(UNITS_ENV, "13"), (CAPTURE_SLOTS_ENV, "3")];
    let mut ext13 = tight_fx.spawn_holder("extension", &[], &tight_env);
    let (mut g2wait, _) = tight_fx.spawn_waiter("g2", "capture", &["--slots", "2"], &tight_env);
    wait_until(
        TIMEOUT,
        "capture --slots 2 waiter to hold 0 capture slots while blocked on units",
        || {
            held_numbered_files(tight_fx.lock(), "capture")
                .is_empty()
                .then_some(())
        },
    );
    assert!(g2wait.is_alive());
    ext13.release_ok(TIMEOUT);
    assert_eq!(tight_fx.finish(&mut [g2wait]), vec!["g2"]);
}

#[test]
fn pack_shares_budget_with_readers_while_exclusive_waits() {
    let fx = LockFixture::new("lock-budget-pack");
    let host = [(UNITS_ENV, HOST_BUDGET)];
    let mut b = fx.spawn_holder("build", &[], &host);
    let mut g = fx.spawn_holder("capture", &[], &host);
    let mut py = fx.spawn_holder("python", &[], &host);

    let pack = fx.immediate("pack", "pack", &[], &host);
    assert_eq!(pack.status.code(), Some(0), "stderr={:?}", pack.stderr);
    assert!(!pack.stderr.to_ascii_lowercase().contains("waiting"));
    assert_eq!(fx.granted(), vec!["pack"]);
    b.release_ok(TIMEOUT);
    g.release_ok(TIMEOUT);

    // Negative control: exclusive waits for python reader.
    let (mut excl, _) = fx.spawn_waiter("excl", "exclusive", &[], &host);
    assert!(excl.is_alive());
    py.release_ok(TIMEOUT);
    assert_eq!(fx.finish(&mut [excl]), vec!["pack", "excl"]);
}

#[test]
fn build_arrival_queues_behind_waiting_exclusive_run() {
    let fx = LockFixture::new("lock-budget-build-behind-excl");
    let host = [(UNITS_ENV, HOST_BUDGET)];
    let mut build = fx.spawn_holder("build", &[], &host);
    let (exclusive, _) = fx.spawn_waiter("exclusive", "exclusive", &[], &host);
    let (later, later_line) = fx.spawn_waiter("later", "build", &[], &host);
    assert!(later_line.contains("1 waiter(s) ahead"));

    build.release_ok(TIMEOUT);
    assert_eq!(
        fx.finish(&mut [exclusive, later]),
        vec!["exclusive", "later"]
    );

    // Negative control: without the exclusive waiter, a second build starts at once.
    let mut build2 = fx.spawn_holder("build", &[], &host);
    let fast = fx.immediate("fast-build", "build", &[], &host);
    assert_eq!(fast.status.code(), Some(0), "stderr={:?}", fast.stderr);
    assert!(!fast.stderr.to_ascii_lowercase().contains("waiting"));
    build2.release_ok(TIMEOUT);
}

#[test]
fn capture_arrival_queues_behind_extension_head_waiting_for_units() {
    let fx = LockFixture::new("lock-budget-head-fairness");
    let units = (EXTENSION_UNITS + PYTHON_UNITS).to_string();
    let env = [(UNITS_ENV, units.as_str())];
    let mut py = fx.spawn_holder("python", &[], &env);
    let mut g = fx.spawn_holder("capture", &[], &env);

    // 4 of 15 held (11 free): extension (12) waits as head for units.
    let (ext, _) = fx.spawn_waiter("extension", "extension", &[], &env);
    // capture (1) would fit in 11 free units, but must queue behind extension head.
    let (later, later_line) = fx.spawn_waiter("later-capture", "capture", &[], &env);
    assert!(later_line.contains("1 waiter(s) ahead"));
    assert!(fx.granted().is_empty());

    g.release_ok(TIMEOUT);
    assert_eq!(
        fx.finish(&mut [ext, later]),
        vec!["extension", "later-capture"]
    );

    // Negative control: without extension waiting, capture starts immediately.
    let mut g2 = fx.spawn_holder("capture", &[], &env);
    let fast = fx.immediate("fast-capture", "capture", &[], &env);
    assert_eq!(fast.status.code(), Some(0), "stderr={:?}", fast.stderr);
    assert!(!fast.stderr.to_ascii_lowercase().contains("waiting"));
    g2.release_ok(TIMEOUT);
    py.release_ok(TIMEOUT);
}

#[test]
fn cross_class_nesting_refused_and_same_or_exclusive_nesting_allowed() {
    let fx = LockFixture::new("lock-budget-nesting");
    let host = [(UNITS_ENV, HOST_BUDGET)];

    for (held, requested) in [
        ("capture", "build"),
        ("build", "capture"),
        ("build", "exclusive"),
        ("capture", "exclusive"),
        ("python", "build"),
    ] {
        let mut cmd = fx.lock_cmd(
            &[
                "run", "--class", held, "--", GATE_BIN, "lock", "run", "--class", requested,
            ],
            &host,
        );
        fx.attach_append_order(&mut cmd, &format!("{held}-{requested}"));
        let out = run_output_timeout(cmd, TIMEOUT);
        assert_eq!(
            out.status.code(),
            Some(EXIT_HELD_BY_PARENT),
            "held={held} requested={requested}: stderr={:?}",
            out.stderr
        );
        assert!(
            out.stderr.contains(held) && out.stderr.contains(requested),
            "refusal should name both classes ({held}, {requested}): {:?}",
            out.stderr
        );
    }
    assert!(fx.granted().is_empty());

    // Negative controls: same-class and exclusive-parent nesting succeed.
    for (held, requested) in [("build", "build"), ("exclusive", "build")] {
        let mut cmd = fx.lock_cmd(
            &[
                "run", "--class", held, "--", GATE_BIN, "lock", "run", "--class", requested, "--",
            ],
            &host,
        );
        cmd.args(self_helper_argv());
        for (k, v) in probe_env_helper_envs("NEST_OK", "", 0) {
            cmd.env(k, v);
        }
        let out = run_output_timeout(cmd, TIMEOUT);
        assert_eq!(
            out.status.code(),
            Some(0),
            "held={held} requested={requested}: stderr={:?}",
            out.stderr
        );
        assert!(out.stdout.contains(&format!("PROBE_CLASS={held}")));
        assert!(out.stdout.contains("NEST_OK"));
    }
}

#[test]
fn capture_waiting_for_units_holds_no_slot_and_unit_mismatch_releases_slot_and_main_lock() {
    // 1. All 12 units filled -> waiting capture releases any probed slot file.
    let fx = LockFixture::new("lock-budget-slot-rollback");
    let tight = [(UNITS_ENV, "12")];
    let mut ext = fx.spawn_holder("extension", &[], &tight);
    let (mut capture, _) = fx.spawn_waiter("capture", "capture", &[], &tight);
    wait_until(
        TIMEOUT,
        "capture waiter blocked on units to release probed capture slots",
        || {
            held_numbered_files(fx.lock(), "capture")
                .is_empty()
                .then_some(())
        },
    );
    assert!(capture.is_alive());
    ext.release_ok(TIMEOUT);
    assert_eq!(fx.finish(&mut [capture]), vec!["capture"]);

    // 2. Unit budget mismatch after taking a slot releases both the slot and main lock file.
    let mis_fx = LockFixture::new("lock-budget-mismatch-cleanup");
    let unit0 = sidecar_path(mis_fx.lock(), ".unit0");
    let mut foreign = mis_fx.spawn_raw_holder(&unit0, true, Some("17 build"));
    let refused = mis_fx.immediate("mismatch", "capture", &[], &[(UNITS_ENV, "16")]);
    assert_eq!(
        refused.status.code(),
        Some(EXIT_HELD_BY_PARENT),
        "stderr={:?}",
        refused.stderr
    );
    assert!(mis_fx.granted().is_empty());
    assert!(
        held_numbered_files(mis_fx.lock(), "capture").is_empty(),
        "mismatch must release capture slot"
    );
    assert_ne!(probe_lock_state(mis_fx.lock()), LockState::HeldShared);
    assert_ne!(probe_lock_state(mis_fx.lock()), LockState::HeldExclusive);
    foreign.release_ok(TIMEOUT);

    // 3. Negative control: a granted capture holder holds `.capture0`.
    let mut ok = mis_fx.spawn_holder("capture", &[], &[(UNITS_ENV, "16")]);
    assert_eq!(
        held_numbered_files(mis_fx.lock(), "capture"),
        vec![format!(
            "{}.capture0",
            mis_fx.lock().file_name().expect("name").to_string_lossy()
        )]
    );
    ok.release_ok(TIMEOUT);
}

#[test]
fn killed_holders_units_return_immediately() {
    let fx = LockFixture::new("lock-budget-sigkill");
    let tight = [(UNITS_ENV, "12")];
    let mut holder = fx.spawn_holder("extension", &[], &tight);
    assert_eq!(
        held_numbered_files(fx.lock(), "unit").len(),
        EXTENSION_UNITS
    );

    holder.kill_and_wait(TIMEOUT);
    assert!(held_numbered_files(fx.lock(), "unit").is_empty());

    let fast = fx.immediate("after-kill", "extension", &[], &tight);
    assert_eq!(fast.status.code(), Some(0), "stderr={:?}", fast.stderr);
    assert!(!fast.stderr.to_ascii_lowercase().contains("waiting"));
    assert_eq!(fx.granted(), vec!["after-kill"]);

    // Negative control: a live holder retains its units and makes the next run wait.
    let mut live = fx.spawn_holder("extension", &[], &tight);
    let (mut waiter, _) = fx.spawn_waiter("after-live", "extension", &[], &tight);
    assert!(waiter.is_alive());
    assert_eq!(fx.granted(), vec!["after-kill"]);
    live.release_ok(TIMEOUT);
    assert_eq!(fx.finish(&mut [waiter]), vec!["after-kill", "after-live"]);
}

#[test]
fn budget_mismatch_refused_and_matching_budget_proceeds() {
    let fx = LockFixture::new("lock-budget-mismatch");
    let mut holder = fx.spawn_holder("build", &[], &[(UNITS_ENV, "16")]);

    let refused = fx.immediate("other", "build", &[], &[(UNITS_ENV, "20")]);
    assert_eq!(
        refused.status.code(),
        Some(EXIT_HELD_BY_PARENT),
        "stderr={:?}",
        refused.stderr
    );
    assert!(
        refused.stderr.contains(UNITS_ENV),
        "budget mismatch should name {UNITS_ENV}: {:?}",
        refused.stderr
    );
    assert!(fx.granted().is_empty());

    // Negative control: matching budget proceeds.
    let ok = fx.immediate("same", "build", &[], &[(UNITS_ENV, "16")]);
    assert_eq!(ok.status.code(), Some(0), "stderr={:?}", ok.stderr);
    assert_eq!(fx.granted(), vec!["same"]);
    holder.release_ok(TIMEOUT);
}

#[test]
fn budget_below_largest_class_refused_and_empty_env_is_unbudgeted() {
    let fx = LockFixture::new("lock-budget-min");
    let too_small = (EXTENSION_UNITS - 1).to_string();
    let bad = fx.immediate("too-small", "build", &[], &[(UNITS_ENV, &too_small)]);
    assert!(
        !bad.status.success(),
        "budget below largest shared class must fail: stderr={:?}",
        bad.stderr
    );
    assert!(fx.granted().is_empty());
    assert!(!fx.lock().exists());

    let min_str = EXTENSION_UNITS.to_string();
    let ok = fx.immediate("min-ok", "build", &[], &[(UNITS_ENV, &min_str)]);
    assert_eq!(ok.status.code(), Some(0), "stderr={:?}", ok.stderr);

    // Empty `PSIV_LOCK_UNITS=""` behaves as unset (no budget): two extension builds share.
    let mut e1 = fx.spawn_holder("extension", &[], &[(UNITS_ENV, "")]);
    let mut e2 = fx.spawn_holder("extension", &[], &[(UNITS_ENV, "")]);
    assert!(held_numbered_files(fx.lock(), "unit").is_empty());
    e1.release_ok(TIMEOUT);
    e2.release_ok(TIMEOUT);
}

#[test]
fn no_budget_shared_holders_never_wait_use_class_files_and_do_not_block_budgeted_holders() {
    let fx = LockFixture::new("lock-no-budget");
    let mut e1 = fx.spawn_holder("extension", &[], &[]);
    let mut e2 = fx.spawn_holder("extension", &[], &[]);
    let mut b = fx.spawn_holder("build", &[], &[]);
    let mut py = fx.spawn_holder("python", &[], &[]);

    let pack = fx.immediate("pack", "pack", &[], &[]);
    assert_eq!(pack.status.code(), Some(0), "stderr={:?}", pack.stderr);
    assert!(!pack.stderr.to_ascii_lowercase().contains("waiting"));
    assert!(held_numbered_files(fx.lock(), "unit").is_empty());

    let class_files = held_numbered_files(fx.lock(), "class");
    assert_eq!(
        class_files.len(),
        4,
        "expected 4 held class files: {class_files:?}"
    );
    let class0_body = fs::read_to_string(sidecar_path(fx.lock(), ".class0")).expect("read .class0");
    assert_eq!(class0_body.trim(), "none extension");

    // A budgeted holder does not count unbudgeted holders' class files against its budget.
    let budgeted = fx.immediate(
        "budgeted-ext",
        "extension",
        &[],
        &[(UNITS_ENV, HOST_BUDGET)],
    );
    assert_eq!(
        budgeted.status.code(),
        Some(0),
        "stderr={:?}",
        budgeted.stderr
    );
    assert!(!budgeted.stderr.to_ascii_lowercase().contains("waiting"));

    // Exclusive still waits for unbudgeted shared holders.
    e1.release_ok(TIMEOUT);
    e2.release_ok(TIMEOUT);
    py.release_ok(TIMEOUT);
    let (mut excl, _) = fx.spawn_waiter("excl", "exclusive", &[], &[]);
    assert!(excl.is_alive());
    b.release_ok(TIMEOUT);
    assert_eq!(fx.finish(&mut [excl]), vec!["pack", "budgeted-ext", "excl"]);
    assert!(held_numbered_files(fx.lock(), "class").is_empty());

    // Exclusive takes only the main lock file (no class, unit, or capture sidecars).
    let mut solo = fx.spawn_holder("exclusive", &[], &[]);
    assert_eq!(probe_lock_state(fx.lock()), LockState::HeldExclusive);
    assert!(held_numbered_files(fx.lock(), "class").is_empty());
    assert!(held_numbered_files(fx.lock(), "unit").is_empty());
    assert!(held_numbered_files(fx.lock(), "capture").is_empty());
    solo.release_ok(TIMEOUT);

    // Negative control: under the host budget, a second extension build DOES wait.
    let mut b_e1 = fx.spawn_holder("extension", &[], &[(UNITS_ENV, HOST_BUDGET)]);
    let (mut b_e2, _) =
        fx.spawn_waiter("second-ext", "extension", &[], &[(UNITS_ENV, HOST_BUDGET)]);
    assert!(b_e2.is_alive());
    b_e1.release_ok(TIMEOUT);
    assert_eq!(
        fx.finish(&mut [b_e2]),
        vec!["pack", "budgeted-ext", "excl", "second-ext"]
    );
}
