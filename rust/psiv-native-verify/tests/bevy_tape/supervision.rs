//! Verify timeout, cancellation and admission at the real worker boundary.

use super::signal_helpers::{
    assert_dead_soon, is_lock_held, send_signal, wait_child_output, wait_child_output_for,
};
use super::{BevyTapeFixture, HostBehavior, assert_lock_released, read_receipt, write_executable};
use rustix::process::Signal;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

#[expect(dead_code, reason = "shared failure cleanup for signal tests")]
#[path = "../support/replay/process.rs"]
mod process;
#[expect(dead_code, reason = "shared event-based replay readiness")]
#[path = "../support/replay/readiness.rs"]
mod readiness;
use process::{ChildCleanupGuard, PidFilesCleanupGuard, full_pipe};
use readiness::{ReadyFifo, wait_for_file_ready};

const READY: Duration = Duration::from_secs(30);

fn command(fixture: &BevyTapeFixture, out: &Path, host: &Path) -> Command {
    let mut command = fixture.base_command();
    command
        .arg("--bevy-host")
        .arg(host)
        .arg("--pack")
        .arg(&fixture.pack)
        .arg("--tape")
        .arg(&fixture.tape)
        .arg("--out")
        .arg(out)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

#[test]
fn timeout_and_termination_kill_the_host_before_unlocking() {
    for cancel in [false, true] {
        let fx = BevyTapeFixture::new("bevy-replay-supervision");
        let out = fx.checkout.dir.join("run");
        let host = fx.checkout.dir.join("hold");
        let ready = ReadyFifo::create(fx.checkout.dir.join("ready"));
        let pidfile = fx.checkout.dir.join("pid");
        write_executable(
            &host,
            r#"#!/bin/sh
set -eu
trap '' INT TERM HUP
printf '%s\n' "$$" > "$PID_FILE"
printf '%s\n' "$$" > "$READY_FIFO"
exec sleep 120
"#,
        );
        let mut cleanup = PidFilesCleanupGuard::new(vec![pidfile.clone()]);
        let mut child = ChildCleanupGuard::new(
            command(&fx, &out, &host)
                .env("READY_FIFO", ready.path())
                .env("PID_FILE", &pidfile)
                .args(["--timeout", if cancel { "60" } else { "1" }])
                .spawn()
                .unwrap(),
        );
        let pid = ready
            .wait_line_or_child_exit(child.child_mut(), READY)
            .expect("host ran")
            .trim()
            .parse()
            .unwrap();
        assert!(is_lock_held(&fx.lock_file));
        if cancel {
            send_signal(child.child_mut().id(), Signal::TERM);
        }
        let output = wait_child_output(child.take());
        let receipt = read_receipt(&out);
        assert_eq!(
            output.status.code(),
            Some(if cancel { 143 } else { 1 }),
            "{output:?}"
        );
        assert_eq!(receipt["pass"], false);
        assert_eq!(receipt["timed_out"], !cancel);
        if cancel {
            assert_eq!(receipt["identity_after"], serde_json::Value::Null);
            assert!(receipt["interrupted"].as_str().unwrap().contains("SIGTERM"));
        } else {
            assert!(receipt["identity_after"].is_object(), "{receipt}");
            assert_eq!(receipt["host_exit"], 124);
        }
        assert_dead_soon(pid, "CPU replay host");
        cleanup.disarm();
        assert_lock_released(&fx.lock_file);
    }
}

#[test]
fn term_while_stdout_is_full_withdraws_the_passing_receipt() {
    let fx = BevyTapeFixture::new("bevy-replay-blocked-output");
    let (host, started) = fx.write_host("ok", &HostBehavior::default());
    let out = fx.checkout.dir.join("run");
    let (reader, writer) = full_pipe();
    let mut child = ChildCleanupGuard::new(
        command(&fx, &out, &host)
            .stdout(Stdio::from(writer))
            .spawn()
            .unwrap(),
    );
    assert!(wait_for_file_ready(&started, READY));
    assert!(wait_for_file_ready(&out.join("receipt.json"), READY));
    assert_eq!(read_receipt(&out)["pass"], true);
    send_signal(child.child_mut().id(), Signal::TERM);
    let output = wait_child_output(child.take());
    drop(reader);
    assert_eq!(output.status.code(), Some(143), "{output:?}");
    assert_eq!(read_receipt(&out)["pass"], false);
    assert_lock_released(&fx.lock_file);
}

#[test]
fn a_noop_external_gate_cannot_certify_replay() {
    let fx = BevyTapeFixture::new("bevy-replay-skip");
    let (host, record) = fx.write_host("skipped", &HostBehavior::default());
    let out = fx.checkout.dir.join("run");
    let noop = fx.checkout.dir.join("skip");
    write_executable(&noop, "#!/bin/sh\nexit 0\n");
    let output = command(&fx, &out, &host)
        .arg("--gate-bin")
        .arg(noop)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(!record.exists() && !out.exists());
}

#[test]
fn a_fifo_in_place_of_the_final_report_is_rejected_without_waiting_for_a_writer() {
    let fx = BevyTapeFixture::new("bevy-replay-fifo");
    let out = fx.checkout.dir.join("run");
    let host = fx.checkout.dir.join("fake");
    write_executable(&host, "#!/bin/sh\nexec mkfifo \"$4/native.json\"\n");
    let result = wait_child_output_for(command(&fx, &out, &host).spawn().unwrap(), READY);
    assert_eq!(result.status.code(), Some(1), "{result:?}");
    assert_eq!(read_receipt(&out)["pass"], false);
    use std::os::unix::fs::FileTypeExt;
    assert!(
        out.join("native/native.json")
            .symlink_metadata()
            .unwrap()
            .file_type()
            .is_fifo()
    );
    assert_lock_released(&fx.lock_file);
}
