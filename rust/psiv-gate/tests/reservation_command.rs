#![cfg(target_os = "linux")]

use psiv_gate::reservation::{Request, Reservation};
use psiv_testkit::scratch_dir;
use std::fs;
use std::process::Command;

#[test]
fn run_configured_command_applies_lock_env_cwd_log_and_refuses_without_creating_log() {
    let dir = scratch_dir("reservation-run-configured");
    let workdir = dir.path().join("work dir");
    fs::create_dir_all(&workdir).unwrap();
    let lock = dir.path().join("heavy.lock");
    let log = dir.path().join("build.log");
    let request = Request {
        class: "build",
        priority: false,
        slots: 1,
    };

    let mut command = Command::new("/bin/sh");
    command
        .current_dir(&workdir)
        .env("PSIV_TEST_CUSTOM", "custom-val")
        .args([
            "-c",
            "printf 'cwd=%s custom=%s class=%s held=%s\\n' \"$PWD\" \"$PSIV_TEST_CUSTOM\" \"$PSIV_HEAVY_LOCK_CLASS\" \"$PSIV_HEAVY_LOCK_HELD\"; printf 'err-line\\n' >&2",
        ]);
    let mut stderr = Vec::new();
    let code =
        Reservation::run_configured_command(&lock, request, &mut command, Some(&log), &mut stderr)
            .expect("run configured command");
    assert_eq!(code, 0, "stderr: {}", String::from_utf8_lossy(&stderr));
    let log_text = fs::read_to_string(&log).unwrap();
    let canonical_workdir = fs::canonicalize(&workdir).unwrap();
    let canonical_lock = fs::canonicalize(&lock).unwrap();
    assert!(
        log_text.contains(&format!("cwd={}", canonical_workdir.display())),
        "log: {log_text}"
    );
    assert!(log_text.contains("custom=custom-val"), "log: {log_text}");
    assert!(log_text.contains("class=build"), "log: {log_text}");
    assert!(
        log_text.contains(&format!("held={}", canonical_lock.display())),
        "log: {log_text}"
    );
    assert!(log_text.contains("err-line"), "log: {log_text}");

    // Refusal (unknown class) must return Err without creating the log file.
    let refused_log = dir.path().join("refused.log");
    let mut noop = Command::new("/bin/true");
    let err = Reservation::run_configured_command(
        &lock,
        Request {
            class: "not-a-class",
            priority: false,
            slots: 1,
        },
        &mut noop,
        Some(&refused_log),
        &mut stderr,
    )
    .expect_err("invalid class must refuse");
    assert!(!err.is_empty());
    assert!(!refused_log.exists(), "refused command must not create log");

    // Missing executable returns 127 and writes error to stderr.
    let mut missing = Command::new(dir.path().join("definitely-missing-bin"));
    let mut missing_err = Vec::new();
    let missing_code =
        Reservation::run_configured_command(&lock, request, &mut missing, None, &mut missing_err)
            .expect("spawn failure returns shell exit code");
    assert_eq!(missing_code, 127);
    assert!(
        String::from_utf8_lossy(&missing_err).contains("definitely-missing-bin"),
        "stderr: {}",
        String::from_utf8_lossy(&missing_err)
    );
}
