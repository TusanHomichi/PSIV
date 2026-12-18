#![cfg(target_os = "linux")]
//! Hermetic signal-cancellation tests (`SIGTERM` / `SIGINT` / `SIGHUP`) for
//! `psiv-native-verify certify`, covering `psiv-gate` supervised command
//! reservations, already-admitted workers, production `timeout` launches,
//! detached `setsid` orphans, and partial receipts (`#887`).
//!
//! Zero real Godot, Xvfb, ROM, or oracle host runs: every external tool is a
//! synthetic shell script inside a per-test scratch directory.

use crate::signal_helpers as helpers;

pub(crate) use helpers::{
    run_capture_helper_if_requested, run_detached_orphan_helper_if_requested,
    run_gate_lock_helper_if_requested,
};

use std::fs;
use std::process::{Command, Stdio};

use psiv_native_verify::certification::{
    HEAVY_LOCK_CLASS_ENV, HEAVY_LOCK_HELD_ENV, HEAVY_LOCK_SLOTS_ENV,
};
use psiv_native_verify::sha256;
use rustix::process::Signal;
use serde_json::Value;

use self::helpers::{
    BIN, CAPTURE_HELPER_ENV, assert_dead_soon, assert_lock_released, is_lock_held,
    orphan_spawn_snippet, send_signal, setup_checkout_with_version, setup_fake_godot_version_only,
    setup_fake_xvfb, setup_real_gate_wrapper, solid_retail_png, wait_child_output, wait_for_file,
    wait_for_pid, write_executable,
};

/// Reproduce a detached descendant retaining stdout after its parent exits.
/// The test owns the extra writer so even a broken collector can be released.
#[test]
fn child_output_wait_has_a_deadline_even_when_an_inherited_pipe_stays_open() {
    use std::os::fd::OwnedFd;
    use std::process::ChildStdout;
    use std::sync::mpsc;
    use std::time::Duration;

    let (reader, writer) = std::io::pipe().unwrap();
    let mut child = Command::new("/bin/sh")
        .args(["-c", "printf ready"])
        .stdout(writer.try_clone().unwrap())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdout = Some(ChildStdout::from(OwnedFd::from(reader)));
    assert!(child.wait().unwrap().success());
    let (send, receive) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        let result = std::panic::catch_unwind(|| {
            helpers::wait_child_output_for(child, Duration::from_millis(100))
        });
        let diagnostic = result.err().and_then(|e| e.downcast::<String>().ok());
        send.send(diagnostic).unwrap();
    });
    let outcome = receive.recv_timeout(Duration::from_secs(3));
    drop(writer);
    worker.join().unwrap();
    let message = outcome
        .expect("inherited stdout bypassed the deadline")
        .expect("unexpected success");
    assert!(
        message.contains("timed out") && message.contains("ready"),
        "{message}"
    );
}

#[test]
fn both_output_pipes_drain_while_the_child_is_running() {
    use std::time::Duration;
    let child = Command::new("/bin/sh")
        .args([
            "-c",
            "head -c 262144 /dev/zero && head -c 262144 /dev/zero >&2",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let output = helpers::wait_child_output_for(child, Duration::from_secs(3));
    assert!(output.status.success());
    assert_eq!(output.stdout, vec![0; 262144]);
    assert_eq!(output.stderr, vec![0; 262144]);
}

#[test]
fn cancelling_a_gate_or_git_query_reaps_its_pipe_holders() {
    for query in ["gate", "git"] {
        let checkout = setup_checkout_with_version(&format!("certify-probe-{query}"));
        let lock = checkout.dir.join("isolated.lock");
        let receipt = checkout.dir.join("receipt");
        let godot = setup_fake_godot_version_only(&checkout.dir);
        let pid = checkout.dir.join("pipe-holder.pid");
        let probe = checkout.dir.join("bin").join(query);
        write_executable(
            &probe,
            &format!(
                "#!/bin/sh\nset -eu\nsleep 30 &\nprintf '%s\\n' \"$!\" > '{}'\nwait\n",
                pid.display()
            ),
        );
        let mut cmd = Command::new(BIN);
        cmd.args([
            "certify",
            "--backend",
            "godot",
            "--no-build",
            "--no-oracle-regen",
            "--only",
            "title",
            "--display",
            ":43",
        ])
        .arg("--root")
        .arg(&checkout.source)
        .arg("--receipt-dir")
        .arg(&receipt)
        .env("PSIV_GODOT", godot)
        .env("PSIV_HEAVY_LOCK", &lock)
        .env("PSIV_SETTINGS", checkout.dir.join("settings.json"))
        .env("PSIV_SAVE_DIR", checkout.dir.join("saves"))
        .env_remove(HEAVY_LOCK_HELD_ENV)
        .env_remove(HEAVY_LOCK_CLASS_ENV)
        .env_remove(HEAVY_LOCK_SLOTS_ENV)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
        if query == "git" {
            let mut path = checkout.dir.join("bin").into_os_string();
            path.push(":");
            path.push(std::env::var_os("PATH").unwrap());
            cmd.arg("--internal-held-capture")
                .args(["--jobs", "1"])
                .env("PATH", path)
                .env(HEAVY_LOCK_HELD_ENV, &lock)
                .env(HEAVY_LOCK_CLASS_ENV, "godot")
                .env(HEAVY_LOCK_SLOTS_ENV, "1");
        } else {
            cmd.arg("--gate-bin").arg(probe);
        }
        let mut child = cmd.spawn().unwrap();
        let pipe_holder = wait_for_pid(&mut child, &pid);
        send_signal(child.id(), Signal::TERM);
        let output = wait_child_output(child);
        assert_eq!(output.status.code(), Some(143), "{query}: {output:?}");
        assert_dead_soon(pipe_holder, query);
        assert!(!receipt.join("certify.json").exists());
    }
}

#[test]
fn certify_cli_through_real_psiv_gate_lock_cancels_oracle_reaps_detached_and_flushes_receipt() {
    for (signal, sig_name, expected_code) in [
        (Signal::TERM, "SIGTERM", 143),
        (Signal::INT, "SIGINT", 130),
        (Signal::HUP, "SIGHUP", 129),
    ] {
        let checkout = setup_checkout_with_version(&format!("certify-sig-real-gate-{sig_name}"));
        let lock_file = checkout.dir.join("heavy.lock");
        let receipt = checkout
            .source
            .join(format!("build/certify/sig-{sig_name}"));
        let oracle_pid_file = checkout.dir.join("oracle.pid");
        let grand_pid_file = checkout.dir.join("oracle-grand.pid");
        let orphan_pid_file = checkout.dir.join("oracle-orphan.pid");

        let real_gate = setup_real_gate_wrapper(&checkout.dir);
        let fake_godot = setup_fake_godot_version_only(&checkout.dir);
        let fake_oracle = checkout.dir.join("bin/blocking-oracle");
        let spawn_orphan = orphan_spawn_snippet(&orphan_pid_file, true);
        write_executable(
            &fake_oracle,
            &format!(
                "#!/bin/sh\n\
                 set -eu\n\
                 sleep 120 &\n\
                 printf '%s\\n' \"$!\" > '{grand}.tmp'\n\
                 mv '{grand}.tmp' '{grand}'\n\
                 {spawn_orphan}\n\
                 printf '%s\\n' \"$$\" > '{pid}.tmp'\n\
                 mv '{pid}.tmp' '{pid}'\n\
                 while true; do sleep 1; done\n",
                grand = grand_pid_file.display(),
                pid = oracle_pid_file.display(),
            ),
        );

        let mut child = Command::new(BIN)
            .args([
                "certify",
                "--backend",
                "godot",
                "--no-build",
                "--jobs",
                "1",
                "--only",
                "meeting-rika",
                "battle-status",
                "--display",
                ":71",
                "--root",
                checkout.source.to_str().unwrap(),
                "--receipt-dir",
                receipt.to_str().unwrap(),
                "--gate-bin",
                real_gate.to_str().unwrap(),
                "--oracle-host",
                fake_oracle.to_str().unwrap(),
            ])
            .env("PSIV_GODOT", &fake_godot)
            .env("PSIV_HEAVY_LOCK", &lock_file)
            .env_remove(HEAVY_LOCK_HELD_ENV)
            .env_remove(HEAVY_LOCK_CLASS_ENV)
            .env_remove(HEAVY_LOCK_SLOTS_ENV)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn certify");

        let oracle_pid = wait_for_pid(&mut child, &oracle_pid_file);
        let grand_pid = wait_for_pid(&mut child, &grand_pid_file);
        let orphan_pid = wait_for_pid(&mut child, &orphan_pid_file);
        assert!(
            is_lock_held(&lock_file),
            "real psiv-gate heavy lock must be held during certify"
        );

        // Send signal to the outer PID (now running the supervised lock reservation).
        send_signal(child.id(), signal);
        let output = wait_child_output(child);
        assert_eq!(
            output.status.code(),
            Some(expected_code),
            "sig={sig_name}\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );

        assert_dead_soon(oracle_pid, "fake oracle host");
        assert_dead_soon(grand_pid, "fake oracle grandchild");
        assert_dead_soon(orphan_pid, "fake oracle detached setsid orphan");
        assert_lock_released(&lock_file);

        // Run root was released and partial interrupted certify.json was written.
        assert!(receipt.join("run-root/run-root.json").is_file());
        assert!(!receipt.join("run-root/godot").exists());
        let receipt_json: Value =
            serde_json::from_str(&fs::read_to_string(receipt.join("certify.json")).unwrap())
                .unwrap();
        assert_eq!(
            receipt_json["interrupted"],
            format!("interrupted by {sig_name}")
        );
        let pairs = receipt_json["pairs"].as_array().unwrap();
        assert_eq!(pairs.len(), 2);
        for pair in pairs {
            assert_eq!(pair["pass"], false);
            assert_eq!(pair["error"], "interrupted before its capture finished");
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.contains(&format!("certify: interrupted (interrupted by {sig_name})")),
            "{stdout}"
        );
    }
}

#[test]
fn certify_cli_direct_admitted_worker_handles_sigterm_sigint_and_sighup() {
    for (signal, sig_name, expected_code) in [
        (Signal::TERM, "SIGTERM", 143),
        (Signal::INT, "SIGINT", 130),
        (Signal::HUP, "SIGHUP", 129),
    ] {
        let checkout = setup_checkout_with_version(&format!("certify-admitted-{sig_name}"));
        let lock_file = checkout.dir.join("held.lock");
        fs::write(&lock_file, "").unwrap();
        let receipt = checkout.dir.join(format!("receipt-admitted-{sig_name}"));
        let oracle_pid_file = checkout.dir.join("oracle.pid");
        let orphan_pid_file = checkout.dir.join("oracle-orphan.pid");

        let fake_godot = setup_fake_godot_version_only(&checkout.dir);
        let fake_oracle = checkout.dir.join("bin/blocking-oracle");
        let spawn_orphan = orphan_spawn_snippet(&orphan_pid_file, false);
        write_executable(
            &fake_oracle,
            &format!(
                "#!/bin/sh\n\
                 set -eu\n\
                 {spawn_orphan}\n\
                 printf '%s\\n' \"$$\" > '{pid}.tmp'\n\
                 mv '{pid}.tmp' '{pid}'\n\
                 while true; do sleep 1; done\n",
                pid = oracle_pid_file.display(),
            ),
        );

        let mut child = Command::new(BIN)
            .args([
                "certify",
                "--backend",
                "godot",
                "--internal-held-capture",
                "--no-build",
                "--jobs",
                "1",
                "--only",
                "meeting-rika",
                "--display",
                ":72",
                "--root",
                checkout.source.to_str().unwrap(),
                "--receipt-dir",
                receipt.to_str().unwrap(),
                "--oracle-host",
                fake_oracle.to_str().unwrap(),
            ])
            .env("PSIV_GODOT", &fake_godot)
            .env(HEAVY_LOCK_HELD_ENV, &lock_file)
            .env(HEAVY_LOCK_CLASS_ENV, "godot")
            .env(HEAVY_LOCK_SLOTS_ENV, "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn admitted certify");

        let oracle_pid = wait_for_pid(&mut child, &oracle_pid_file);
        let orphan_pid = wait_for_pid(&mut child, &orphan_pid_file);
        send_signal(child.id(), signal);
        let output = wait_child_output(child);
        assert_eq!(
            output.status.code(),
            Some(expected_code),
            "sig={sig_name}\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert_dead_soon(oracle_pid, "admitted oracle host");
        assert_dead_soon(orphan_pid, "admitted oracle detached orphan");
        assert!(!receipt.join("run-root/godot").exists());
        let receipt_json: Value =
            serde_json::from_str(&fs::read_to_string(receipt.join("certify.json")).unwrap())
                .unwrap();
        assert_eq!(
            receipt_json["interrupted"],
            format!("interrupted by {sig_name}")
        );
    }
}

#[test]
fn certify_cli_cancels_outer_build_under_real_psiv_gate_without_starting_captures() {
    for (signal, sig_name, expected_code) in [
        (Signal::TERM, "SIGTERM", 143),
        (Signal::INT, "SIGINT", 130),
        (Signal::HUP, "SIGHUP", 129),
    ] {
        let checkout = setup_checkout_with_version(&format!("certify-outer-build-{sig_name}"));
        let lock_file = checkout.dir.join("heavy.lock");
        let receipt = checkout.dir.join("receipt-must-not-start");
        let cargo_pid_file = checkout.dir.join("cargo.pid");
        let orphan_pid_file = checkout.dir.join("cargo-orphan.pid");

        let real_gate = setup_real_gate_wrapper(&checkout.dir);
        let fake_godot = setup_fake_godot_version_only(&checkout.dir);
        let fake_cargo = checkout.dir.join("bin/fake-cargo");
        let spawn_orphan = orphan_spawn_snippet(&orphan_pid_file, false);
        write_executable(
            &fake_cargo,
            &format!(
                "#!/bin/sh\n\
                 set -eu\n\
                 {spawn_orphan}\n\
                 printf '%s\\n' \"$$\" > '{pid}.tmp'\n\
                 mv '{pid}.tmp' '{pid}'\n\
                 while true; do sleep 1; done\n",
                pid = cargo_pid_file.display(),
            ),
        );

        let mut child = Command::new(BIN)
            .args([
                "certify",
                "--backend",
                "godot",
                "--jobs",
                "1",
                "--only",
                "title",
                "--display",
                ":73",
                "--root",
                checkout.source.to_str().unwrap(),
                "--receipt-dir",
                receipt.to_str().unwrap(),
                "--gate-bin",
                real_gate.to_str().unwrap(),
                "--cargo-bin",
                fake_cargo.to_str().unwrap(),
            ])
            .env("PSIV_GODOT", &fake_godot)
            .env("PSIV_HEAVY_LOCK", &lock_file)
            .env_remove(HEAVY_LOCK_HELD_ENV)
            .env_remove(HEAVY_LOCK_CLASS_ENV)
            .env_remove(HEAVY_LOCK_SLOTS_ENV)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn outer certify with build");

        let cargo_pid = wait_for_pid(&mut child, &cargo_pid_file);
        let orphan_pid = wait_for_pid(&mut child, &orphan_pid_file);
        assert!(
            is_lock_held(&lock_file),
            "extension heavy lock must be held during outer cargo build"
        );

        send_signal(child.id(), signal);
        let output = wait_child_output(child);
        assert_eq!(
            output.status.code(),
            Some(expected_code),
            "sig={sig_name}\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );

        assert_dead_soon(cargo_pid, "fake cargo build");
        assert_dead_soon(orphan_pid, "fake cargo detached orphan");
        assert_lock_released(&lock_file);
        assert!(
            !receipt.exists(),
            "capture phase must not start after outer build cancellation"
        );
    }
}

#[test]
fn multi_pair_capture_cancellation_preserves_completed_pair_reaps_timeout_godot_xvfb_and_detached()
{
    let exe = std::env::current_exe().expect("current test executable");
    let png_bytes = solid_retail_png([40, 120, 200]);
    let expected_sha = sha256(&png_bytes);

    let cases = [
        (
            "term-cooperative",
            Signal::TERM,
            "SIGTERM",
            143,
            false,
            true,
        ),
        ("int-cooperative", Signal::INT, "SIGINT", 130, false, true),
        ("hup-cooperative", Signal::HUP, "SIGHUP", 129, false, true),
        ("term-stubborn", Signal::TERM, "SIGTERM", 143, true, true),
        ("hup-admitted", Signal::HUP, "SIGHUP", 129, false, false),
    ];

    for (label, signal, sig_name, expected_code, stubborn, wrapped_in_gate) in cases {
        let checkout = setup_checkout_with_version(&format!("certify-multi-{label}"));
        let expected_dir = checkout.dir.join("expected");
        fs::create_dir_all(&expected_dir).unwrap();
        for n in 1..=3 {
            fs::write(expected_dir.join(format!("frame_{n}.png")), &png_bytes).unwrap();
        }
        let fixtures = checkout.dir.join("fixtures");
        fs::create_dir_all(&fixtures).unwrap();
        fs::write(fixtures.join("pair-first-t300.png"), &png_bytes).unwrap();

        let receipt = checkout.dir.join("receipt");
        let lock_file = checkout.dir.join("heavy.lock");
        let xvfb_pid_file = checkout.dir.join("xvfb.pid");
        let xvfb_sleep_pid_file = checkout.dir.join("xvfb-sleep.pid");
        let xvfb_orphan_pid_file = checkout.dir.join("xvfb-orphan.pid");
        let first_done = checkout.dir.join("first-done");
        let second_pid_file = checkout.dir.join("second-godot.pid");
        let second_grand_file = checkout.dir.join("second-grand.pid");
        let second_orphan_file = checkout.dir.join("second-orphan.pid");

        let fake_xvfb = setup_fake_xvfb(
            &checkout.dir,
            &xvfb_pid_file,
            &xvfb_sleep_pid_file,
            &xvfb_orphan_pid_file,
            stubborn,
        );
        let fake_godot = checkout.dir.join("bin/fake-godot");
        let trap_line = if stubborn {
            "trap '' TERM INT HUP"
        } else {
            "trap 'exit 0' TERM INT HUP"
        };
        let grand_trap = if stubborn {
            "(trap '' TERM INT HUP; sleep 120) &"
        } else {
            "sleep 120 &"
        };
        let spawn_godot_orphan = orphan_spawn_snippet(&second_orphan_file, stubborn);
        write_executable(
            &fake_godot,
            &format!(
                "#!/bin/sh\n\
                 set -eu\n\
                 if [ \"${{1:-}}\" = '--version' ]; then\n\
                   echo '4.7.1.stable.official.synthetic'\n\
                   exit 0\n\
                 fi\n\
                 if [ \"${{PSIV_DEBUG_PAIR:-}}\" = 'first' ]; then\n\
                   shot=$(sed -n 's/.*\"shot\"[[:space:]]*:[[:space:]]*\"\\([^\"]*\\)\".*/\\1/p' \"$PSIV_DEBUG_SHOT_SCHEDULE\" | head -n 1)\n\
                   cp \"$FAKE_SHOT_FIXTURES/pair-first-t300.png\" \"$shot\"\n\
                   printf 'done\\n' > '{first_done}.tmp'\n\
                   mv '{first_done}.tmp' '{first_done}'\n\
                   exit 0\n\
                 fi\n\
                 {trap_line}\n\
                 {grand_trap}\n\
                 printf '%s\\n' \"$!\" > '{grand}.tmp'\n\
                 mv '{grand}.tmp' '{grand}'\n\
                 {spawn_godot_orphan}\n\
                 printf '%s\\n' \"$$\" > '{pid}.tmp'\n\
                 mv '{pid}.tmp' '{pid}'\n\
                 while true; do sleep 1; done\n",
                first_done = first_done.display(),
                grand = second_grand_file.display(),
                pid = second_pid_file.display(),
            ),
        );

        let mut child = if wrapped_in_gate {
            let real_gate = setup_real_gate_wrapper(&checkout.dir);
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
                    "synthetic_certify_capture_helper",
                    "--nocapture",
                ])
                .env("PSIV_HEAVY_LOCK", &lock_file)
                .env(CAPTURE_HELPER_ENV, &checkout.dir)
                .env("TEST_SOURCE", &checkout.source)
                .env("TEST_RECEIPT", &receipt)
                .env("TEST_GODOT", &fake_godot)
                .env("TEST_XVFB", &fake_xvfb)
                .env("TEST_FIXTURES", &fixtures)
                .env("TEST_EXPECTED_SHA", &expected_sha)
                .env_remove(HEAVY_LOCK_HELD_ENV)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("spawn gate-wrapped capture helper")
        } else {
            Command::new(&exe)
                .args(["--exact", "synthetic_certify_capture_helper", "--nocapture"])
                .env(CAPTURE_HELPER_ENV, &checkout.dir)
                .env("TEST_SOURCE", &checkout.source)
                .env("TEST_RECEIPT", &receipt)
                .env("TEST_GODOT", &fake_godot)
                .env("TEST_XVFB", &fake_xvfb)
                .env("TEST_FIXTURES", &fixtures)
                .env("TEST_EXPECTED_SHA", &expected_sha)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("spawn admitted capture helper")
        };

        // Wait until pair-first completed AND pair-second's timeout/Godot, Xvfb,
        // and detached setsid orphans are all live.
        wait_for_file(&mut child, &first_done);
        let xvfb_pid = wait_for_pid(&mut child, &xvfb_pid_file);
        let xvfb_sleep_pid = wait_for_pid(&mut child, &xvfb_sleep_pid_file);
        let xvfb_orphan_pid = wait_for_pid(&mut child, &xvfb_orphan_pid_file);
        let godot_pid = wait_for_pid(&mut child, &second_pid_file);
        let godot_grand_pid = wait_for_pid(&mut child, &second_grand_file);
        let godot_orphan_pid = wait_for_pid(&mut child, &second_orphan_file);
        if wrapped_in_gate {
            assert!(
                is_lock_held(&lock_file),
                "{label}: heavy lock must be held while workers run"
            );
        }

        send_signal(child.id(), signal);
        let output = wait_child_output(child);
        assert_eq!(
            output.status.code(),
            Some(expected_code),
            "{label}\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );

        assert_dead_soon(godot_pid, &format!("{label} fake Godot"));
        assert_dead_soon(godot_grand_pid, &format!("{label} fake Godot grandchild"));
        assert_dead_soon(
            godot_orphan_pid,
            &format!("{label} fake Godot detached setsid orphan"),
        );
        assert_dead_soon(xvfb_pid, &format!("{label} fake Xvfb"));
        assert_dead_soon(xvfb_sleep_pid, &format!("{label} fake Xvfb descendant"));
        assert_dead_soon(
            xvfb_orphan_pid,
            &format!("{label} fake Xvfb detached setsid orphan"),
        );
        if wrapped_in_gate {
            assert_lock_released(&lock_file);
        }

        // Run root released, third pair never started, partial receipt intact.
        assert!(receipt.join("run-root/run-root.json").is_file());
        assert!(!receipt.join("run-root/godot").exists());
        assert!(
            !receipt.join("pair-third-run.log").exists(),
            "{label}: queued pair-third must not have started"
        );

        let receipt_json: Value =
            serde_json::from_str(&fs::read_to_string(receipt.join("certify.json")).unwrap())
                .unwrap();
        assert_eq!(
            receipt_json["interrupted"],
            format!("interrupted by {sig_name}")
        );
        let pairs = receipt_json["pairs"].as_array().unwrap();
        assert_eq!(pairs.len(), 3);
        assert_eq!(pairs[0]["pair"], "pair-first");
        assert_eq!(pairs[0]["pass"], true);
        assert_eq!(pairs[0]["rmse"], "0.000000");
        assert_eq!(pairs[0]["capture_sha256"], expected_sha);

        for idx in [1, 2] {
            assert_eq!(pairs[idx]["pass"], false, "{label} pair {idx}");
            assert_eq!(
                pairs[idx]["error"], "interrupted before its capture finished",
                "{label} pair {idx}"
            );
        }
    }
}

#[test]
fn signal_during_compare_or_exit_scan_reaps_helper_and_keeps_completed_verdicts() {
    for (backend, phase) in [
        ("TEST_CERTIFY_COMPARE", "comparison"),
        ("TEST_CERTIFY_SCANNER", "exit-leak scan"),
    ] {
        let checkout = setup_checkout_with_version(backend);
        let work = &checkout.dir;
        let receipt = work.join("receipt");
        let expected = work.join("expected");
        fs::create_dir_all(&expected).unwrap();
        let png = solid_retail_png([8, 24, 64]);
        for n in 1..=3 {
            fs::write(expected.join(format!("frame_{n}.png")), &png).unwrap();
        }
        let godot = work.join("bin/godot");
        write_executable(
            &godot,
            r#"#!/bin/sh
set -eu
if [ "$1" = "--version" ]; then echo 4.7.1.stable.official.synthetic; exit 0; fi
shot=$(sed -n 's/.*"shot"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "$PSIV_DEBUG_SHOT_SCHEDULE")
cp "$FAKE_SHOT_FIXTURES/frame_1.png" "$shot"
"#,
        );
        let xvfb = setup_fake_xvfb(
            work,
            &work.join("xvfb.pid"),
            &work.join("xvfb-sleep.pid"),
            &work.join("xvfb-orphan.pid"),
            false,
        );
        let helper = work.join("bin/external");
        let pid_file = work.join("helper.pid");
        let third = work.join("unexpected-third");
        write_executable(
            &helper,
            r#"#!/bin/sh
set -eu
case "$1" in
  *pair-first-*.png) echo 'rmse=0.000000' ;;
  *pair-first-run.log) exit 0 ;;
  *pair-second-*)
    echo "$$" > "$TEST_RECEIPT/../helper.pid"
    exec sleep 30 ;;
  *) touch "$TEST_RECEIPT/../unexpected-third"; exit 2 ;;
esac
"#,
        );
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "synthetic_certify_capture_helper", "--nocapture"])
            .env(CAPTURE_HELPER_ENV, work)
            .env("TEST_SOURCE", &checkout.source)
            .env("TEST_RECEIPT", &receipt)
            .env("TEST_GODOT", &godot)
            .env("TEST_XVFB", &xvfb)
            .env("TEST_FIXTURES", &expected)
            .env("TEST_EXPECTED_SHA", sha256(&png))
            .env(backend, &helper)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let pid = wait_for_pid(&mut child, &pid_file);
        send_signal(child.id(), Signal::TERM);
        let output = wait_child_output(child);
        assert_eq!(output.status.code(), Some(143), "{phase}: {output:?}");
        assert_dead_soon(pid, phase);
        assert!(!third.exists(), "started a helper after cancellation");
        let json: Value =
            serde_json::from_slice(&fs::read(receipt.join("certify.json")).unwrap()).unwrap();
        assert_eq!(json["interrupted"], "interrupted by SIGTERM");
        let pairs = json["pairs"].as_array().unwrap();
        assert_eq!(pairs.len(), 3);
        assert_eq!(pairs[0]["pass"], true);
        for pair in &pairs[1..] {
            assert_eq!(pair["pass"], false);
            assert_eq!(pair["error"], format!("interrupted during {phase}"));
        }
    }
}
