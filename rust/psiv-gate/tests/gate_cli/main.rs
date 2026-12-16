//! End-to-end integration tests for `psiv-gate gate [--fast] [--wait] [--list]`.
//!
//! Uses throwaway scratch repos, stand-in toolchain/lane executables, and real
//! kernel `flock(2)` / process supervision — never real Cargo/Python gate runs
//! or private local inputs.
#![cfg(target_os = "linux")]
#![forbid(unsafe_code)]

#[path = "../gate_support/mod.rs"]
mod gate_support;

use gate_support::{
    EXE, TIMEOUT, assert_locked, assert_unlocked, gate_cmd, git_cmd, helper as support_helper,
    init_git_repo, path_with_bin, read_until_line, script, scrub_gate_env,
    spawn_holder as support_spawn_holder, stop_holder,
};
use psiv_testkit::{TempDir, scratch_dir};
use serde_json::{Value, json};
use std::fs;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const HELPER: &str = "PSIV_GATE_CLI_TEST_CHILD";

fn helper() -> Command {
    support_helper(HELPER)
}

fn fixture_with_bin() -> (TempDir, PathBuf) {
    gate_support::fixture_with_bin("gate-cli")
}

fn spawn_holder(path: &Path, mode: &str) -> Child {
    support_spawn_holder(HELPER, path, mode)
}

#[test]
fn child() {
    gate_support::run_child_mode(HELPER);
}

#[test]
fn list_and_help_and_bad_args_have_no_side_effects() {
    let dir = scratch_dir("gate-cli-list");
    let inventory: Value = serde_json::from_str(include_str!("../../commands.json")).unwrap();
    let expected = |tier: &str| {
        inventory[tier]
            .as_array()
            .unwrap()
            .iter()
            .map(|k| inventory["commands"][k.as_str().unwrap()].as_str().unwrap())
            .collect::<Vec<_>>()
    };

    // Works with empty PATH (no python3, cargo, or git) and creates nothing.
    for (args, tier) in [(vec!["--list"], "full"), (vec!["--fast", "--list"], "fast")] {
        let out = Command::new(EXE)
            .current_dir(&dir)
            .arg("gate")
            .args(&args)
            .env("PATH", "")
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(0), "{out:?}");
        let stdout = String::from_utf8_lossy(&out.stdout);
        let lines: Vec<_> = stdout.lines().collect();
        assert_eq!(lines, expected(tier));
        assert!(!dir.join("build").exists());
    }

    let help = Command::new(EXE)
        .current_dir(&dir)
        .args(["gate", "--help"])
        .output()
        .unwrap();
    assert_eq!(help.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&help.stdout).contains("psiv-gate gate"));

    let bad = Command::new(EXE)
        .current_dir(&dir)
        .args(["gate", "--bogus"])
        .output()
        .unwrap();
    assert_eq!(bad.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&bad.stderr).contains("unknown argument --bogus"));
    assert!(!dir.join("build").exists());
}

#[test]
fn missing_toolchain_exits_126_without_running_or_locking() {
    let (dir, bin) = fixture_with_bin();
    let out = Command::new(EXE)
        .current_dir(&dir)
        .args(["gate", "--wait"])
        .env("PATH", "")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(126), "{out:?}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    for needle in [
        "nothing was run",
        "no python3, cargo, rustfmt, clippy",
        "nix develop",
        "Current environment",
    ] {
        assert!(stderr.contains(needle), "{stderr}");
    }
    assert!(!dir.join("build").exists());

    // Partial missing (clippy fails) and verifies preflight sees gate_environment.
    script(
        &bin,
        "cargo",
        r#"
test -n "$CARGO_BUILD_JOBS" || exit 91
test -z "${PSIV_GATE_RECEIPT+x}" || exit 92
test -z "${PROJ_WAIT_DIR+x}" || exit 93
if test "$1" = clippy; then exit 1; fi
exit 0
"#,
    );
    let partial = gate_cmd(&dir, &bin, &["--fast"])
        .env("PSIV_GATE_RECEIPT", "out-never")
        .env("PROJ_WAIT_DIR", dir.join("waits"))
        .output()
        .unwrap();
    assert_eq!(partial.status.code(), Some(126), "{partial:?}");
    let partial_err = String::from_utf8_lossy(&partial.stderr);
    assert!(
        partial_err.contains("no clippy ") && !partial_err.contains("no cargo"),
        "{partial_err}"
    );
    assert!(!dir.join("out-never").exists());
    assert!(!dir.join("build").exists());
}

#[test]
fn full_and_fast_runs_hold_both_locks_export_env_and_write_receipts() {
    let (dir, bin) = fixture_with_bin();
    let head = init_git_repo(&dir);
    let short = git_cmd(&dir, &["rev-parse", "--short", "HEAD"]);

    // Verify both locks are actively held during lane execution by probing inside `cargo`.
    script(
        &bin,
        "cargo",
        r#"
subcmd="$1"
if test "$subcmd" = --version || test "$2" = --version; then exit 0; fi
test -z "${PROJ_WAIT_DIR+x}" || exit 99
test -z "${PSIV_GATE_RECEIPT+x}" || exit 98
echo "$subcmd" >> order
echo "jobs=$CARGO_BUILD_JOBS threads=$RUST_TEST_THREADS class=$PSIV_HEAVY_LOCK_CLASS slots=$PSIV_HEAVY_LOCK_SLOTS held=$PSIV_HEAVY_LOCK_HELD bin=$PSIV_GATE_BINARY"
for f in /proc/$$/fd/*; do
    for private in "$PSIV_HEAVY_LOCK_HELD" build/gate/.lock foreign.fd; do
        if test -e "$private" && test "$f" -ef "$private"; then echo "leaked $private"; exit 96; fi
    done
done
if test "$subcmd" = test; then
    touch in-lane
    for i in $(seq 1 500); do test -f release-lane && break; sleep .01; done
    echo "test result: ok. 2 passed; 0 failed; 1 ignored;" >&2
fi
if test "$subcmd" = "$FAIL"; then echo "failed on purpose" >&2; exit 4; fi
exit 0
"#,
    );

    // Launch through a self-spawned helper so `foreign.fd` is inherited cleanly
    // without clearing FD_CLOEXEC in the parallel test runner.
    let mut cmd = helper();
    cmd.current_dir(&dir)
        .env(HELPER, "inherit-fd-exec")
        .env("PATH", path_with_bin(&bin))
        .env("CARGO_BUILD_JOBS", "1")
        .env("PROJ_WAIT_DIR", dir.join("waits"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    scrub_gate_env(&mut cmd);
    cmd.env("PROJ_WAIT_DIR", dir.join("waits"));
    let mut child = cmd.spawn().unwrap();

    let deadline = Instant::now() + TIMEOUT;
    while !dir.join("in-lane").exists() {
        assert!(Instant::now() < deadline, "lane never started");
        assert!(child.try_wait().unwrap().is_none(), "gate exited early");
        thread::sleep(Duration::from_millis(10));
    }
    assert_locked(&dir.join("build/gate/.lock"));
    assert_locked(&dir.join("build/continuation-heavy.lock"));
    fs::write(dir.join("release-lane"), "").unwrap();

    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_unlocked(&dir.join("build/gate/.lock"));
    assert_unlocked(&dir.join("build/continuation-heavy.lock"));

    // Find default full receipt directory matching YYYYmmddTHHMMSSZ-<short>.
    let mut entries: Vec<_> = fs::read_dir(dir.join("build/gate"))
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().unwrap().is_dir())
        .collect();
    assert_eq!(entries.len(), 1, "{entries:?}");
    let name = entries.pop().unwrap().file_name().into_string().unwrap();
    assert!(
        name.ends_with(&format!("-{short}")) && name.len() == 16 + 1 + short.len(),
        "unexpected default receipt dir name {name}"
    );
    let receipt: Value = serde_json::from_str(
        &fs::read_to_string(dir.join("build/gate").join(&name).join("receipt.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(receipt["candidate_sha"], head);
    assert_eq!(receipt["short_sha"], short);
    assert_eq!(receipt["dirty"], false);
    assert_eq!(receipt["dirty_paths"], json!([]));
    assert!(receipt.get("git_error").is_none());
    assert_eq!(receipt["tier"], "full");
    assert_eq!(receipt["heavy_lock_class"], "exclusive");
    assert_eq!(receipt["exit_code"], 0);
    assert_eq!(receipt["receipt_dir"], format!("build/gate/{name}"));
    let log =
        fs::read_to_string(dir.join("build/gate").join(&name).join("04-cargo-test.log")).unwrap();
    let jobs = receipt["cpu_count"].as_u64().unwrap().clamp(1, 8);
    assert_eq!(receipt["cargo_build_jobs"], jobs);
    assert_eq!(receipt["rust_test_threads"], jobs);
    assert!(
        log.contains(&format!("jobs={jobs} threads={jobs} ")),
        "{log}"
    );
    let expected_bin = fs::canonicalize(EXE).unwrap();
    let expected_held = fs::canonicalize(dir.join("build/continuation-heavy.lock")).unwrap();
    let expected_slots = psiv_gate::admission::DEFAULT_GODOT_SLOTS;
    assert!(
        log.contains(&format!(
            "class=exclusive slots={expected_slots} held={} bin={}",
            expected_held.display(),
            expected_bin.display()
        )),
        "{log}"
    );

    // Fast run with relative PSIV_GATE_RECEIPT and failing command still exits 1 with receipt.
    fs::write(dir.join("release-lane"), "").unwrap();
    let failed = gate_cmd(&dir, &bin, &["--fast"])
        .env("PSIV_GATE_RECEIPT", "build/mine")
        .env("FAIL", "fmt")
        .output()
        .unwrap();
    assert_eq!(failed.status.code(), Some(1), "{failed:?}");
    let r: Value =
        serde_json::from_str(&fs::read_to_string(dir.join("build/mine/receipt.json")).unwrap())
            .unwrap();
    assert_eq!(r["tier"], "fast");
    assert_eq!(r["exit_code"], 1);
    assert_eq!(r["receipt_dir"], "build/mine");
    assert_unlocked(&dir.join("build/gate/.lock"));
    assert_unlocked(&dir.join("build/continuation-heavy.lock"));

    // Absolute PSIV_GATE_RECEIPT outside root.
    let external = scratch_dir("gate-cli-abs-receipt");
    let abs_out = external.join("run-receipt");
    let abs = gate_cmd(&dir, &bin, &["--fast"])
        .env("PSIV_GATE_RECEIPT", &abs_out)
        .output()
        .unwrap();
    assert_eq!(abs.status.code(), Some(0), "{abs:?}");
    let r: Value =
        serde_json::from_str(&fs::read_to_string(abs_out.join("receipt.json")).unwrap()).unwrap();
    assert_eq!(r["receipt_dir"], abs_out.to_str().unwrap());
}

#[test]
fn readiness_vs_post_admission_git_uses_post_wait_commit_and_dirty_state() {
    use std::io::BufRead;
    let (dir, bin) = fixture_with_bin();
    let sha1 = init_git_repo(&dir);
    let gate_lock = dir.join("build/gate/.lock");
    let holder = spawn_holder(&gate_lock, "hold-ex");

    let mut child = gate_cmd(&dir, &bin, &["--fast", "--wait"]).spawn().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    let deadline = Instant::now() + TIMEOUT;
    loop {
        assert!(Instant::now() < deadline, "never saw gate wait notice");
        line.clear();
        let n = reader.read_line(&mut line).unwrap();
        assert_ne!(n, 0, "gate exited before wait notice");
        if line.contains("gate: waiting for ") {
            break;
        }
    }

    // Mutate the repository AFTER readiness/preflight while waiting on admission.
    fs::write(dir.join("README.md"), "# second commit\n").unwrap();
    git_cmd(&dir, &["add", "README.md"]);
    git_cmd(&dir, &["commit", "-q", "-m", "second"]);
    let sha2 = git_cmd(&dir, &["rev-parse", "HEAD"]);
    let short2 = git_cmd(&dir, &["rev-parse", "--short", "HEAD"]);
    assert_ne!(sha1, sha2);
    fs::write(dir.join("after-wait.txt"), "dirty\n").unwrap();

    stop_holder(holder);
    let mut rest = String::new();
    std::io::Read::read_to_string(&mut reader, &mut rest).unwrap();
    let status = child.wait().unwrap();
    assert_eq!(status.code(), Some(0), "{rest}");

    let mut dirs: Vec<_> = fs::read_dir(dir.join("build/gate"))
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().unwrap().is_dir())
        .collect();
    assert_eq!(dirs.len(), 1);
    let name = dirs.pop().unwrap().file_name().into_string().unwrap();
    assert!(
        name.ends_with(&format!("-{short2}-fast")),
        "expected post-admission short SHA {short2} in {name}"
    );
    let receipt: Value = serde_json::from_str(
        &fs::read_to_string(dir.join("build/gate").join(&name).join("receipt.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(receipt["candidate_sha"], sha2);
    assert_eq!(receipt["short_sha"], short2);
    assert_eq!(receipt["dirty"], true);
    assert_eq!(receipt["dirty_paths"], json!(["?? after-wait.txt"]));
}

mod admission;
mod ancestors;

#[test]
fn linked_checkout_refuses_or_waits_for_the_main_gate_before_running() {
    use std::io::BufRead;
    use std::sync::mpsc;

    let (main, bin) = fixture_with_bin();
    init_git_repo(&main);
    let linked = scratch_dir("linked-gate");
    let checkout = linked.join("checkout");
    git_cmd(
        &main,
        &[
            "worktree",
            "add",
            "--detach",
            checkout.to_str().unwrap(),
            "HEAD",
        ],
    );
    let gate = main.join("build/gate/.lock");
    let receipt = checkout.join("out");
    let marker = checkout.join("order");
    let holder = spawn_holder(&gate, "hold-ex");
    let run = |args: &[&str]| {
        let mut cmd = gate_cmd(&checkout, &bin, args);
        cmd.env("PSIV_GATE_RECEIPT", &receipt);
        cmd
    };

    let refused = run(&["--fast"]).output().unwrap();
    assert_eq!(refused.status.code(), Some(2), "{refused:?}");
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains(gate.to_str().unwrap()),
        "{refused:?}"
    );
    assert!(!marker.exists() && !receipt.exists());

    let mut child = run(&["--fast", "--wait"]).spawn().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let (sender, receiver) = mpsc::channel();
    let reader = thread::spawn(move || {
        let mut line = String::new();
        stdout.read_line(&mut line).unwrap();
        let _ = sender.send(line);
        std::io::copy(&mut stdout, &mut std::io::sink()).unwrap();
    });
    let line = receiver
        .recv_timeout(TIMEOUT)
        .expect("gate wait notification");
    assert!(
        line.contains(&format!("gate: waiting for {}", gate.display())),
        "{line:?}"
    );
    assert!(child.try_wait().unwrap().is_none());
    assert!(!marker.exists() && !receipt.exists());
    stop_holder(holder);
    let result = child.wait_with_output().unwrap();
    reader.join().unwrap();
    assert!(result.status.success(), "{result:?}");
    assert!(marker.is_file());
    assert!(receipt.join("receipt.json").is_file());
    assert!(!checkout.join("build/gate/.lock").exists());
    assert_unlocked(&gate);
}
