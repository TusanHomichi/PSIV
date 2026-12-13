//! Godot slot-cap sharing, `--slots N` multi-slot acquisition and validation,
//! nested slot rules, and slot-cap mismatch enforcement.

use crate::harness::{
    EXIT_HELD_BY_PARENT, GATE_BIN, GODOT_SLOTS_ENV, LockFixture, TIMEOUT, UNITS_ENV,
    run_output_timeout, wait_until,
};
use crate::helper::{
    append_order_inner_envs, exec_with_env_helper, probe_env_helper_envs, self_helper_argv,
};
use crate::probes::{held_numbered_files, sidecar_path};

#[test]
fn godot_holders_share_up_to_cap_and_exclude_exclusive() {
    let fx = LockFixture::new("lock-slots-cap");
    let cap = [(GODOT_SLOTS_ENV, "2")];
    let mut one = fx.spawn_holder("godot", &[], &cap);
    let mut two = fx.spawn_holder("godot", &[], &cap);
    assert_eq!(held_numbered_files(fx.lock(), "godot").len(), 2);

    let (mut third, _) = fx.spawn_waiter("third", "godot", &[], &cap);
    let (exclusive, _) = fx.spawn_waiter("exclusive", "exclusive", &[], &cap);

    one.release_ok(TIMEOUT);
    let third_out = third.wait_with_output(TIMEOUT);
    assert_eq!(
        third_out.status.code(),
        Some(0),
        "stderr={:?}",
        third_out.stderr
    );
    assert_eq!(
        fx.granted(),
        vec!["third"],
        "remaining godot holder must keep excluding exclusive waiter"
    );

    two.release_ok(TIMEOUT);
    assert_eq!(fx.finish(&mut [exclusive]), vec!["third", "exclusive"]);
    assert!(held_numbered_files(fx.lock(), "godot").is_empty());
}

#[test]
fn larger_godot_cap_admits_three_concurrent_holders() {
    let fx = LockFixture::new("lock-slots-cap-3");
    let cap = [(GODOT_SLOTS_ENV, "3")];
    let mut h1 = fx.spawn_holder("godot", &[], &cap);
    let mut h2 = fx.spawn_holder("godot", &[], &cap);
    let mut h3 = fx.spawn_holder("godot", &[], &cap);
    assert_eq!(held_numbered_files(fx.lock(), "godot").len(), 3);
    h1.release_ok(TIMEOUT);
    h2.release_ok(TIMEOUT);
    h3.release_ok(TIMEOUT);
    assert!(held_numbered_files(fx.lock(), "godot").is_empty());
}

#[test]
fn exclusive_holder_excludes_godot_runs() {
    let fx = LockFixture::new("lock-slots-excl");
    let mut holder = fx.spawn_holder("exclusive", &[], &[]);
    let (godot, _) = fx.spawn_waiter("godot", "godot", &[], &[]);
    assert!(fx.granted().is_empty());

    holder.release_ok(TIMEOUT);
    assert_eq!(fx.finish(&mut [godot]), vec!["godot"]);
}

#[test]
fn godot_slots_flag_shares_capacity_and_exports_slot_count() {
    let fx = LockFixture::new("lock-slots-multi");
    let cap = [(GODOT_SLOTS_ENV, "3")];

    // Verify `--slots 2` exports PSIV_HEAVY_LOCK_SLOTS=2 and holds 2 slot files.
    let mut probe = fx.lock_cmd(&["run", "--class", "godot", "--slots", "2", "--"], &cap);
    probe.args(self_helper_argv());
    for (key, val) in probe_env_helper_envs("SLOTS_PROBED", "", 0) {
        probe.env(key, val);
    }
    let probe_out = run_output_timeout(probe, TIMEOUT);
    assert_eq!(
        probe_out.status.code(),
        Some(0),
        "stderr={:?}",
        probe_out.stderr
    );
    assert!(probe_out.stdout.contains("PROBE_CLASS=godot"));
    assert!(probe_out.stdout.contains("PROBE_SLOTS=2"));
    assert!(probe_out.stdout.contains("PROBE_LOCK_STATE=HeldShared"));

    // Concurrent `--slots 2` + `--slots 1` fills cap=3; another `--slots 1` waits.
    let mut pair = fx.spawn_holder("godot", &["--slots", "2"], &cap);
    assert_eq!(held_numbered_files(fx.lock(), "godot").len(), 2);
    let mut single = fx.spawn_holder("godot", &["--slots", "1"], &cap);
    assert_eq!(held_numbered_files(fx.lock(), "godot").len(), 3);

    let (fourth, _) = fx.spawn_waiter("fourth", "godot", &["--slots", "1"], &cap);
    assert!(fx.granted().is_empty());

    pair.release_ok(TIMEOUT);
    assert_eq!(fx.finish(&mut [fourth]), vec!["fourth"]);
    single.release_ok(TIMEOUT);
    assert!(held_numbered_files(fx.lock(), "godot").is_empty());
}

#[test]
fn godot_slots_acquisition_is_all_or_none_and_blocks_smaller_arrivals() {
    let fx = LockFixture::new("lock-slots-all-or-none");
    let cap = [(GODOT_SLOTS_ENV, "2")];
    let mut one = fx.spawn_holder("godot", &["--slots", "1"], &cap);
    assert_eq!(held_numbered_files(fx.lock(), "godot").len(), 1);

    // Head asks for 2 slots while only 1 is free: must wait and release partial slots.
    let (mut need_two, _) = fx.spawn_waiter("need-two", "godot", &["--slots", "2"], &cap);
    // Smaller arrival that would fit in the 1 free slot must still queue behind head.
    let (need_one, need_one_line) = fx.spawn_waiter("need-one", "godot", &["--slots", "1"], &cap);
    assert!(
        need_one_line.contains("1 waiter(s) ahead"),
        "smaller godot arrival must queue behind waiting multi-slot head: {need_one_line:?}"
    );
    wait_until(
        TIMEOUT,
        "waiting multi-slot head to leave only the holder's 1 slot locked",
        || (held_numbered_files(fx.lock(), "godot").len() == 1).then_some(()),
    );
    assert!(need_two.is_alive());
    assert!(fx.granted().is_empty());

    one.release_ok(TIMEOUT);
    assert_eq!(
        fx.finish(&mut [need_two, need_one]),
        vec!["need-two", "need-one"]
    );
    assert!(held_numbered_files(fx.lock(), "godot").is_empty());
}

#[test]
fn godot_slots_validation_rejects_zero_overflow_and_budget_overflow() {
    let fx = LockFixture::new("lock-slots-invalid");

    // `--slots 0` is invalid.
    let zero = fx.immediate("zero", "godot", &["--slots", "0"], &[]);
    assert_eq!(zero.status.code(), Some(2), "stderr={:?}", zero.stderr);
    assert!(fx.granted().is_empty());
    assert!(!fx.lock().exists());

    // `--slots 4` exceeds `PSIV_GODOT_SLOTS=3`.
    let over_cap = fx.immediate(
        "over-cap",
        "godot",
        &["--slots", "4"],
        &[(GODOT_SLOTS_ENV, "3")],
    );
    assert_eq!(
        over_cap.status.code(),
        Some(2),
        "stderr={:?}",
        over_cap.stderr
    );
    assert!(fx.granted().is_empty());
    assert!(!fx.lock().exists());

    // `--slots 13` fits `PSIV_GODOT_SLOTS=15` but exceeds `PSIV_LOCK_UNITS=12`.
    let over_budget = fx.immediate(
        "over-budget",
        "godot",
        &["--slots", "13"],
        &[(GODOT_SLOTS_ENV, "15"), (UNITS_ENV, "12")],
    );
    assert_eq!(
        over_budget.status.code(),
        Some(2),
        "stderr={:?}",
        over_budget.stderr
    );
    assert!(fx.granted().is_empty());
    assert!(!fx.lock().exists());

    // Invalid `PSIV_GODOT_SLOTS=0` runs nothing and takes no lock.
    let bad_env = fx.immediate("bad-env", "godot", &[], &[(GODOT_SLOTS_ENV, "0")]);
    assert!(
        !bad_env.status.success(),
        "PSIV_GODOT_SLOTS=0 must fail: stderr={:?}",
        bad_env.stderr
    );
    assert!(fx.granted().is_empty());
    assert!(!fx.lock().exists());
}

fn nested_godot_run_args(slots: &str) -> Vec<String> {
    let mut args = vec![
        "lock".to_owned(),
        "run".to_owned(),
        "--class".to_owned(),
        "godot".to_owned(),
        "--slots".to_owned(),
        slots.to_owned(),
        "--".to_owned(),
    ];
    args.extend(
        self_helper_argv()
            .into_iter()
            .map(|a| a.to_string_lossy().into_owned()),
    );
    args
}

#[test]
fn nested_godot_under_exclusive_honors_raised_cap_and_under_godot_enforces_parent_slots() {
    let fx = LockFixture::new("lock-slots-nested");

    // 1. Exclusive outer (cap 3) -> nested godot --slots 4 with raised cap 4 succeeds.
    let inner_four = nested_godot_run_args("4");
    let probe_four = probe_env_helper_envs("NESTED_EXCL_GODOT", "", 0);
    let (argv1, envs1) =
        exec_with_env_helper(GODOT_SLOTS_ENV, "4", GATE_BIN, &inner_four, &probe_four);
    let mut cmd1 = fx.lock_cmd(
        &["run", "--class", "exclusive", "--"],
        &[(GODOT_SLOTS_ENV, "3")],
    );
    cmd1.args(argv1);
    for (k, v) in envs1 {
        cmd1.env(k, v);
    }
    let out1 = run_output_timeout(cmd1, TIMEOUT);
    assert_eq!(out1.status.code(), Some(0), "stderr={:?}", out1.stderr);
    assert!(out1.stdout.contains("PROBE_CLASS=exclusive"));
    assert!(out1.stdout.contains("NESTED_EXCL_GODOT"));

    // 2. Shared godot --slots 2 -> nested godot --slots 2 (even with cap 4) stays at 2 slots.
    let inner_two = nested_godot_run_args("2");
    let probe_two = probe_env_helper_envs("NESTED_GODOT_TWO", "", 0);
    let (argv2, envs2) =
        exec_with_env_helper(GODOT_SLOTS_ENV, "4", GATE_BIN, &inner_two, &probe_two);
    let mut cmd2 = fx.lock_cmd(
        &["run", "--class", "godot", "--slots", "2", "--"],
        &[(GODOT_SLOTS_ENV, "3")],
    );
    cmd2.args(argv2);
    for (k, v) in envs2 {
        cmd2.env(k, v);
    }
    let out2 = run_output_timeout(cmd2, TIMEOUT);
    assert_eq!(out2.status.code(), Some(0), "stderr={:?}", out2.stderr);
    assert!(out2.stdout.contains("PROBE_CLASS=godot"));
    assert!(out2.stdout.contains("PROBE_SLOTS=2"));
    assert!(out2.stdout.contains("NESTED_GODOT_TWO"));

    // 3. Strict safety: shared godot --slots 2 -> nested godot --slots 3 must be refused.
    let inner_three = nested_godot_run_args("3");
    let append_three = append_order_inner_envs(fx.order(), "overflow-nested");
    let (argv3, envs3) =
        exec_with_env_helper(GODOT_SLOTS_ENV, "4", GATE_BIN, &inner_three, &append_three);
    let mut cmd3 = fx.lock_cmd(
        &["run", "--class", "godot", "--slots", "2", "--"],
        &[(GODOT_SLOTS_ENV, "3")],
    );
    cmd3.args(argv3);
    for (k, v) in envs3 {
        cmd3.env(k, v);
    }
    let out3 = run_output_timeout(cmd3, TIMEOUT);
    assert_eq!(
        out3.status.code(),
        Some(EXIT_HELD_BY_PARENT),
        "nested godot requesting more slots than parent holds must exit 2: stderr={:?}",
        out3.stderr
    );
    assert!(fx.granted().is_empty());
    crate::probes::assert_released(fx.lock());
}

#[test]
fn held_slot_beyond_cap_is_refused_and_matching_cap_proceeds() {
    let fx = LockFixture::new("lock-slots-beyond");
    let slot3 = sidecar_path(fx.lock(), ".godot3");
    let mut held = fx.spawn_raw_holder(&slot3, true, None);

    let refused = fx.immediate("small-cap", "godot", &[], &[(GODOT_SLOTS_ENV, "3")]);
    assert_eq!(
        refused.status.code(),
        Some(EXIT_HELD_BY_PARENT),
        "stderr={:?}",
        refused.stderr
    );
    assert!(fx.granted().is_empty());

    // Negative control: same cap as the slot holder proceeds.
    let ok = fx.immediate("same-cap", "godot", &[], &[(GODOT_SLOTS_ENV, "4")]);
    assert_eq!(ok.status.code(), Some(0), "stderr={:?}", ok.stderr);
    assert_eq!(fx.granted(), vec!["same-cap"]);

    held.release_ok(TIMEOUT);
}

#[test]
fn larger_cap_arrival_is_refused_by_recorded_holder_cap() {
    let fx = LockFixture::new("lock-slots-recorded-cap");
    let mut holder = fx.spawn_holder("godot", &[], &[(GODOT_SLOTS_ENV, "3")]);

    let refused = fx.immediate("cap-5", "godot", &[], &[(GODOT_SLOTS_ENV, "5")]);
    assert_eq!(
        refused.status.code(),
        Some(EXIT_HELD_BY_PARENT),
        "stderr={:?}",
        refused.stderr
    );
    assert!(
        refused.stderr.contains(GODOT_SLOTS_ENV),
        "mismatch message should name {GODOT_SLOTS_ENV}: {:?}",
        refused.stderr
    );
    assert!(fx.granted().is_empty());

    // Negative control: matching cap proceeds.
    let ok = fx.immediate("cap-3", "godot", &[], &[(GODOT_SLOTS_ENV, "3")]);
    assert_eq!(ok.status.code(), Some(0), "stderr={:?}", ok.stderr);
    assert_eq!(fx.granted(), vec!["cap-3"]);

    holder.release_ok(TIMEOUT);
}
