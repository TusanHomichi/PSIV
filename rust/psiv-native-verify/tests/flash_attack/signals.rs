#![cfg(target_os = "linux")]
//! Hermetic signal-cancellation, lock-lifetime, waiting-point, partial-receipt,
//! detached-stubborn-child reaping, and healthy-run tests for
//! `psiv-native-verify flash-attack` (`#887`).
//!
//! Reuses the shared real `psiv_gate::reservation` / `psiv_gate::supervise`
//! helpers from `tests/certification/signals/helpers.rs` and event-driven
//! FIFO / `inotify` readiness from `tests/support/replay/` with zero real
//! Godot, ROM, pack, or capture inputs.

use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use psiv_gate::lock_reporting::RUNNER_WAIT_ENV;
use psiv_native_verify::certification::{
    GATE_BINARY_ENV, HEAVY_LOCK_CLASS_ENV, HEAVY_LOCK_HELD_ENV, HEAVY_LOCK_SLOTS_ENV,
};
use rustix::process::Signal;
use serde_json::{Value, json};

use crate::cargo_artifacts::copy_verifier;
use crate::fake_godot::write_fake_godot_stub;
use crate::replay::godot::sh_single_quote;
use crate::replay::process::{ChildCleanupGuard, PidFilesCleanupGuard, read_pid_file};
use crate::replay::readiness::{ReadyFifo, wait_for_wait_file};
use crate::replay::{LAUNCH_TIMEOUT, setup_guard_godot, spawn_lock_holder};
use crate::run_root_common::sorted_names;
use crate::signal_helpers::{
    BIN, assert_dead_soon, assert_lock_released, is_lock_held, orphan_spawn_snippet, send_signal,
    setup_real_gate_wrapper, wait_child_output, write_executable,
};
use crate::{FlashAttackFixture, assert_only_driver_psiv_env, read_receipt};

struct SignalGodotSpec<'a> {
    godot_pid_file: Option<&'a Path>,
    grand_pid_file: Option<&'a Path>,
    orphan_pid_file: &'a Path,
    ready_fifo: Option<&'a Path>,
    report_mode: &'a str,
    stubborn: bool,
    hold: bool,
}

fn setup_signal_fake_godot(dir: &Path, spec: &SignalGodotSpec<'_>) -> PathBuf {
    let bin = dir.join("bin/signal-fake-godot");
    let orphan_cmd = orphan_spawn_snippet(spec.orphan_pid_file, true);
    let mut preamble = String::new();
    preamble.push_str("printf 'synthetic flash run log\\n'\n");
    preamble.push_str("export FAKE_GODOT_LOG_TEXT='synthetic flash godot log\n'\n");
    preamble.push_str(&format!(
        "export FAKE_REPORT_MODE={}\n",
        sh_single_quote(spec.report_mode)
    ));
    preamble.push_str(&format!(
        "export FAKE_ORPHAN_CMD={}\n",
        sh_single_quote(&orphan_cmd)
    ));
    preamble.push_str(&format!(
        "export FAKE_ORPHAN_PID_FILE={}\n",
        sh_single_quote(&spec.orphan_pid_file.to_string_lossy())
    ));
    if let Some(grand_pid_file) = spec.grand_pid_file {
        preamble.push_str(&format!(
            "export FAKE_GRAND_PID_FILE={}\n",
            sh_single_quote(&grand_pid_file.to_string_lossy())
        ));
    }
    if let Some(godot_pid_file) = spec.godot_pid_file {
        preamble.push_str(&format!(
            "export FAKE_READY_FILE={}\n",
            sh_single_quote(&godot_pid_file.to_string_lossy())
        ));
    }
    if let Some(ready_fifo) = spec.ready_fifo {
        preamble.push_str(&format!(
            "export FAKE_READY_FIFO={}\n",
            sh_single_quote(&ready_fifo.to_string_lossy())
        ));
    }
    if spec.stubborn {
        preamble.push_str("export FAKE_STUBBORN='1'\n");
    }
    if spec.hold {
        preamble.push_str("export FAKE_HOLD_FOREVER='1'\n");
    }
    write_fake_godot_stub(&bin, "synthetic", &preamble)
}

fn spawn_real_gate_flash(
    fixture: &FlashAttackFixture,
    real_gate: &Path,
    godot_bin: &Path,
    receipt_dir: &Path,
    extra_args: &[&str],
    extra_env: &[(&str, &Path)],
) -> Child {
    let mut cmd = Command::new(BIN);
    cmd.args([
        "flash-attack",
        "--no-build",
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
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    cmd.spawn().expect("spawn psiv-native-verify flash-attack")
}

#[test]
fn flash_attack_cli_through_real_psiv_gate_healthy_run_reaps_detached_stubborn_and_releases_lock() {
    let fixture = FlashAttackFixture::new("flash-sig-healthy");
    let real_gate = setup_real_gate_wrapper(&fixture.checkout.dir);
    let orphan_pid_file = fixture.checkout.dir.join("healthy-orphan.pid");
    let mut pid_guard = PidFilesCleanupGuard::new(vec![orphan_pid_file.clone()]);
    let fake_godot = setup_signal_fake_godot(
        &fixture.checkout.dir,
        &SignalGodotSpec {
            godot_pid_file: None,
            grand_pid_file: None,
            orphan_pid_file: &orphan_pid_file,
            ready_fifo: None,
            report_mode: "pass",
            stubborn: false,
            hold: false,
        },
    );
    let receipt_dir = fixture.checkout.dir.join("receipt-healthy");

    let mut child = ChildCleanupGuard::new(spawn_real_gate_flash(
        &fixture,
        &real_gate,
        &fake_godot,
        &receipt_dir,
        &["--case", "locusta=12"],
        &[],
    ));
    let output = wait_child_output(child.take());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(stdout.contains("flash attack: 1/1 cases pass;"), "{stdout}");

    let orphan_pid = read_pid_file(&orphan_pid_file);
    assert_dead_soon(orphan_pid, "healthy run detached stubborn orphan");
    pid_guard.disarm();
    assert_lock_released(&fixture.lock_file);
    assert_eq!(
        sorted_names(&receipt_dir.join("run-root")),
        vec!["run-root.json"]
    );
    assert!(!receipt_dir.join(".driver").exists());

    let receipt = read_receipt(&receipt_dir);
    assert_eq!(receipt["cases"][0]["pass"], json!(true));
    assert!(
        receipt.get("interrupted").is_none(),
        "healthy receipt must omit interrupted key: {receipt}"
    );
}

#[test]
fn flash_attack_cli_through_real_psiv_gate_handles_sigint_sigterm_sighup_reaps_detached_stubborn_and_preserves_partial_receipt()
 {
    let cases = [
        (Signal::INT, "SIGINT", 130, "truncated", false),
        (Signal::TERM, "SIGTERM", 143, "pass", true),
        (Signal::HUP, "SIGHUP", 129, "none", false),
    ];

    for (signal, sig_name, expected_code, report_mode, stubborn) in cases {
        let fixture = FlashAttackFixture::new(&format!("flash-sig-real-gate-{sig_name}"));
        let real_gate = setup_real_gate_wrapper(&fixture.checkout.dir);
        let godot_pid_file = fixture.checkout.dir.join("godot.pid");
        let grand_pid_file = fixture.checkout.dir.join("grand.pid");
        let orphan_pid_file = fixture.checkout.dir.join("orphan.pid");
        let ready_fifo = ReadyFifo::create(fixture.checkout.dir.join("godot-ready.fifo"));
        let mut pid_guard = PidFilesCleanupGuard::new(vec![
            godot_pid_file.clone(),
            grand_pid_file.clone(),
            orphan_pid_file.clone(),
        ]);
        let fake_godot = setup_signal_fake_godot(
            &fixture.checkout.dir,
            &SignalGodotSpec {
                godot_pid_file: Some(&godot_pid_file),
                grand_pid_file: Some(&grand_pid_file),
                orphan_pid_file: &orphan_pid_file,
                ready_fifo: Some(ready_fifo.path()),
                report_mode,
                stubborn,
                hold: true,
            },
        );
        let receipt_dir = fixture.checkout.dir.join(format!("receipt-{sig_name}"));

        // Two default cases: interrupting case 1 must never start case 2.
        let mut child = ChildCleanupGuard::new(spawn_real_gate_flash(
            &fixture,
            &real_gate,
            &fake_godot,
            &receipt_dir,
            &[],
            &[],
        ));
        let godot_pid: u32 = ready_fifo
            .wait_line_or_child_exit(child.child_mut(), LAUNCH_TIMEOUT)
            .unwrap_or_else(|err| panic!("{sig_name}: fake-godot never signaled ready: {err}"))
            .parse()
            .expect("parse godot pid");
        let grand_pid = read_pid_file(&grand_pid_file);
        let orphan_pid = read_pid_file(&orphan_pid_file);
        assert!(
            is_lock_held(&fixture.lock_file),
            "{sig_name}: real psiv-gate heavy lock must be held during case"
        );

        let child_pid = child.child_mut().id();
        send_signal(child_pid, signal);
        std::thread::sleep(Duration::from_millis(250));
        assert!(
            is_lock_held(&fixture.lock_file),
            "{sig_name}: heavy lock released prematurely before descendants were reaped"
        );
        if signal == Signal::TERM {
            // A subsequent signal during grace must not overwrite SIGTERM (143).
            send_signal(child_pid, Signal::INT);
        }

        let output = wait_child_output(child.take());
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(
            output.status.code(),
            Some(expected_code),
            "sig={sig_name}\nstdout:\n{stdout}\nstderr:\n{stderr}"
        );

        assert_dead_soon(godot_pid, &format!("{sig_name} fake-godot"));
        assert_dead_soon(grand_pid, &format!("{sig_name} PGID grandchild"));
        assert_dead_soon(orphan_pid, &format!("{sig_name} detached stubborn orphan"));
        pid_guard.disarm();
        assert_lock_released(&fixture.lock_file);
        assert_eq!(
            sorted_names(&receipt_dir.join("run-root")),
            vec!["run-root.json"]
        );
        assert!(!receipt_dir.join(".driver").exists());
        assert!(
            !receipt_dir.join("sand-newt-saves").exists(),
            "{sig_name}: second case must not start after interruption"
        );

        let receipt = read_receipt(&receipt_dir);
        assert_eq!(
            receipt["interrupted"],
            json!(format!("interrupted by {sig_name}")),
            "{sig_name}"
        );
        let recorded = receipt["cases"].as_array().expect("cases array");
        assert_eq!(
            recorded.len(),
            1,
            "{sig_name}: only case 1 should be recorded"
        );
        assert_eq!(recorded[0]["case"], json!("locusta"));
        assert_eq!(recorded[0]["pass"], json!(false));
        assert_eq!(
            fs::read_to_string(receipt_dir.join("locusta-run.log")).expect("partial run log"),
            "synthetic flash run log\n"
        );
        assert!(
            stdout.contains(&format!(
                "flash attack: interrupted (interrupted by {sig_name});"
            )) && stdout.contains("receipt="),
            "sig={sig_name}\nstdout:\n{stdout}"
        );
    }
}

#[test]
fn flash_attack_cli_direct_admitted_worker_handles_sigint_sigterm_sighup_and_reaps_detached_stubborn()
 {
    for (signal, sig_name, expected_code) in [
        (Signal::INT, "SIGINT", 130),
        (Signal::TERM, "SIGTERM", 143),
        (Signal::HUP, "SIGHUP", 129),
    ] {
        let fixture = FlashAttackFixture::new(&format!("flash-sig-admitted-{sig_name}"));
        let holder = fixture.hold("godot");
        let godot_pid_file = fixture.checkout.dir.join("godot.pid");
        let orphan_pid_file = fixture.checkout.dir.join("orphan.pid");
        let ready_fifo = ReadyFifo::create(fixture.checkout.dir.join("admitted-ready.fifo"));
        let mut pid_guard =
            PidFilesCleanupGuard::new(vec![godot_pid_file.clone(), orphan_pid_file.clone()]);
        let fake_godot = setup_signal_fake_godot(
            &fixture.checkout.dir,
            &SignalGodotSpec {
                godot_pid_file: Some(&godot_pid_file),
                grand_pid_file: None,
                orphan_pid_file: &orphan_pid_file,
                ready_fifo: Some(ready_fifo.path()),
                report_mode: "none",
                stubborn: true,
                hold: true,
            },
        );
        let receipt_dir = fixture
            .checkout
            .dir
            .join(format!("receipt-admitted-{sig_name}"));

        let mut child = ChildCleanupGuard::new(
            Command::new(BIN)
                .args([
                    "flash-attack",
                    "--internal-held-flash-attack",
                    "--no-build",
                    "--gate-bin",
                    fixture.gate_bin.to_str().unwrap(),
                    "--root",
                    fixture.checkout.source.to_str().unwrap(),
                    "--receipt-dir",
                    receipt_dir.to_str().unwrap(),
                    "--case",
                    "locusta=12",
                ])
                .env("PSIV_GODOT", &fake_godot)
                .env("PSIV_HEAVY_LOCK", &fixture.lock_file)
                .env(HEAVY_LOCK_HELD_ENV, &fixture.lock_file)
                .env(HEAVY_LOCK_CLASS_ENV, "godot")
                .env(HEAVY_LOCK_SLOTS_ENV, "1")
                .env("HOME", &fixture.checkout.home)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", fixture.checkout.home.join("gitconfig"))
                .env("GIT_CEILING_DIRECTORIES", &fixture.checkout.dir)
                .env_remove(GATE_BINARY_ENV)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("spawn admitted flash-attack worker"),
        );

        let godot_pid: u32 = ready_fifo
            .wait_line_or_child_exit(child.child_mut(), LAUNCH_TIMEOUT)
            .unwrap_or_else(|err| {
                panic!("admitted {sig_name}: fake-godot never signaled ready: {err}")
            })
            .parse()
            .expect("parse godot pid");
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
        assert_dead_soon(godot_pid, &format!("admitted {sig_name} fake-godot"));
        assert_dead_soon(
            orphan_pid,
            &format!("admitted {sig_name} detached stubborn orphan"),
        );
        pid_guard.disarm();
        assert_eq!(
            sorted_names(&receipt_dir.join("run-root")),
            vec!["run-root.json"]
        );
        assert!(!receipt_dir.join(".driver").exists());
        let receipt = read_receipt(&receipt_dir);
        assert_eq!(receipt["cases"][0]["pass"], json!(false));
        assert_eq!(
            receipt["interrupted"],
            json!(format!("interrupted by {sig_name}"))
        );

        drop(holder);
        assert_lock_released(&fixture.lock_file);
    }
}

#[test]
fn flash_attack_cli_cancelled_at_heavy_lock_waiting_point_handles_sigint_sigterm_sighup() {
    for (signal, sig_name, expected_code) in [
        (Signal::INT, "SIGINT", 130),
        (Signal::TERM, "SIGTERM", 143),
        (Signal::HUP, "SIGHUP", 129),
    ] {
        let fixture = FlashAttackFixture::new(&format!("flash-sig-wait-{sig_name}"));
        let real_gate = setup_real_gate_wrapper(&fixture.checkout.dir);
        let waits_dir = fixture.checkout.dir.join("waits");
        fs::create_dir_all(&waits_dir).expect("create waits dir");
        let holder_ready_fifo = ReadyFifo::create(fixture.checkout.dir.join("holder.ready.fifo"));
        let holder_release_fifo =
            ReadyFifo::create(fixture.checkout.dir.join("holder.release.fifo"));
        let godot_started = fixture.checkout.dir.join("godot-must-not-run");

        // Model another test forking while this wrapper was being written.
        // Its inherited writer can outlive our close until that child execs.
        let writer = std::fs::OpenOptions::new()
            .write(true)
            .open(&real_gate)
            .expect("hold the gate wrapper open across startup");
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
        drop(writer);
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
        let mut waiting = ChildCleanupGuard::new(spawn_real_gate_flash(
            &fixture,
            &real_gate,
            &guard_godot,
            &receipt_dir,
            &[],
            &[(RUNNER_WAIT_ENV, &waits_dir)],
        ));

        wait_for_wait_file(
            "flash-attack",
            waiting.child_mut(),
            &waits_dir,
            LAUNCH_TIMEOUT,
        );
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
fn internal_flash_attack_refuses_forged_and_unheld_lock_markers() {
    let fixture = FlashAttackFixture::new("flash-forged-lock");
    let dir = &fixture.checkout.dir;
    fs::write(&fixture.lock_file, b"").expect("create unheld lock file");
    let other = dir.join("other.lock");
    fs::write(&other, b"").expect("create unrelated lock file");
    let godot_started = dir.join("godot-must-not-run");
    let guard_godot = setup_guard_godot(dir, &godot_started);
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
                "flash-attack",
                "--internal-held-flash-attack",
                "--no-build",
                "--root",
            ])
            .arg(&fixture.checkout.source)
            .arg("--receipt-dir")
            .arg(&receipt)
            .args(["--case", "locusta=12"]);
        if pass_gate_bin {
            cmd.arg("--gate-bin").arg(&fixture.gate_bin);
        }
        let out = cmd.output().expect("run forged internal flash-attack");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{name}: {stderr}");
        assert!(
            stderr.contains("flash attack: refused,"),
            "{name}: {stderr}"
        );
        assert!(!receipt.exists(), "{name}: created receipt dir");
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
            "flash-attack",
            "--internal-held-flash-attack",
            "--no-build",
            "--root",
        ])
        .arg(&fixture.checkout.source)
        .arg("--receipt-dir")
        .arg(&receipt)
        .args(["--case", "locusta=12"])
        .output()
        .expect("run incompatible held-class internal flash-attack");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{stderr}");
    assert!(stderr.contains("flash attack: refused,"), "{stderr}");
    assert!(!receipt.exists());
    assert!(!godot_started.exists());
    drop(ext_holder);
    assert_lock_released(&fixture.lock_file);
}

#[test]
fn default_linked_gate_ignores_path_decoys_accepts_relative_godot_and_non_utf8_env() {
    let fixture = FlashAttackFixture::new("flash-linked-gate");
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
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexit 99\n",
            decoy_log.display()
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
    let rel_godot = write_fake_godot_stub(&caller_cwd.join("rel-bin/fake-godot"), "rel", "");
    assert!(!root.join("rel-bin/fake-godot").exists());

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
                "flash-attack",
                "--no-build",
                "--root",
                "../checkout",
                "--receipt-dir",
                receipt_name,
                "--case",
                "locusta=12",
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
            stderr.contains("flash attack: refused,"),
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

    // Default linked gate ignores PATH decoys, resolves relative PSIV_GODOT from caller_cwd,
    // survives unrelated non-UTF-8 environment entries, and strips inherited PSIV_* keys.
    let trace_dir = dir.join("linked-traces");
    let out = base_cmd("rel-receipt")
        .env("FAKE_TRACE_DIR", &trace_dir)
        .output()
        .expect("run isolated flash-attack with default linked gate");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(0),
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

    let receipt_dir = caller_cwd.join("rel-receipt");
    assert_eq!(
        sorted_names(&receipt_dir.join("run-root")),
        vec!["run-root.json"]
    );
    let receipt = read_receipt(&receipt_dir);
    assert_eq!(receipt["cases"][0]["case"], json!("locusta"));
    assert_eq!(receipt["cases"][0]["pass"], json!(true));

    let trace: Value = serde_json::from_str(
        &fs::read_to_string(trace_dir.join("formation-12.json")).expect("read linked trace"),
    )
    .expect("parse linked trace");
    let godot_argv0 = trace["argv"][0].as_str().expect("trace argv[0]");
    assert_eq!(
        fs::canonicalize(godot_argv0).expect("canonicalize trace argv[0]"),
        fs::canonicalize(&rel_godot).expect("canonicalize relative godot")
    );
    assert_only_driver_psiv_env(trace["env"].as_object().expect("trace env"));
}
