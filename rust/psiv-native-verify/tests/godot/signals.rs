#![cfg(target_os = "linux")]
//! Hermetic OS-level signal forwarding, descendant reaping, and run-root
//! cleanup tests for `psiv-native-verify godot run` (`#887`).
//!
//! Reuses the shared `tests/certification/signals/helpers.rs` subreaper orphan
//! helper with zero real Godot, ROM, pack, or Python inputs.

use std::fs;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use psiv_native_verify::godot::VERSION_FILE;
use psiv_native_verify::run_root::RUN_ROOT_RECORD;
use rustix::process::Signal;

use crate::run_root_common::{Checkout, write_file};
use crate::signal_helpers::{
    BIN, assert_dead_soon, orphan_spawn_snippet, send_signal, wait_child_output, wait_for_pid,
    write_executable,
};

const TEST_VERSION: &str = "4.7.1";

fn setup_signal_checkout(label: &str) -> Checkout {
    let checkout = Checkout::new(label);
    write_file(
        &checkout.source.join(VERSION_FILE),
        format!("{TEST_VERSION}\n").as_bytes(),
    );
    write_file(
        &checkout.source.join("rust/Cargo.toml"),
        b"[workspace]\nmembers = []\n",
    );
    checkout
}

fn spawn_godot_run(checkout: &Checkout, fake_godot: &Path, extra_args: &[&str]) -> Child {
    Command::new(BIN)
        .args(["godot", "run", "--root", checkout.source.to_str().unwrap()])
        .args(extra_args)
        .env("PSIV_GODOT", fake_godot)
        .env("HOME", &checkout.home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", checkout.home.join("gitconfig"))
        .env("GIT_CEILING_DIRECTORIES", &checkout.dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn psiv-native-verify godot run")
}

#[test]
fn godot_run_forwards_sigint_sigterm_sighup_reaps_detached_orphan_and_cleans_run_root() {
    for (signal, sig_name, expected_code) in [
        (Signal::INT, "INT", 130),
        (Signal::TERM, "TERM", 143),
        (Signal::HUP, "HUP", 129),
    ] {
        let checkout = setup_signal_checkout(&format!("godot-sig-coop-{sig_name}"));
        let ready_pid = checkout.dir.join("godot.pid");
        let orphan_pid_file = checkout.dir.join("orphan.pid");
        let caught_file = checkout.dir.join("caught.sig");
        let orphan_cmd = orphan_spawn_snippet(&orphan_pid_file, true);

        let fake_godot = checkout.dir.join("bin/fake-godot");
        write_executable(
            &fake_godot,
            &format!(
                "#!/bin/sh\n\
                 if [ \"${{1:-}}\" = '--version' ]; then\n\
                   echo '{TEST_VERSION}.stable.official.synthetic'\n\
                   exit 0\n\
                 fi\n\
                 trap 'printf INT > \"{caught}\"; exit 0' INT\n\
                 trap 'printf TERM > \"{caught}\"; exit 0' TERM\n\
                 trap 'printf HUP > \"{caught}\"; exit 0' HUP\n\
                 {orphan_cmd}\n\
                 printf '%s\\n' \"$$\" > '{ready}.tmp'\n\
                 mv '{ready}.tmp' '{ready}'\n\
                 while :; do sleep 1 & wait \"$!\"; done\n",
                caught = caught_file.display(),
                ready = ready_pid.display(),
            ),
        );

        let run_root = checkout.dir.join(format!("rr-{sig_name}"));
        let mut child = spawn_godot_run(
            &checkout,
            &fake_godot,
            &["--run-root", run_root.to_str().unwrap()],
        );
        let godot_pid = wait_for_pid(&mut child, &ready_pid);
        let orphan_pid = wait_for_pid(&mut child, &orphan_pid_file);
        assert!(run_root.join(RUN_ROOT_RECORD).is_file());

        send_signal(child.id(), signal);
        let output = wait_child_output(child);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(
            output.status.code(),
            Some(expected_code),
            "sig={sig_name} stderr={stderr}"
        );
        assert_eq!(
            fs::read_to_string(&caught_file).expect("child recorded forwarded signal"),
            sig_name
        );
        assert_dead_soon(godot_pid, &format!("{sig_name} fake-godot"));
        assert_dead_soon(orphan_pid, &format!("{sig_name} detached stubborn orphan"));
        assert!(
            !run_root.exists(),
            "{sig_name}: one-shot run root must be removed on interruption"
        );
    }
}

#[test]
fn godot_run_escalates_stubborn_child_latches_first_signal_and_honors_keep() {
    for (keep, label) in [(false, "oneshot"), (true, "keep")] {
        let checkout = setup_signal_checkout(&format!("godot-sig-stubborn-{label}"));
        let ready_pid = checkout.dir.join("godot.pid");
        let grand_pid_file = checkout.dir.join("grand.pid");
        let orphan_pid_file = checkout.dir.join("orphan.pid");
        let orphan_cmd = orphan_spawn_snippet(&orphan_pid_file, true);

        let fake_godot = checkout.dir.join("bin/stubborn-godot");
        write_executable(
            &fake_godot,
            &format!(
                "#!/bin/sh\n\
                 if [ \"${{1:-}}\" = '--version' ]; then\n\
                   echo '{TEST_VERSION}.stable.official.synthetic'\n\
                   exit 0\n\
                 fi\n\
                 trap '' TERM INT HUP\n\
                 ( trap '' TERM INT HUP; sleep 60 ) &\n\
                 printf '%s\\n' \"$!\" > '{grand}.tmp'\n\
                 mv '{grand}.tmp' '{grand}'\n\
                 {orphan_cmd}\n\
                 printf '%s\\n' \"$$\" > '{ready}.tmp'\n\
                 mv '{ready}.tmp' '{ready}'\n\
                 while :; do sleep 1 & wait \"$!\"; done\n",
                grand = grand_pid_file.display(),
                ready = ready_pid.display(),
            ),
        );

        let run_root = checkout.dir.join(format!("rr-{label}"));
        let mut args = vec!["--dir", run_root.to_str().unwrap()];
        if keep {
            args.push("--keep");
        }
        let mut child = spawn_godot_run(&checkout, &fake_godot, &args);
        let godot_pid = wait_for_pid(&mut child, &ready_pid);
        let grand_pid = wait_for_pid(&mut child, &grand_pid_file);
        let orphan_pid = wait_for_pid(&mut child, &orphan_pid_file);

        // Send SIGTERM first, then SIGINT during grace; first signal (143) must win.
        send_signal(child.id(), Signal::TERM);
        std::thread::sleep(Duration::from_millis(150));
        send_signal(child.id(), Signal::INT);

        let output = wait_child_output(child);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(143), "{label} stderr={stderr}");
        assert_dead_soon(godot_pid, &format!("{label} stubborn fake-godot"));
        assert_dead_soon(grand_pid, &format!("{label} stubborn grandchild"));
        assert_dead_soon(orphan_pid, &format!("{label} detached stubborn orphan"));

        if keep {
            assert!(run_root.join(RUN_ROOT_RECORD).is_file());
            assert!(run_root.join("godot/project.godot").is_file());
        } else {
            assert!(!run_root.exists());
        }
    }
}

#[test]
fn godot_run_healthy_exit_reaps_detached_orphan_and_cleans_run_root() {
    let checkout = setup_signal_checkout("godot-sig-healthy");
    let orphan_pid_file = checkout.dir.join("orphan.pid");
    let orphan_cmd = orphan_spawn_snippet(&orphan_pid_file, true);

    let fake_godot = checkout.dir.join("bin/healthy-godot");
    write_executable(
        &fake_godot,
        &format!(
            "#!/bin/sh\n\
             if [ \"${{1:-}}\" = '--version' ]; then\n\
               echo '{TEST_VERSION}.stable.official.synthetic'\n\
               exit 0\n\
             fi\n\
             {orphan_cmd}\n\
             exit 0\n"
        ),
    );

    let run_root = checkout.dir.join("rr-healthy");
    let child = spawn_godot_run(
        &checkout,
        &fake_godot,
        &["--dir", run_root.to_str().unwrap()],
    );
    let output = wait_child_output(child);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    let orphan_pid: u32 = fs::read_to_string(&orphan_pid_file)
        .expect("healthy run spawned detached stubborn orphan")
        .trim()
        .parse()
        .expect("parse orphan pid");
    assert_dead_soon(orphan_pid, "healthy run detached stubborn orphan");
    assert!(!run_root.exists());
}

#[test]
fn term_interrupts_the_version_probe_before_any_run_root_is_created() {
    let checkout = setup_signal_checkout("godot-probe-stop");
    let ready = checkout.dir.join("probing.pid");
    let fake = checkout.dir.join("bin/probe");
    write_executable(
        &fake,
        &format!(
            "#!/bin/sh\n[ \"$1\" = --version ] || exit 3\nprintf '%s\\n' \"$$\" > '{}'\nexec sleep 7\n",
            ready.display()
        ),
    );
    let mut child = spawn_godot_run(
        &checkout,
        &fake,
        &["--dir", checkout.dir.join("never").to_str().unwrap()],
    );
    let pid = wait_for_pid(&mut child, &ready);
    let started = std::time::Instant::now();
    send_signal(child.id(), Signal::TERM);
    let result = wait_child_output(child);
    assert_eq!(result.status.code(), Some(143), "{result:?}");
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "version probe outlived the lock's forwarding grace"
    );
    assert_dead_soon(pid, "editor version probe");
    assert!(!checkout.dir.join("never").exists());
}
