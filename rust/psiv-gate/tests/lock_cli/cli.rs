//! CLI contract tests: class validation, `--log` stream routing, shell exit
//! codes for signals/spawn failures, and `status` output.

use crate::harness::{
    CAPTURE_SLOTS_ENV, EXIT_HELD_BY_PARENT, GATE_BIN, HOST_BUDGET, LOCK_CLASSES, LockFixture,
    ManagedChild, TIMEOUT, UNITS_ENV, run_output_timeout,
};
use crate::helper::{
    probe_env_helper_envs, self_helper_argv, self_sigterm_envs, streams_and_exit_envs,
};
use crate::probes::{LockState, probe_lock_state, queue_dir, wait_for_queued};
use std::fs;
use std::os::unix::fs::PermissionsExt;

#[test]
fn slots_reports_capacity_without_creating_a_reservation() {
    let fx = LockFixture::new("lock-cli-slots");
    for (cap, expected) in [(None, "3\n"), (Some(""), "3\n"), (Some("2"), "2\n")] {
        let env = cap.map(|n| (CAPTURE_SLOTS_ENV, n));
        let out = run_output_timeout(fx.lock_cmd(&["slots"], env.as_slice()), TIMEOUT);
        assert!(out.status.success(), "{out:?}");
        assert_eq!(out.stdout, expected);
        assert!(out.stderr.is_empty(), "{out:?}");
    }
    for cap in ["0", "-1", "bad"] {
        let out = run_output_timeout(
            fx.lock_cmd(&["slots"], &[(CAPTURE_SLOTS_ENV, cap)]),
            TIMEOUT,
        );
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        assert!(out.stdout.is_empty(), "{out:?}");
        assert!(out.stderr.contains(CAPTURE_SLOTS_ENV), "{out:?}");
    }
    assert!(!fx.lock().exists());
}

#[test]
fn run_without_class_or_command_or_invalid_class_exits_2_and_creates_no_lock() {
    let fx = LockFixture::new("lock-cli-class-validation");

    // Missing `--class`: prints every class name and runs nothing.
    let mut missing_class = fx.lock_cmd(&["run"], &[]);
    fx.attach_append_order(&mut missing_class, "classless");
    let out = run_output_timeout(missing_class, TIMEOUT);
    assert_eq!(out.status.code(), Some(2), "stderr={:?}", out.stderr);
    for name in LOCK_CLASSES {
        assert!(
            out.stderr.contains(name),
            "usage should list class {name:?}: stderr={:?}",
            out.stderr
        );
    }
    assert!(fx.granted().is_empty());
    assert!(!fx.lock().exists(), "no lock file should be created");

    // Missing command after `--`.
    let missing_cmd = run_output_timeout(
        fx.lock_cmd(&["run", "--class", "exclusive", "--"], &[]),
        TIMEOUT,
    );
    assert_eq!(
        missing_cmd.status.code(),
        Some(2),
        "stderr={:?}",
        missing_cmd.stderr
    );
    assert!(!fx.lock().exists());

    // Invalid class names, including the retired `godot` class.
    for invalid in ["bogus", "godot"] {
        let mut bad = fx.lock_cmd(&["run", "--class", invalid], &[]);
        fx.attach_append_order(&mut bad, invalid);
        let bad_out = run_output_timeout(bad, TIMEOUT);
        assert_eq!(
            bad_out.status.code(),
            Some(2),
            "class={invalid} stderr={:?}",
            bad_out.stderr
        );
        assert!(
            bad_out.stderr.contains(&format!("lock class '{invalid}'")),
            "class={invalid} stderr={:?}",
            bad_out.stderr
        );
    }
    assert!(fx.granted().is_empty());
    assert!(!fx.lock().exists());

    // Negative control: valid `--class` runs.
    let ok = fx.immediate("classed", "exclusive", &[], &[]);
    assert_eq!(ok.status.code(), Some(0), "stderr={:?}", ok.stderr);
    assert_eq!(fx.granted(), vec!["classed"]);
}

#[test]
fn logged_build_waits_live_preserves_prior_log_until_grant_and_releases_after_exit() {
    let fx = LockFixture::new("lock-cli-log-live");
    let mut holder = fx.spawn_holder("exclusive", &[], &[]);
    let log = fx.root().join("build log");
    fs::write(&log, "previous run").expect("seed prior log");

    let mut cmd = fx.lock_cmd(
        &[
            "run",
            "--class",
            "build",
            "--log",
            log.to_str().expect("utf-8 log path"),
            "--",
        ],
        &[],
    );
    cmd.args(self_helper_argv());
    for (key, val) in probe_env_helper_envs("LOG_CHILD_OUT", "LOG_CHILD_ERR", 23) {
        cmd.env(key, val);
    }

    let mut child = ManagedChild::spawn(cmd);
    let wait_line = child.read_stderr_line(TIMEOUT);
    assert!(
        wait_line.contains(&fx.lock_str()),
        "waiting line should appear live on stderr: {wait_line:?}"
    );
    wait_for_queued(fx.lock(), child.pid(), TIMEOUT);
    assert_eq!(
        fs::read_to_string(&log).expect("read prior log"),
        "previous run",
        "log must not be truncated while waiting for the lock"
    );

    holder.release_ok(TIMEOUT);

    let done = child.wait_with_output(TIMEOUT);
    assert_eq!(done.status.code(), Some(23), "stderr={:?}", done.stderr);
    assert!(
        done.stdout.is_empty(),
        "child stdout must go to log: {:?}",
        done.stdout
    );
    assert!(
        !done.stderr.contains("LOG_CHILD_OUT") && !done.stderr.contains("LOG_CHILD_ERR"),
        "child streams must go to log, not stderr: {:?}",
        done.stderr
    );

    let log_text = fs::read_to_string(&log).expect("read completed log");
    assert!(
        !log_text.contains("previous run"),
        "log should be overwritten on grant"
    );
    assert!(log_text.contains(&format!("PROBE_HELD={}", fx.lock_str())));
    assert!(log_text.contains("PROBE_CLASS=build"));
    assert!(log_text.contains("PROBE_LOCK_STATE=HeldShared"));
    assert!(log_text.contains("LOG_CHILD_OUT"));
    assert!(log_text.contains("LOG_CHILD_ERR"));
    crate::probes::assert_released(fx.lock());
}

#[test]
fn refused_nested_run_leaves_log_untouched() {
    let fx = LockFixture::new("lock-cli-log-refused");
    let log = fx.root().join("refused.log");
    let mut cmd = fx.lock_cmd(
        &[
            "run",
            "--class",
            "python",
            "--",
            GATE_BIN,
            "lock",
            "run",
            "--class",
            "build",
            "--log",
            log.to_str().expect("utf-8 log path"),
        ],
        &[],
    );
    fx.attach_append_order(&mut cmd, "refused-build");
    let out = run_output_timeout(cmd, TIMEOUT);
    assert_eq!(
        out.status.code(),
        Some(EXIT_HELD_BY_PARENT),
        "stderr={:?}",
        out.stderr
    );
    assert!(
        out.stderr.contains("python"),
        "stderr should name parent class: {:?}",
        out.stderr
    );
    assert!(fx.granted().is_empty());
    assert!(!log.exists(), "refused run must not create the log file");
}

#[test]
fn log_open_failure_exits_1_runs_nothing_and_releases_lock() {
    let fx = LockFixture::new("lock-cli-log-open-fail");
    let log = fx.root().join("absent").join("build.log");
    let out = fx.immediate(
        "should-not-run",
        "build",
        &["--log", log.to_str().expect("utf-8 log path")],
        &[],
    );
    assert_eq!(out.status.code(), Some(1), "stderr={:?}", out.stderr);
    assert!(
        out.stderr.contains(log.to_str().expect("utf-8")),
        "stderr should name failing log path: {:?}",
        out.stderr
    );
    assert!(fx.granted().is_empty());
    assert_ne!(probe_lock_state(fx.lock()), LockState::HeldShared);
    assert_ne!(probe_lock_state(fx.lock()), LockState::HeldExclusive);
}

#[test]
fn without_log_child_keeps_streams_and_exit_code() {
    let fx = LockFixture::new("lock-cli-streams");
    let mut cmd = fx.lock_cmd(&["run", "--class", "build", "--"], &[]);
    cmd.args(self_helper_argv());
    for (key, val) in streams_and_exit_envs("OUT_STREAM_ONLY", "ERR_STREAM_ONLY", 7) {
        cmd.env(key, val);
    }
    let out = run_output_timeout(cmd, TIMEOUT);
    assert_eq!(out.status.code(), Some(7), "stderr={:?}", out.stderr);
    assert!(out.stdout.contains("OUT_STREAM_ONLY\n"));
    assert!(!out.stdout.contains("ERR_STREAM_ONLY"));
    assert_eq!(out.stderr, "ERR_STREAM_ONLY\n");
}

#[test]
fn signal_and_spawn_errors_use_shell_exit_codes() {
    let fx = LockFixture::new("lock-cli-exit-codes");
    let missing = fx.root().join("missing-binary");
    let denied = fx.root().join("nonexecutable-binary");
    fs::write(&denied, "not executable\n").expect("create non-executable");
    fs::set_permissions(&denied, fs::Permissions::from_mode(0o644)).expect("chmod 644");
    let log = fx.root().join("errors.log");

    for log_opt in [None, Some(log.as_path())] {
        let mut flags = Vec::new();
        if let Some(path) = log_opt {
            flags.push("--log");
            flags.push(path.to_str().expect("utf-8 log path"));
        }

        let mut sig_cmd = fx.lock_cmd(&["run", "--class", "build"], &[]);
        sig_cmd.args(&flags).arg("--").args(self_helper_argv());
        for (key, val) in self_sigterm_envs() {
            sig_cmd.env(key, val);
        }
        let sig_out = run_output_timeout(sig_cmd, TIMEOUT);
        assert_eq!(
            sig_out.status.code(),
            Some(128 + 15),
            "log={log_opt:?}: stderr={:?}",
            sig_out.stderr
        );
        crate::probes::assert_released(fx.lock());

        for (target, expected_code) in [(&missing, 127), (&denied, 126)] {
            let mut spawn_cmd = fx.lock_cmd(&["run", "--class", "build"], &[]);
            spawn_cmd.args(&flags).arg("--").arg(target);
            let spawn_out = run_output_timeout(spawn_cmd, TIMEOUT);
            assert_eq!(
                spawn_out.status.code(),
                Some(expected_code),
                "target={} log={log_opt:?}: stderr={:?}",
                target.display(),
                spawn_out.stderr
            );
            assert!(
                spawn_out
                    .stderr
                    .contains(target.to_str().expect("utf-8 target")),
                "stderr should name target path: {:?}",
                spawn_out.stderr
            );
            crate::probes::assert_released(fx.lock());
        }
    }
}

#[test]
fn status_reports_absent_held_shared_unbudgeted_budgeted_and_waiters() {
    // 1. Absent lock file stays read-only and reports no holders.
    let absent_fx = LockFixture::new("lock-status-absent");
    let absent = absent_fx.run_status(&[]);
    assert_eq!(absent.status.code(), Some(0), "stderr={:?}", absent.stderr);
    assert!(absent.stdout.contains(&absent_fx.lock_str()));
    assert!(absent.stdout.contains("none"));
    assert!(
        !absent_fx.lock().exists(),
        "status must not create the lock file"
    );
    assert!(
        !queue_dir(absent_fx.lock()).exists(),
        "status must not create queue dir"
    );

    // 2. Bare LOCK_SH without class/unit/slot sidecars reports `shared`.
    let shared_fx = LockFixture::new("lock-status-bare-shared");
    let mut raw_shared = shared_fx.spawn_raw_holder(shared_fx.lock(), false, None);
    let shared_out = shared_fx.run_status(&[]);
    assert_eq!(
        shared_out.status.code(),
        Some(0),
        "stderr={:?}",
        shared_out.stderr
    );
    let raw_pid = raw_shared.pid().to_string();
    assert!(
        shared_out
            .stdout
            .lines()
            .any(|line| line.contains(&raw_pid) && line.contains("shared")),
        "expected bare LOCK_SH holder {raw_pid} as shared: {:?}",
        shared_out.stdout
    );
    raw_shared.release_ok(TIMEOUT);

    // 3. Unbudgeted holder reports no budget, no `units in use`, and its class.
    let unbudgeted_fx = LockFixture::new("lock-status-unbudgeted");
    let mut build = unbudgeted_fx.spawn_holder("build", &[], &[]);
    let unbudgeted = unbudgeted_fx.run_status(&[]);
    assert_eq!(
        unbudgeted.status.code(),
        Some(0),
        "stderr={:?}",
        unbudgeted.stderr
    );
    assert!(unbudgeted.stdout.contains("none"));
    assert!(
        !unbudgeted.stdout.contains("units in use"),
        "unbudgeted status must not report units in use: {:?}",
        unbudgeted.stdout
    );
    let build_pid = build.pid().to_string();
    assert!(
        unbudgeted
            .stdout
            .lines()
            .any(|line| line.contains(&build_pid) && line.contains("build")),
        "expected build holder {build_pid}: {:?}",
        unbudgeted.stdout
    );
    build.release_ok(TIMEOUT);

    // 4. Budgeted holders report `units in use` and each holder's class.
    let budgeted_fx = LockFixture::new("lock-status-budgeted");
    let budget = [(UNITS_ENV, HOST_BUDGET)];
    let mut g = budgeted_fx.spawn_holder("capture", &[], &budget);
    let mut b = budgeted_fx.spawn_holder("build", &[], &budget);
    let budgeted = budgeted_fx.run_status(&budget);
    assert_eq!(
        budgeted.status.code(),
        Some(0),
        "stderr={:?}",
        budgeted.stderr
    );
    assert!(
        budgeted.stdout.contains("units in use: 8 of 16"),
        "expected 8 of 16 units in use: {:?}",
        budgeted.stdout
    );
    let g_pid = g.pid().to_string();
    let b_pid = b.pid().to_string();
    assert!(
        budgeted
            .stdout
            .lines()
            .any(|line| line.contains(&g_pid) && line.contains("capture")),
        "expected capture holder {g_pid}: {:?}",
        budgeted.stdout
    );
    assert!(
        budgeted
            .stdout
            .lines()
            .any(|line| line.contains(&b_pid) && line.contains("build")),
        "expected build holder {b_pid}: {:?}",
        budgeted.stdout
    );
    g.release_ok(TIMEOUT);
    b.release_ok(TIMEOUT);

    // 5. Status lists exclusive holder and queued gate, priority, and normal waiters in order.
    let q_fx = LockFixture::new("lock-status-waiters");
    let mut holder = q_fx.spawn_holder("exclusive", &[], &[]);
    let (normal, _) = q_fx.spawn_waiter("normal", "exclusive", &[], &[]);
    let (prio, _) = q_fx.spawn_waiter("prio", "exclusive", &["--priority"], &[]);
    let mut gate = q_fx.spawn_raw_queue_entry(0, 1, "exclusive");

    let st = q_fx.run_status(&[]);
    assert_eq!(st.status.code(), Some(0), "stderr={:?}", st.stderr);
    let h_pid = holder.pid().to_string();
    let gate_pid = gate.pid().to_string();
    let prio_pid = prio.pid().to_string();
    let normal_pid = normal.pid().to_string();
    assert!(
        st.stdout
            .lines()
            .any(|line| line.contains(&h_pid) && line.contains("exclusive")),
        "expected exclusive holder {h_pid}: {:?}",
        st.stdout
    );
    let gate_pos = st
        .stdout
        .find(&gate_pid)
        .unwrap_or_else(|| panic!("missing gate waiter {gate_pid}: {:?}", st.stdout));
    let prio_pos = st
        .stdout
        .find(&prio_pid)
        .unwrap_or_else(|| panic!("missing priority waiter {prio_pid}: {:?}", st.stdout));
    let normal_pos = st
        .stdout
        .find(&normal_pid)
        .unwrap_or_else(|| panic!("missing normal waiter {normal_pid}: {:?}", st.stdout));
    assert!(
        gate_pos < prio_pos && prio_pos < normal_pos,
        "waiters should be ordered gate < priority < normal: {:?}",
        st.stdout
    );
    assert!(
        st.stdout
            .lines()
            .any(|line| line.contains(&gate_pid) && line.contains("gate")),
        "gate waiter should be labeled gate: {:?}",
        st.stdout
    );
    assert!(
        st.stdout
            .lines()
            .any(|line| line.contains(&prio_pid) && line.contains("priority")),
        "priority waiter should be labeled priority: {:?}",
        st.stdout
    );

    gate.release_ok(TIMEOUT);
    holder.release_ok(TIMEOUT);
    assert_eq!(q_fx.finish(&mut [prio, normal]), vec!["prio", "normal"]);
}
