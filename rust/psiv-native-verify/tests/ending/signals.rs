#![cfg(target_os = "linux")]
//! Hermetic signal-cancellation, lock-lifetime, waiting-point, forged-marker,
//! and self-contained linked-gate admission tests for
//! `psiv-native-verify ending <staff|credits>` (`#887`).
//!
//! Reuses the shared real `psiv_gate::reservation` / `psiv_gate::supervise`
//! helpers from `tests/certification/signals/helpers.rs` and event-driven
//! FIFO / `inotify` readiness from `tests/support/replay/` with zero real
//! Godot, Xvfb, ROM, or Python.

use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use psiv_gate::lock_reporting::RUNNER_WAIT_ENV;
use psiv_gate::supervise;
use psiv_native_verify::certification::{
    CertifyFlags, DisplayMode, GATE_BINARY_ENV, HEAVY_LOCK_CLASS_ENV, HEAVY_LOCK_HELD_ENV,
    HEAVY_LOCK_SLOTS_ENV, ORACLE_HOST_ENV, build_xvfb_config_with_trampoline,
    collect_git_provenance,
};
use psiv_native_verify::ending::{EndingError, EndingRunConfig, run_ending_with_plan};
use psiv_native_verify::godot::{GodotEnv, VERSION_FILE, resolve};
use rustix::process::Signal;

use crate::cargo_artifacts::copy_verifier;
use crate::pipeline_and_controls::{setup_fake_oracle_copying, write_oracle_and_capture_fixtures};
use crate::replay::process::{ChildCleanupGuard, PidFilesCleanupGuard, read_pid_file};
use crate::replay::readiness::{ReadyFifo, wait_for_file_ready, wait_for_wait_file};
use crate::replay::{LAUNCH_TIMEOUT, setup_guard_godot, spawn_lock_holder};
use crate::run_root_common::sorted_names;
use crate::signal_helpers::{
    BIN, assert_dead_soon, assert_lock_released, is_lock_held, orphan_spawn_snippet, send_signal,
    setup_fake_xvfb, setup_real_gate_wrapper, wait_child_output, write_executable,
};
use crate::{EndingFixture, sh_single_quote, synthetic_staff_pairs, synthetic_staff_plan};

const ENDING_SIGNAL_HELPER_ENV: &str = "PSIV_ENDING_TEST_SIGNAL_HELPER";

/// Self-exec helper invoked by `mid_godot_cancellation_reaps_godot_xvfb_detached_and_releases_lock`
/// to exercise `run_ending_with_plan` under real `psiv_gate::supervise` and
/// `psiv_gate::reservation` lock admission with synthetic PNG pins.
pub(crate) fn run_ending_signal_helper_if_requested() {
    if std::env::var_os(ENDING_SIGNAL_HELPER_ENV).is_none() {
        return;
    }
    let repo_root = PathBuf::from(std::env::var("ENDING_HELPER_ROOT").expect("ROOT"));
    let receipt = PathBuf::from(std::env::var("ENDING_HELPER_RECEIPT").expect("RECEIPT"));
    let oracle_host = PathBuf::from(std::env::var("ENDING_HELPER_ORACLE").expect("ORACLE"));
    let xvfb_bin = PathBuf::from(std::env::var("ENDING_HELPER_XVFB").expect("XVFB"));

    supervise::install().expect("install supervise");
    let cancel = supervise::cancel_flag().expect("cancel flag");

    let pairs = synthetic_staff_pairs();
    let plan = synthetic_staff_plan(&pairs);
    let godot = resolve(&GodotEnv::from_process(), &repo_root.join(VERSION_FILE)).expect("godot");
    let flags = CertifyFlags::bundled().expect("flags");
    let display = DisplayMode::xvfb_with(build_xvfb_config_with_trampoline(
        &flags,
        &xvfb_bin,
        Path::new(BIN),
    ));
    let config = EndingRunConfig::new(&repo_root, godot)
        .expect("config")
        .with_inherited_env(crate::fixture_env())
        .with_flags(flags)
        .with_display(display)
        .with_oracle_host(&oracle_host)
        .with_pdeathsig_self_exe(BIN)
        .with_cancel_grace(Duration::from_millis(200))
        .with_cancel(cancel);

    let result = run_ending_with_plan(&plan, &receipt, collect_git_provenance(&repo_root), &config);
    supervise::stop_descendants_within(Duration::from_secs(1));

    let code = match result {
        Ok(_) => 0,
        Err(EndingError::Interrupted(_)) => supervise::stopped()
            .ok()
            .flatten()
            .map_or(130, |sig| 128 + i32::from(sig)),
        Err(error) => {
            eprintln!("ending helper error: {error}");
            1
        }
    };
    std::process::exit(code);
}

fn setup_blocking_oracle(
    dir: &Path,
    grand_pid_file: &Path,
    orphan_pid_file: &Path,
    ready_fifo: &Path,
) -> PathBuf {
    let bin = dir.join("bin/blocking-oracle");
    let spawn_orphan = orphan_spawn_snippet(orphan_pid_file, true);
    write_executable(
        &bin,
        &format!(
            "#!/bin/sh\n\
             set -eu\n\
             sleep 120 &\n\
             printf '%s\\n' \"$!\" > {grand}.tmp\n\
             mv {grand}.tmp {grand}\n\
             {spawn_orphan}\n\
             printf '%s\\n' \"$$\" > {ready}\n\
             while true; do sleep 1; done\n",
            grand = sh_single_quote(&grand_pid_file.to_string_lossy()),
            ready = sh_single_quote(&ready_fifo.to_string_lossy()),
        ),
    );
    bin
}

fn spawn_real_gate_ending(
    fixture: &EndingFixture,
    scene: &str,
    real_gate: &Path,
    godot_bin: &Path,
    receipt_dir: &Path,
    extra_args: &[&str],
    extra_env: &[(&str, &Path)],
) -> Child {
    let mut cmd = Command::new(BIN);
    cmd.args([
        "ending",
        scene,
        "--root",
        fixture.checkout.source.to_str().unwrap(),
        "--gate-bin",
        real_gate.to_str().unwrap(),
        "--receipt-dir",
        receipt_dir.to_str().unwrap(),
    ])
    .args(extra_args)
    .env("PSIV_GODOT", godot_bin)
    .env("PSIV_HEAVY_LOCK", &fixture.lock_file)
    .env("HOME", &fixture.checkout.home)
    .env("GIT_CONFIG_NOSYSTEM", "1")
    .env("GIT_CONFIG_GLOBAL", fixture.checkout.home.join("gitconfig"))
    .env("GIT_CEILING_DIRECTORIES", &fixture.checkout.dir)
    .env_remove(HEAVY_LOCK_HELD_ENV)
    .env_remove(HEAVY_LOCK_CLASS_ENV)
    .env_remove(HEAVY_LOCK_SLOTS_ENV)
    .env_remove(GATE_BINARY_ENV)
    .env_remove(ORACLE_HOST_ENV)
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    cmd.spawn().expect("spawn psiv-native-verify ending")
}

#[test]
fn ending_cli_through_real_psiv_gate_lock_cancels_oracle_reaps_detached_and_releases_lock() {
    for (signal, sig_name, expected_code) in [
        (Signal::TERM, "SIGTERM", 143),
        (Signal::INT, "SIGINT", 130),
        (Signal::HUP, "SIGHUP", 129),
    ] {
        let fixture = EndingFixture::new(&format!("ending-sig-oracle-{sig_name}"));
        let receipt = fixture
            .checkout
            .source
            .join(format!("build/ending-staff/sig-{sig_name}"));
        let grand_pid_file = fixture.checkout.dir.join("oracle-grand.pid");
        let orphan_pid_file = fixture.checkout.dir.join("oracle-orphan.pid");
        let ready_fifo = ReadyFifo::create(fixture.checkout.dir.join("oracle-ready.fifo"));
        let mut pid_guard =
            PidFilesCleanupGuard::new(vec![grand_pid_file.clone(), orphan_pid_file.clone()]);

        let real_gate = setup_real_gate_wrapper(&fixture.checkout.dir);
        let fake_oracle = setup_blocking_oracle(
            &fixture.checkout.dir,
            &grand_pid_file,
            &orphan_pid_file,
            ready_fifo.path(),
        );

        let mut child = ChildCleanupGuard::new(spawn_real_gate_ending(
            &fixture,
            "staff",
            &real_gate,
            &fixture.godot_bin,
            &receipt,
            &[
                "--no-build",
                "--display",
                ":71",
                "--oracle-host",
                fake_oracle.to_str().unwrap(),
            ],
            &[],
        ));

        let oracle_pid: u32 = ready_fifo
            .wait_line_or_child_exit(child.child_mut(), LAUNCH_TIMEOUT)
            .unwrap_or_else(|err| panic!("{sig_name}: fake-oracle never signaled ready: {err}"))
            .parse()
            .expect("parse oracle pid");
        let grand_pid = read_pid_file(&grand_pid_file);
        assert!(
            wait_for_file_ready(&orphan_pid_file, LAUNCH_TIMEOUT),
            "{sig_name}: oracle detached orphan pid file never appeared"
        );
        let orphan_pid = read_pid_file(&orphan_pid_file);
        assert!(
            is_lock_held(&fixture.lock_file),
            "real psiv-gate heavy lock must be held during ending oracle"
        );

        send_signal(child.child_mut().id(), signal);
        let output = wait_child_output(child.take());
        assert_eq!(
            output.status.code(),
            Some(expected_code),
            "sig={sig_name}\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert_dead_soon(oracle_pid, "fake oracle host");
        assert_dead_soon(grand_pid, "oracle grandchild");
        assert_dead_soon(orphan_pid, "oracle detached orphan");
        pid_guard.disarm();
        assert_lock_released(&fixture.lock_file);
        assert!(!receipt.join("receipt.json").exists());
        assert!(!receipt.join(".driver").exists());
    }
}

#[test]
fn ending_cli_direct_admitted_worker_handles_sigint_sigterm_sighup_and_reaps_detached_stubborn() {
    for (signal, sig_name, expected_code) in [
        (Signal::INT, "SIGINT", 130),
        (Signal::TERM, "SIGTERM", 143),
        (Signal::HUP, "SIGHUP", 129),
    ] {
        let fixture = EndingFixture::new(&format!("ending-sig-admitted-{sig_name}"));
        let holder = fixture.hold("godot");
        let grand_pid_file = fixture.checkout.dir.join("admitted-grand.pid");
        let orphan_pid_file = fixture.checkout.dir.join("admitted-orphan.pid");
        let ready_fifo = ReadyFifo::create(fixture.checkout.dir.join("admitted-ready.fifo"));
        let mut pid_guard =
            PidFilesCleanupGuard::new(vec![grand_pid_file.clone(), orphan_pid_file.clone()]);

        let fake_oracle = setup_blocking_oracle(
            &fixture.checkout.dir,
            &grand_pid_file,
            &orphan_pid_file,
            ready_fifo.path(),
        );
        let receipt = fixture
            .checkout
            .dir
            .join(format!("receipt-admitted-{sig_name}"));

        let mut child = ChildCleanupGuard::new(
            Command::new(BIN)
                .args([
                    "ending",
                    "staff",
                    "--internal-held-ending",
                    "--no-build",
                    "--display",
                    ":71",
                    "--gate-bin",
                    fixture.gate_bin.to_str().unwrap(),
                    "--root",
                    fixture.checkout.source.to_str().unwrap(),
                    "--receipt-dir",
                    receipt.to_str().unwrap(),
                    "--oracle-host",
                    fake_oracle.to_str().unwrap(),
                ])
                .env("PSIV_GODOT", &fixture.godot_bin)
                .env("PSIV_HEAVY_LOCK", &fixture.lock_file)
                .env(HEAVY_LOCK_HELD_ENV, &fixture.lock_file)
                .env(HEAVY_LOCK_CLASS_ENV, "godot")
                .env(HEAVY_LOCK_SLOTS_ENV, "1")
                .env("HOME", &fixture.checkout.home)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", fixture.checkout.home.join("gitconfig"))
                .env("GIT_CEILING_DIRECTORIES", &fixture.checkout.dir)
                .env_remove(GATE_BINARY_ENV)
                .env_remove(ORACLE_HOST_ENV)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("spawn admitted ending worker"),
        );

        let oracle_pid: u32 = ready_fifo
            .wait_line_or_child_exit(child.child_mut(), LAUNCH_TIMEOUT)
            .unwrap_or_else(|err| {
                panic!("admitted {sig_name}: fake-oracle never signaled ready: {err}")
            })
            .parse()
            .expect("parse admitted oracle pid");
        let grand_pid = read_pid_file(&grand_pid_file);
        assert!(
            wait_for_file_ready(&orphan_pid_file, LAUNCH_TIMEOUT),
            "admitted {sig_name}: detached orphan pid file never appeared"
        );
        let orphan_pid = read_pid_file(&orphan_pid_file);

        send_signal(child.child_mut().id(), signal);
        let output = wait_child_output(child.take());
        assert_eq!(
            output.status.code(),
            Some(expected_code),
            "sig={sig_name}\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert_dead_soon(oracle_pid, &format!("admitted {sig_name} fake oracle"));
        assert_dead_soon(grand_pid, &format!("admitted {sig_name} oracle grandchild"));
        assert_dead_soon(
            orphan_pid,
            &format!("admitted {sig_name} detached stubborn orphan"),
        );
        pid_guard.disarm();
        assert!(!receipt.join("receipt.json").exists());
        assert!(!receipt.join(".driver").exists());

        drop(holder);
        assert_lock_released(&fixture.lock_file);
    }
}

#[test]
fn ending_cli_cancels_outer_cargo_build_and_releases_extension_lock() {
    let fixture = EndingFixture::new("ending-sig-build");
    let receipt = fixture.checkout.dir.join("build-cancelled-receipt");
    let orphan_pid_file = fixture.checkout.dir.join("cargo-orphan.pid");
    let ready_fifo = ReadyFifo::create(fixture.checkout.dir.join("cargo-ready.fifo"));
    let mut pid_guard = PidFilesCleanupGuard::new(vec![orphan_pid_file.clone()]);

    let real_gate = setup_real_gate_wrapper(&fixture.checkout.dir);
    let fake_cargo = fixture.checkout.dir.join("bin/blocking-cargo");
    let spawn_orphan = orphan_spawn_snippet(&orphan_pid_file, true);
    write_executable(
        &fake_cargo,
        &format!(
            "#!/bin/sh\n\
             set -eu\n\
             {spawn_orphan}\n\
             printf '%s\\n' \"$$\" > {ready}\n\
             while true; do sleep 1; done\n",
            ready = sh_single_quote(&ready_fifo.path().to_string_lossy()),
        ),
    );

    let mut child = ChildCleanupGuard::new(spawn_real_gate_ending(
        &fixture,
        "credits",
        &real_gate,
        &fixture.godot_bin,
        &receipt,
        &[
            "--display",
            ":72",
            "--cargo-bin",
            fake_cargo.to_str().unwrap(),
        ],
        &[],
    ));

    let cargo_pid: u32 = ready_fifo
        .wait_line_or_child_exit(child.child_mut(), LAUNCH_TIMEOUT)
        .unwrap_or_else(|err| panic!("fake-cargo never signaled ready: {err}"))
        .parse()
        .expect("parse cargo pid");
    assert!(
        wait_for_file_ready(&orphan_pid_file, LAUNCH_TIMEOUT),
        "cargo detached orphan pid file never appeared"
    );
    let orphan_pid = read_pid_file(&orphan_pid_file);
    assert!(is_lock_held(&fixture.lock_file));

    send_signal(child.child_mut().id(), Signal::TERM);
    let output = wait_child_output(child.take());
    assert_eq!(output.status.code(), Some(143));
    assert_dead_soon(cargo_pid, "fake cargo");
    assert_dead_soon(orphan_pid, "cargo detached orphan");
    pid_guard.disarm();
    assert_lock_released(&fixture.lock_file);
    assert!(
        !receipt.exists(),
        "must not enter ending capture after build cancel"
    );
}

#[test]
fn mid_godot_cancellation_reaps_godot_xvfb_detached_and_releases_lock() {
    let exe = std::env::current_exe().expect("current test executable");

    for (label, signal, expected_code, stubborn) in [
        ("term-cooperative", Signal::TERM, 143, false),
        ("int-stubborn", Signal::INT, 130, true),
        ("hup-stubborn", Signal::HUP, 129, true),
    ] {
        let fixture = EndingFixture::new(&format!("ending-sig-godot-{label}"));
        let pairs = synthetic_staff_pairs();
        let png_fixtures = write_oracle_and_capture_fixtures(&fixture.checkout.dir, &pairs);
        let fake_oracle = setup_fake_oracle_copying(&fixture.checkout.dir, &png_fixtures);

        let receipt = fixture.checkout.dir.join("receipt");
        let xvfb_pid_file = fixture.checkout.dir.join("xvfb.pid");
        let xvfb_sleep_file = fixture.checkout.dir.join("xvfb-sleep.pid");
        let xvfb_orphan_file = fixture.checkout.dir.join("xvfb-orphan.pid");
        let godot_grand_file = fixture.checkout.dir.join("godot-grand.pid");
        let godot_orphan_file = fixture.checkout.dir.join("godot-orphan.pid");
        let ready_fifo = ReadyFifo::create(fixture.checkout.dir.join("godot-ready.fifo"));
        let mut pid_guard = PidFilesCleanupGuard::new(vec![
            xvfb_pid_file.clone(),
            xvfb_sleep_file.clone(),
            xvfb_orphan_file.clone(),
            godot_grand_file.clone(),
            godot_orphan_file.clone(),
        ]);

        let real_gate = setup_real_gate_wrapper(&fixture.checkout.dir);
        let fake_xvfb = setup_fake_xvfb(
            &fixture.checkout.dir,
            &xvfb_pid_file,
            &xvfb_sleep_file,
            &xvfb_orphan_file,
            stubborn,
        );

        let trap_line = if stubborn {
            "trap '' TERM INT HUP"
        } else {
            "trap 'exit 0' TERM INT HUP"
        };
        let spawn_orphan = orphan_spawn_snippet(&godot_orphan_file, stubborn);
        let fake_godot = fixture.checkout.dir.join("bin/blocking-godot");
        write_executable(
            &fake_godot,
            &format!(
                "#!/bin/sh\n\
                 set -eu\n\
                 if [ \"${{1:-}}\" = '--version' ]; then echo '4.7.1.stable'; exit 0; fi\n\
                 {trap_line}\n\
                 sleep 120 &\n\
                 printf '%s\\n' \"$!\" > {grand}.tmp\n\
                 mv {grand}.tmp {grand}\n\
                 {spawn_orphan}\n\
                 printf '%s\\n' \"$$\" > {ready}\n\
                 while true; do sleep 1; done\n",
                grand = sh_single_quote(&godot_grand_file.to_string_lossy()),
                ready = sh_single_quote(&ready_fifo.path().to_string_lossy()),
            ),
        );

        let mut child = ChildCleanupGuard::new(
            crate::signal_helpers::gate_wrapper_command(&real_gate)
                .args([
                    "lock",
                    "run",
                    "--class",
                    "godot",
                    "--slots",
                    "1",
                    "--",
                    exe.to_str().unwrap(),
                    "--exact",
                    "ending_signal_runner_helper",
                    "--nocapture",
                ])
                .env(ENDING_SIGNAL_HELPER_ENV, "1")
                .env("ENDING_HELPER_ROOT", &fixture.checkout.source)
                .env("ENDING_HELPER_RECEIPT", &receipt)
                .env("ENDING_HELPER_ORACLE", &fake_oracle)
                .env("ENDING_HELPER_XVFB", &fake_xvfb)
                .env("PSIV_GODOT", &fake_godot)
                .env("PSIV_HEAVY_LOCK", &fixture.lock_file)
                .env("HOME", &fixture.checkout.home)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", fixture.checkout.home.join("gitconfig"))
                .env("GIT_CEILING_DIRECTORIES", &fixture.checkout.dir)
                .env_remove(HEAVY_LOCK_HELD_ENV)
                .env_remove(HEAVY_LOCK_CLASS_ENV)
                .env_remove(HEAVY_LOCK_SLOTS_ENV)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("spawn real gate + ending helper"),
        );

        let godot_pid: u32 = ready_fifo
            .wait_line_or_child_exit(child.child_mut(), LAUNCH_TIMEOUT)
            .unwrap_or_else(|err| panic!("{label}: fake-godot never signaled ready: {err}"))
            .parse()
            .expect("parse godot pid");
        assert!(
            wait_for_file_ready(&xvfb_orphan_file, LAUNCH_TIMEOUT),
            "{label}: xvfb orphan pid file never appeared"
        );
        assert!(
            wait_for_file_ready(&godot_orphan_file, LAUNCH_TIMEOUT),
            "{label}: godot orphan pid file never appeared"
        );
        let xvfb_pid = read_pid_file(&xvfb_pid_file);
        let xvfb_sleep_pid = read_pid_file(&xvfb_sleep_file);
        let xvfb_orphan_pid = read_pid_file(&xvfb_orphan_file);
        let godot_grand_pid = read_pid_file(&godot_grand_file);
        let godot_orphan_pid = read_pid_file(&godot_orphan_file);
        assert!(is_lock_held(&fixture.lock_file));

        send_signal(child.child_mut().id(), signal);
        let output = wait_child_output(child.take());
        assert_eq!(
            output.status.code(),
            Some(expected_code),
            "label={label}\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );

        assert_dead_soon(godot_pid, "fake godot");
        assert_dead_soon(godot_grand_pid, "godot grandchild");
        assert_dead_soon(godot_orphan_pid, "godot detached orphan");
        assert_dead_soon(xvfb_pid, "fake xvfb");
        assert_dead_soon(xvfb_sleep_pid, "xvfb sleep");
        assert_dead_soon(xvfb_orphan_pid, "xvfb detached orphan");
        pid_guard.disarm();
        assert_lock_released(&fixture.lock_file);
        assert_eq!(
            sorted_names(&receipt.join("run-root")),
            vec!["run-root.json".to_owned()],
            "run-root must be released after mid-Godot cancellation"
        );
        assert!(!receipt.join(".driver").exists());
        assert!(!receipt.join("receipt.json").exists());
    }
}

#[test]
fn ending_cli_cancelled_at_heavy_lock_waiting_point_handles_sigint_sigterm_sighup() {
    for (signal, sig_name, expected_code) in [
        (Signal::INT, "SIGINT", 130),
        (Signal::TERM, "SIGTERM", 143),
        (Signal::HUP, "SIGHUP", 129),
    ] {
        let fixture = EndingFixture::new(&format!("ending-sig-wait-{sig_name}"));
        let real_gate = setup_real_gate_wrapper(&fixture.checkout.dir);
        let waits_dir = fixture.checkout.dir.join("waits");
        fs::create_dir_all(&waits_dir).expect("create waits dir");
        let holder_ready_fifo = ReadyFifo::create(fixture.checkout.dir.join("holder.ready.fifo"));
        let holder_release_fifo =
            ReadyFifo::create(fixture.checkout.dir.join("holder.release.fifo"));
        let godot_started = fixture.checkout.dir.join("godot-must-not-run");

        let mut holder = spawn_lock_holder(
            &fixture.checkout.dir,
            &real_gate,
            &fixture.lock_file,
            &holder_ready_fifo,
            &holder_release_fifo,
        );
        let held = holder_ready_fifo
            .wait_line_or_child_exit(holder.child_mut(), LAUNCH_TIMEOUT)
            .unwrap_or_else(|err| panic!("{sig_name}: exclusive holder never ready: {err}"));
        assert_eq!(held, "held");
        assert!(
            is_lock_held(&fixture.lock_file),
            "{sig_name}: exclusive holder must hold heavy lock"
        );

        let guard_godot = setup_guard_godot(&fixture.checkout.dir, &godot_started);
        let receipt_dir = fixture
            .checkout
            .dir
            .join(format!("receipt-wait-{sig_name}"));
        let mut waiting = ChildCleanupGuard::new(spawn_real_gate_ending(
            &fixture,
            "staff",
            &real_gate,
            &guard_godot,
            &receipt_dir,
            &["--no-build", "--display", ":71"],
            &[(RUNNER_WAIT_ENV, &waits_dir)],
        ));

        wait_for_wait_file("ending", waiting.child_mut(), &waits_dir, LAUNCH_TIMEOUT);
        assert!(
            !receipt_dir.exists(),
            "{sig_name}: receipt dir must not be created while waiting for heavy lock"
        );

        send_signal(waiting.child_mut().id(), signal);
        let output = wait_child_output(waiting.take());
        assert_eq!(
            output.status.code(),
            Some(expected_code),
            "waiting-point sig={sig_name}\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            !receipt_dir.exists(),
            "{sig_name}: cancelled waiter must not create receipt dir"
        );
        assert!(
            !godot_started.exists(),
            "{sig_name}: cancelled waiter must not launch Godot"
        );
        let remaining_waits: Vec<_> = fs::read_dir(&waits_dir)
            .expect("read waits dir")
            .filter_map(Result::ok)
            .filter(|e| e.path().is_file())
            .collect();
        assert!(
            remaining_waits.is_empty(),
            "{sig_name}: cancelled waiter must clean PROJ_WAIT_DIR: {remaining_waits:?}"
        );
        assert!(
            is_lock_held(&fixture.lock_file),
            "{sig_name}: exclusive holder must remain undisturbed"
        );

        holder_release_fifo.write_line("go");
        let holder_out = wait_child_output(holder.take());
        assert!(
            holder_out.status.success(),
            "holder failed: stderr={}",
            String::from_utf8_lossy(&holder_out.stderr)
        );
        assert_lock_released(&fixture.lock_file);
    }
}

#[test]
fn internal_ending_refuses_forged_and_unheld_lock_markers() {
    let fixture = EndingFixture::new("ending-forged-lock");
    let dir = &fixture.checkout.dir;
    fs::write(&fixture.lock_file, b"").expect("create unheld lock file");
    let other = dir.join("other.lock");
    fs::write(&other, b"").expect("create unrelated lock file");
    let godot_started = dir.join("godot-must-not-run");
    let oracle_started = dir.join("oracle-must-not-run");
    let guard_godot = setup_guard_godot(dir, &godot_started);
    let guard_oracle = dir.join("bin/guard-oracle");
    write_executable(
        &guard_oracle,
        &format!(
            "#!/bin/sh\nprintf 'ran\\n' > {}\nexit 99\n",
            sh_single_quote(&oracle_started.to_string_lossy())
        ),
    );
    let path_env = std::env::var_os("PATH").unwrap_or_default();

    for (name, marker, class, slots, pass_gate_bin) in [
        ("wrong-path", &other, "godot", "1", false),
        ("wrong-class", &fixture.lock_file, "build", "1", false),
        (
            "wrong-class-extension",
            &fixture.lock_file,
            "extension",
            "1",
            false,
        ),
        ("zero-slots", &fixture.lock_file, "godot", "0", false),
        ("bare-marker", &fixture.lock_file, "godot", "1", false),
        (
            "bare-exclusive",
            &fixture.lock_file,
            "exclusive",
            "1",
            false,
        ),
        (
            "bare-marker-external-gate",
            &fixture.lock_file,
            "godot",
            "1",
            true,
        ),
    ] {
        let receipt = dir.join(format!("forged-{name}"));
        let mut cmd = Command::new(BIN);
        cmd.env_clear()
            .env("PATH", &path_env)
            .env("HOME", &fixture.checkout.home)
            .env("PSIV_HEAVY_LOCK", &fixture.lock_file)
            .env(HEAVY_LOCK_HELD_ENV, marker)
            .env(HEAVY_LOCK_CLASS_ENV, class)
            .env(HEAVY_LOCK_SLOTS_ENV, slots)
            .env("PSIV_GODOT", &guard_godot)
            .args([
                "ending",
                "staff",
                "--internal-held-ending",
                "--no-build",
                "--display",
                ":73",
                "--root",
            ])
            .arg(&fixture.checkout.source)
            .arg("--receipt-dir")
            .arg(&receipt)
            .arg("--oracle-host")
            .arg(&guard_oracle);
        if pass_gate_bin {
            cmd.arg("--gate-bin").arg(&fixture.gate_bin);
        }
        let out = cmd.output().expect("run forged internal ending");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{name}: {stderr}");
        assert!(
            stderr.contains("ending staff: refused,"),
            "{name}: {stderr}"
        );
        assert!(!receipt.exists(), "{name}: created receipt dir");
        assert!(!oracle_started.exists(), "{name}: launched oracle");
        assert!(!godot_started.exists(), "{name}: launched Godot");
    }

    // Even a real held reservation of an incompatible class must be refused.
    let ext_holder = fixture.hold("extension");
    let receipt = dir.join("forged-held-extension");
    let out = Command::new(BIN)
        .env_clear()
        .env("PATH", &path_env)
        .env("HOME", &fixture.checkout.home)
        .env("PSIV_HEAVY_LOCK", &fixture.lock_file)
        .env(HEAVY_LOCK_HELD_ENV, &fixture.lock_file)
        .env(HEAVY_LOCK_CLASS_ENV, "extension")
        .env(HEAVY_LOCK_SLOTS_ENV, "1")
        .env("PSIV_GODOT", &guard_godot)
        .args([
            "ending",
            "staff",
            "--internal-held-ending",
            "--no-build",
            "--display",
            ":73",
            "--root",
        ])
        .arg(&fixture.checkout.source)
        .arg("--receipt-dir")
        .arg(&receipt)
        .arg("--oracle-host")
        .arg(&guard_oracle)
        .output()
        .expect("run incompatible held-class internal ending");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{stderr}");
    assert!(stderr.contains("ending staff: refused,"), "{stderr}");
    assert!(!receipt.exists());
    assert!(!oracle_started.exists());
    assert!(!godot_started.exists());
    drop(ext_holder);
    assert_lock_released(&fixture.lock_file);
}

#[test]
fn default_linked_gate_ignores_path_decoys_accepts_relative_godot_and_non_utf8_env() {
    let fixture = EndingFixture::new("ending-linked-gate");
    let dir = &fixture.checkout.dir;
    let root = fs::canonicalize(&fixture.checkout.source).expect("canonicalize checkout");
    let lock_file = fs::canonicalize(dir)
        .expect("canonicalize scratch")
        .join("linked-heavy.lock");

    let verifier = dir.join("isolated-bin/psiv-native-verify");
    copy_verifier(&verifier);
    assert!(!verifier.parent().unwrap().join("psiv-gate").exists());
    assert!(!root.join("rust/target/debug/psiv-gate").exists());
    assert!(!root.join("rust/target/psiv-gate/debug/psiv-gate").exists());

    let decoy_log = dir.join("path-decoy.log");
    let poison_path_dir = dir.join("poison-path");
    write_executable(
        &poison_path_dir.join("psiv-gate"),
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> {}\nexit 99\n",
            sh_single_quote(&decoy_log.to_string_lossy())
        ),
    );
    let mut poisoned_path = poison_path_dir.as_os_str().to_os_string();
    if let Some(existing) = std::env::var_os("PATH")
        && !existing.is_empty()
    {
        poisoned_path.push(":");
        poisoned_path.push(existing);
    }

    let caller_cwd = dir.join("caller-cwd");
    fs::create_dir_all(&caller_cwd).expect("create caller cwd");
    let rel_godot = caller_cwd.join("rel-bin/fake-godot");
    write_executable(
        &rel_godot,
        "#!/bin/sh\n\
         if [ \"${1:-}\" = '--version' ]; then\n\
           echo '4.7.1.stable.official.rel'\n\
           exit 0\n\
         fi\n\
         exit 0\n",
    );
    assert!(!root.join("rel-bin/fake-godot").exists());

    let oracle_marker = dir.join("oracle-lock.marker");
    let godot_env_log = dir.join("oracle-godot-env.log");
    let rel_oracle = caller_cwd.join("rel-bin/oracle-probe");
    write_executable(
        &rel_oracle,
        &format!(
            "#!/bin/sh\n\
             set -eu\n\
             printf 'HELD=%s CLASS=%s SLOTS=%s\\n' \
               \"${{PSIV_HEAVY_LOCK_HELD:-}}\" \
               \"${{PSIV_HEAVY_LOCK_CLASS:-}}\" \
               \"${{PSIV_HEAVY_LOCK_SLOTS:-}}\" > {marker}\n\
             printf '%s\\n' \"${{PSIV_GODOT:-}}\" > {godot_log}\n\
             exit 1\n",
            marker = sh_single_quote(&oracle_marker.to_string_lossy()),
            godot_log = sh_single_quote(&godot_env_log.to_string_lossy()),
        ),
    );
    assert!(!root.join("rel-bin/oracle-probe").exists());

    let base_cmd = |receipt_name: &str| {
        let mut cmd = Command::new(&verifier);
        cmd.env_clear()
            .current_dir(&caller_cwd)
            .env("PATH", &poisoned_path)
            .env("HOME", &fixture.checkout.home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", fixture.checkout.home.join("gitconfig"))
            .env("GIT_CEILING_DIRECTORIES", dir)
            .env("PSIV_HEAVY_LOCK", &lock_file)
            .env("PSIV_NATIVE_VERIFY_BINARY", &verifier)
            .env("PSIV_GODOT", "rel-bin/fake-godot")
            .env("PSIV_AUTOSTART", "must-be-stripped")
            .env("PSIV_RETAIL_PACE", "1")
            .env(
                "UNRELATED_NON_UTF8_VALUE",
                OsString::from_vec(vec![b'x', 0xff, 0xfe]),
            )
            .env(
                OsString::from_vec(b"UNRELATED_NON_UTF8_KEY_\xff".to_vec()),
                "1",
            )
            .args([
                "ending",
                "staff",
                "--no-build",
                "--display",
                ":74",
                "--root",
                "../checkout",
                "--receipt-dir",
                receipt_name,
                "--oracle-host",
                "rel-bin/oracle-probe",
            ]);
        cmd
    };

    // Invalid explicit gate overrides refuse closed without falling back to the linked gate.
    for (label, as_flag, value) in [
        ("bad-flag", true, OsStr::new("missing-gate")),
        ("bad-env", false, OsStr::new("missing-gate")),
        ("empty-env", false, OsStr::new("")),
        ("non-utf8-gate", false, OsStr::from_bytes(b"\xff")),
    ] {
        let receipt_name = format!("refused-{label}");
        let mut cmd = base_cmd(&receipt_name);
        if as_flag {
            cmd.arg("--gate-bin").arg(value);
        } else {
            cmd.env(GATE_BINARY_ENV, value);
        }
        let out = cmd.output().expect("run invalid gate override");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{label}: {stderr}");
        assert!(
            stderr.contains("ending staff: refused,"),
            "{label}: {stderr}"
        );
        if label == "non-utf8-gate" {
            assert!(
                stderr.contains(GATE_BINARY_ENV) && stderr.contains("non-UTF-8"),
                "{label}: {stderr}"
            );
        }
        assert!(!caller_cwd.join(&receipt_name).exists(), "{label}");
        assert!(!lock_file.exists(), "{label}");
    }

    // Default linked gate ignores PATH decoys, resolves relative PSIV_GODOT and
    // --oracle-host from caller_cwd, survives unrelated non-UTF-8 env entries,
    // and passes the absolutized PSIV_GODOT through the godot slot-1 handoff.
    let out = base_cmd("rel-receipt")
        .output()
        .expect("run isolated ending with default linked gate");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(1),
        "stdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(!stderr.contains("panicked"), "{stderr}");
    assert!(
        !decoy_log.exists(),
        "PATH psiv-gate decoy was unexpectedly invoked:\n{}",
        fs::read_to_string(&decoy_log).unwrap_or_default()
    );
    assert!(!fixture.gate_log.exists());
    assert!(lock_file.exists(), "linked gate must use isolated lock");
    assert_lock_released(&lock_file);

    let marker = fs::read_to_string(&oracle_marker).expect("read oracle lock marker");
    assert_eq!(
        marker.trim(),
        format!("HELD={} CLASS=godot SLOTS=1", lock_file.display())
    );
    let handed_godot = fs::read_to_string(&godot_env_log).expect("read handed PSIV_GODOT");
    assert_eq!(
        fs::canonicalize(handed_godot.trim()).expect("canonicalize handed PSIV_GODOT"),
        fs::canonicalize(&rel_godot).expect("canonicalize relative godot")
    );

    let receipt_dir = caller_cwd.join("rel-receipt");
    assert!(receipt_dir.is_dir());
    assert!(!receipt_dir.join(".driver").exists());
    assert!(!receipt_dir.join("receipt.json").exists());
}
