//! Exercise the real `psiv-gate gate` executor in throwaway roots. No real
//! Cargo, Python, Nix, or game inputs are used by its lanes.
#![cfg(target_os = "linux")]
#![forbid(unsafe_code)]

mod gate_support;

use gate_support::{
    ESCAPES, EXE, TIMEOUT, assert_locked, assert_unlocked, fixture_with_bin, gate_cmd, git_cmd,
    helper, init_git_repo, path_with_bin, published_pid, script, scrub_gate_env,
};
use nix::fcntl::{FcntlArg, fcntl};
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use psiv_testkit::scratch_dir;
use serde_json::{Value, json};
use std::fs;
use std::os::fd::AsRawFd;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const HELPER: &str = "PSIV_GATE_TEST_CHILD";
const RECEIPT: &str = "out/receipt.json";

#[test]
fn child() {
    gate_support::run_child_mode(HELPER);
}

fn gate_with_inherited_fd(root: &Path, bin: &Path, args: &[&str]) -> Command {
    let mut cmd = helper(HELPER);
    cmd.current_dir(root)
        .env(HELPER, "inherit-fd-exec")
        .env("LOCK_FOREIGN", "1")
        .env("GATE_ARGS", args.join(" "))
        .env("PATH", path_with_bin(bin))
        .env("TEST_EXE", std::env::current_exe().unwrap())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    scrub_gate_env(&mut cmd);
    cmd
}

fn receipt(dir: &Path, output: &Output, code: i32) -> Value {
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    let body = fs::read_to_string(dir.join(RECEIPT)).unwrap();
    assert!(body.ends_with('\n'));
    let r: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(r["exit_code"], code);
    let lines = String::from_utf8_lossy(&output.stdout);
    assert_eq!(lines.lines().last().unwrap(), r["summary"]);
    assert_eq!(r["receipt_dir"], "out");
    r
}

#[test]
fn complete_receipt_has_every_log_count_and_measurement_in_gate_order_even_on_failure() {
    for fail in ["test", ""] {
        let (dir, bin) = fixture_with_bin("gate");
        let head = init_git_repo(&dir);
        let short = git_cmd(&dir, &["rev-parse", "--short", "HEAD"]);
        fs::write(dir.join("scratch"), "dirty\n").unwrap();

        let output = gate_with_inherited_fd(&dir, &bin, &[])
            .env("PSIV_GATE_RECEIPT", "out")
            .env("PROJ_WAIT_DIR", dir.join("waits"))
            .env("CARGO_BUILD_JOBS", "1")
            .env("RUST_TEST_THREADS", "2")
            .env("FAIL", fail)
            .output()
            .unwrap();
        let r = receipt(&dir, &output, i32::from(!fail.is_empty()));
        assert_eq!(r["candidate_sha"], head);
        assert_eq!(r["short_sha"], short);
        assert_eq!(r["dirty"], true);
        assert_eq!(r["dirty_paths"], json!(["?? scratch"]));
        assert!(r.get("git_error").is_none());
        assert_eq!(r["tier"], "full");
        assert_eq!(r["lanes"], json!([[3, 4], [0, 1], [2, 5]]));
        let cpu_count = r["cpu_count"].as_u64().unwrap();
        assert!(cpu_count >= 1);
        let expected_jobs = cpu_count.clamp(1, 8);
        assert_eq!(r["cargo_build_jobs"], expected_jobs);
        assert_eq!(r["rust_test_threads"], expected_jobs);
        assert_eq!(r["heavy_lock_class"], "exclusive");
        let records = r["commands"].as_array().unwrap();
        assert_eq!(records.len(), 6);
        let logs = [
            "out/01-cargo-run.log",
            "out/02-python3-tools-py_suite.py.log",
            "out/03-cargo-fmt.log",
            "out/04-cargo-test.log",
            "out/05-cargo-clippy.log",
            "out/06-python3-tools-certify.py.log",
        ];
        let inventory: Value = serde_json::from_str(include_str!("../commands.json")).unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains("gate: 6 commands in 3 lane(s) -> out"));
        let expected_env_line =
            format!("jobs={expected_jobs} threads={expected_jobs} class=exclusive");
        for (i, record) in records.iter().enumerate() {
            let n = i + 1;
            let name = inventory["full"][i].as_str().unwrap();
            assert_eq!(record["command"], inventory["commands"][name]);
            assert_eq!(record["lane"], [1, 1, 2, 0, 0, 2][i]);
            assert_eq!(record["log"], logs[i]);
            assert_eq!(record["lock_class"], "exclusive");
            assert!(record["duration_s"].as_f64().unwrap() >= 0.);
            let start = record["start_utc"].as_str().unwrap();
            assert_eq!(start.len(), 20);
            assert!(start.ends_with('Z') && start <= record["end_utc"].as_str().unwrap());
            if psiv_gate::procfs::cpu_mhz(Path::new("/proc/cpuinfo")).is_some() {
                let mhz = &record["cpu_mhz"];
                assert!(mhz["samples"].as_u64().unwrap() >= 1);
                assert!(mhz["min"].as_i64().unwrap() <= mhz["max"].as_i64().unwrap());
            }
            let log = fs::read_to_string(dir.join(record["log"].as_str().unwrap())).unwrap();
            if logs[i].contains("-cargo-") {
                assert!(log.contains(&expected_env_line), "{log}");
            }
            let status = if name == fail { 4 } else { 0 };
            assert_eq!(record["exit_code"], status);
            if status != 0 {
                assert!(log.contains("failed on purpose"));
            }
            assert!(stdout.contains(&format!("[{n}/6] exit {status} in ")));
        }
        assert_eq!(
            records[1]["counts"],
            json!({"tests_run":2,"failures":0,"errors":0,"skipped":1,"status":"OK"})
        );
        assert_eq!(
            records[3]["counts"],
            json!({"passed":2,"failed":0,"ignored":1,"suites":1})
        );
        let summary = r["summary"].as_str().unwrap();
        assert!(summary.contains("Ran 2 tests, failures=0, errors=0, skipped=1"));
        assert!(summary.contains("passed=2, failed=0, ignored=1 over 1 suites"));
        if fail.is_empty() {
            assert!(summary.starts_with("gate OK: 6/6"));
        } else {
            assert!(summary.starts_with("gate FAILED: 1/6"));
            assert!(summary.contains("(04-cargo-test exit=4)"));
        }
        let order = fs::read_to_string(dir.join("order")).unwrap();
        for (a, b) in [("test", "clippy"), ("run", "suite"), ("fmt", "certify")] {
            assert!(order.find(a).unwrap() < order.find(b).unwrap());
        }
        assert_unlocked(&dir.join("build/gate/.lock"));
        assert_unlocked(&dir.join("build/continuation-heavy.lock"));
    }
}

#[test]
fn fast_runs_in_one_lane_even_after_failure_and_handles_missing_git_and_dangling_inputs() {
    let (dir, bin) = fixture_with_bin("gate-fast");
    fs::write(dir.join("Phantasy Star IV (USA).md"), "").unwrap();
    fs::create_dir(dir.join("reference")).unwrap();
    symlink("..", dir.join("reference/ps4disasm")).unwrap();
    symlink("absent", dir.join("runtime-pack")).unwrap();
    let ceiling = dir.path().parent().unwrap();

    let result = gate_cmd(&dir, &bin, &["--fast"])
        .env("PSIV_GATE_RECEIPT", "out")
        .env("GIT_CEILING_DIRECTORIES", ceiling)
        .env("FAIL", "fmt")
        .output()
        .unwrap();
    let r = receipt(&dir, &result, 1);
    assert_eq!(r["tier"], "fast");
    assert_eq!(r["short_sha"], "nogit");
    assert!(
        r["git_error"]
            .as_str()
            .is_some_and(|reason| !reason.is_empty())
    );
    assert!(r["candidate_sha"].is_null() && r["dirty"].is_null());
    assert_eq!(r["dirty_paths"], json!([]));
    assert_eq!(r["lanes"], json!([[0, 1, 2, 3, 4]]));
    assert_eq!(
        fs::read_to_string(dir.join("order")).unwrap(),
        "run\nfmt\nclippy\nsuite\ntest\n"
    );
    assert_eq!(r["missing_inputs"], json!(["runtime-pack"]));
    let summary = r["summary"].as_str().unwrap();
    assert!(summary.starts_with("fast tier FAILED: 1/5"));
    assert!(summary.contains("; partial: runtime-pack missing;"));

    fs::create_dir(dir.join("absent")).unwrap();
    let ok = gate_cmd(&dir, &bin, &["--fast"])
        .env("PSIV_GATE_RECEIPT", "out")
        .env("GIT_CEILING_DIRECTORIES", ceiling)
        .output()
        .unwrap();
    let r = receipt(&dir, &ok, 0);
    assert_eq!(r["missing_inputs"], json!([]));
    let summary = r["summary"].as_str().unwrap();
    assert!(!summary.contains("partial") && summary.starts_with("fast tier OK: 5/5"));
    assert_unlocked(&dir.join("build/gate/.lock"));
    assert_unlocked(&dir.join("build/continuation-heavy.lock"));
}

#[test]
fn rendezvous_meets_across_lanes_but_times_out_in_one_lane() {
    let (dir, bin) = fixture_with_bin("gate-rendezvous");
    init_git_repo(&dir);
    script(
        &bin,
        "cargo",
        r#"
if test "$1" = --version || test "$2" = --version; then exit 0; fi
case "$1" in
    run) other=test;;
    test) other=run;;
    *) exit 0;;
esac
touch "$1"
for i in $(seq 1 100); do
    if test -f "$other"; then sleep .5; exit 0; fi
    sleep .02
done
exit 3
"#,
    );
    let full = gate_cmd(&dir, &bin, &[])
        .env("PSIV_GATE_RECEIPT", "out")
        .output()
        .unwrap();
    let r = receipt(&dir, &full, 0);
    let sum: f64 = r["commands"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["duration_s"].as_f64().unwrap())
        .sum();
    assert!(r["duration_s"].as_f64().unwrap() < sum);
    for marker in ["run", "test"] {
        fs::remove_file(dir.join(marker)).unwrap();
    }
    let fast = gate_cmd(&dir, &bin, &["--fast"])
        .env("PSIV_GATE_RECEIPT", "out")
        .output()
        .unwrap();
    let r = receipt(&dir, &fast, 1);
    assert_eq!(r["commands"][0]["exit_code"], 3);
}

#[test]
fn a_signalled_command_is_a_negative_code_and_not_a_driver_error() {
    let (dir, bin) = fixture_with_bin("gate-signalled");
    init_git_repo(&dir);
    script(
        &bin,
        "cargo",
        r#"
if test "$1" = --version || test "$2" = --version; then exit 0; fi
if test "$1" = fmt; then kill -TERM $$; fi
"#,
    );
    let out = gate_cmd(&dir, &bin, &["--fast"])
        .env("PSIV_GATE_RECEIPT", "out")
        .output()
        .unwrap();
    let r = receipt(&dir, &out, 1);
    assert_eq!(r["commands"][1]["exit_code"], -15);
    assert_eq!(r["commands"][4]["exit_code"], 0);
}

#[test]
fn run_admitted_subcommand_is_removed() {
    let dir = scratch_dir("gate-no-run-admitted");
    for args in [vec!["run-admitted"], vec!["run-admitted", "3"]] {
        let output = Command::new(EXE)
            .current_dir(&dir)
            .args(&args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("unknown subcommand run-admitted"),
            "{output:?}"
        );
        assert!(!dir.join("out").exists());
        assert!(!dir.join("build").exists());
    }
    let help = Command::new(EXE)
        .current_dir(&dir)
        .arg("--help")
        .output()
        .unwrap();
    assert_eq!(help.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&help.stdout);
    assert!(stdout.contains("gate") && stdout.contains("lock") && stdout.contains("tree-rss"));
    assert!(!stdout.contains("run-admitted"), "{stdout}");
}

#[test]
fn caller_file_descriptors_stay_private_and_target_paths_are_one_argument() {
    let (dir, bin) = fixture_with_bin("gate-fds");
    init_git_repo(&dir);
    let output = gate_with_inherited_fd(&dir, &bin, &["--fast"])
        .env("PSIV_GATE_RECEIPT", "out")
        .env("PSIV_HEAVY_LOCK", "outside reservation.lock")
        .env("CARGO_TARGET_DIR", dir.join("target (cache)"))
        .output()
        .unwrap();
    receipt(&dir, &output, 0);
    assert_unlocked(&dir.join("build/gate/.lock"));
    assert_unlocked(&dir.join("outside reservation.lock"));
}

#[test]
fn pid_readiness_requires_a_positive_complete_record() {
    let root = scratch_dir("gate-pid");
    let file = root.join("pid");
    assert_eq!(published_pid(&file), None);
    for value in ["", "23", "\n", "0\n", "-1\n", "not-a-pid\n", "12\n34\n"] {
        fs::write(&file, value).unwrap();
        assert_eq!(published_pid(&file), None);
    }
    fs::write(&file, "23\n").unwrap();
    assert_eq!(published_pid(&file), Some(23));
}

fn escaping_gate(root: &Path, bin: &Path, stubborn: bool) -> (Child, Vec<i32>) {
    script(
        bin,
        "cargo",
        r#"
if test "$1" = --version || test "$2" = --version; then exit 0; fi
case "$1" in
test)
    for way in grouped timed session orphaner zombie $STUBBORN; do
        PSIV_GATE_TEST_CHILD="$way" "$TEST_EXE" --exact child --nocapture &
    done
    wait;;
run)
    for i in $(seq 1 1500); do test -f release && exit 0; sleep .02; done; exit 3;;
clippy)
    touch after;;
esac
"#,
    );
    let mut child = gate_cmd(root, bin, &[])
        .env("PSIV_GATE_RECEIPT", "out")
        .env("STUBBORN", if stubborn { "stubborn" } else { "" })
        .spawn()
        .unwrap();
    let mut names = ESCAPES.to_vec();
    if stubborn {
        names.push("stubborn");
    }
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let pids: Option<Vec<_>> = names
            .iter()
            .map(|name| published_pid(&root.join(format!("{name}.pid"))))
            .collect();
        if let Some(pids) = pids {
            return (child, pids);
        }
        assert!(
            child.try_wait().unwrap().is_none(),
            "gate died during startup"
        );
        if Instant::now() > deadline {
            let _ = kill(Pid::from_raw(child.id() as i32), Signal::SIGTERM);
            panic!("descendants never started: {:?}", child.wait_with_output());
        }
        thread::sleep(Duration::from_millis(20));
    }
}

fn assert_stopped(dir: &Path, mut child: Child, pids: Vec<i32>, code: i32) -> Output {
    let deadline = Instant::now() + TIMEOUT;
    while child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "gate did not finish cleanup");
        thread::sleep(Duration::from_millis(20));
    }
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    for pid in pids {
        assert_eq!(
            kill(Pid::from_raw(pid), None),
            Err(nix::errno::Errno::ESRCH),
            "descendant {pid} outlived gate"
        );
    }
    for file in ["after", "woke", RECEIPT] {
        assert!(!dir.join(file).exists(), "{file}");
    }
    assert_unlocked(&dir.join("build/gate/.lock"));
    assert_unlocked(&dir.join("build/continuation-heavy.lock"));
    output
}

#[test]
fn every_stop_signal_reaps_orphans_other_groups_sessions_and_zombies() {
    for signal in [Signal::SIGTERM, Signal::SIGINT, Signal::SIGHUP] {
        let (dir, bin) = fixture_with_bin("gate-stop");
        init_git_repo(&dir);
        let (child, pids) = escaping_gate(&dir, &bin, false);
        kill(Pid::from_raw(child.id() as i32), signal).unwrap();
        let output = assert_stopped(&dir, child, pids, 128 + signal as i32);
        assert!(String::from_utf8_lossy(&output.stderr).contains(&format!(
            "stopped by signal {signal_number}",
            signal_number = signal as i32
        )));
    }
}

#[test]
fn repeated_signals_keep_locks_and_original_status_through_kill_grace() {
    let (dir, bin) = fixture_with_bin("gate-grace");
    init_git_repo(&dir);
    let (child, pids) = escaping_gate(&dir, &bin, true);
    let pid = Pid::from_raw(child.id() as i32);
    let began = Instant::now();
    kill(pid, Signal::SIGTERM).unwrap();
    thread::sleep(Duration::from_millis(500));
    for signal in [Signal::SIGTERM, Signal::SIGINT, Signal::SIGHUP] {
        assert_locked(&dir.join("build/gate/.lock"));
        assert_locked(&dir.join("build/continuation-heavy.lock"));
        kill(pid, signal).unwrap();
        thread::sleep(Duration::from_millis(100));
    }
    assert_stopped(&dir, child, pids, 143);
    assert!(began.elapsed() >= Duration::from_secs(5));
}

#[test]
fn lane_io_error_aborts_every_other_lane_before_next_command() {
    let (dir, bin) = fixture_with_bin("gate-io-err");
    init_git_repo(&dir);
    let (child, pids) = escaping_gate(&dir, &bin, false);
    // The checks command is waiting. Its next log cannot open as a file.
    fs::create_dir(dir.join("out/02-python3-tools-py_suite.py.log")).unwrap();
    fs::write(dir.join("release"), "").unwrap();
    let result = assert_stopped(&dir, child, pids, 1);
    assert!(String::from_utf8_lossy(&result.stderr).contains("Is a directory"));
}

#[test]
fn second_lane_cannot_open_its_first_log_after_the_first_lane_started() {
    let (dir, bin) = fixture_with_bin("gate-second-lane");
    init_git_repo(&dir);
    let path = dir.join("out/01-cargo-run.log");
    fs::create_dir_all(path).unwrap();
    script(
        &bin,
        "cargo",
        r#"
if test "$1" = --version || test "$2" = --version; then exit 0; fi
if test "$1" = test; then sleep 30; else touch after; fi
"#,
    );
    let started = Instant::now();
    let output = gate_cmd(&dir, &bin, &[])
        .env("PSIV_GATE_RECEIPT", "out")
        .output()
        .unwrap();
    assert!(started.elapsed() < TIMEOUT);
    assert_eq!(output.status.code(), Some(1));
    let out = String::from_utf8_lossy(&output.stdout);
    assert!(out.contains("[4/6] cargo test") && out.contains("[1/6] cargo run"));
    assert!(!dir.join(RECEIPT).exists() && !dir.join("after").exists());
    assert_unlocked(&dir.join("build/gate/.lock"));
    assert_unlocked(&dir.join("build/continuation-heavy.lock"));
}

#[test]
fn stopping_while_the_final_summary_is_blocked_never_publishes_success() {
    use std::io::{BufRead, BufReader, Read, Write, pipe};
    let (dir, bin) = fixture_with_bin("gate-blocked-summary");
    init_git_repo(&dir);
    script(
        &bin,
        "cargo",
        r#"
if test "$1" = --version || test "$2" = --version; then exit 0; fi
if test "$1" = test; then
    for i in $(seq 1 500); do
        if test -f release; then exit 0; fi
        sleep .02
    done
    exit 83
fi
"#,
    );
    let (reader, mut writer) = pipe().unwrap();
    // A single pipe page. Before allowing the last step to finish, leave
    // room for the exit line and too little for the atomic summary write.
    let bytes = fcntl(writer.as_raw_fd(), FcntlArg::F_SETPIPE_SZ(4096)).unwrap() as usize;
    let child = gate_cmd(&dir, &bin, &["--fast"])
        .env("PSIV_GATE_RECEIPT", "out")
        .stdout(writer.try_clone().unwrap())
        .spawn()
        .unwrap();
    let mut output = BufReader::new(reader);
    let mut line = String::new();
    loop {
        line.clear();
        assert_ne!(
            output.read_line(&mut line).unwrap(),
            0,
            "missing final step"
        );
        if line.starts_with("[5/5] cargo test") {
            break;
        }
    }
    let mut reader = output.into_inner();
    let mut filler = vec![b' '; bytes - 96];
    writer.write_all(&filler).unwrap();
    drop(writer);
    fs::write(dir.join("release"), "").unwrap();
    // The pending receipt is staged after the exit line and before
    // publishing the summary. Leave the filler in place until that point.
    let pending = dir.join(format!("out/.receipt-{}.tmp", child.id()));
    let deadline = Instant::now() + Duration::from_secs(10);
    while !pending.exists() && !dir.join(RECEIPT).exists() {
        assert!(
            Instant::now() < deadline,
            "executor never reached publication"
        );
        thread::sleep(Duration::from_millis(10));
    }
    kill(Pid::from_raw(child.id() as i32), Signal::SIGTERM).unwrap();
    reader.read_exact(&mut filler).unwrap();
    let mut tail = Vec::new();
    reader.read_to_end(&mut tail).unwrap();
    let result = child.wait_with_output().unwrap();
    assert!(tail.starts_with(b"[5/5] exit"), "unexpected tail {tail:?}");
    assert_eq!(result.status.code(), Some(143), "{result:?}");
    assert!(!dir.join(RECEIPT).exists());
    assert!(!pending.exists());
    assert_unlocked(&dir.join("build/gate/.lock"));
    assert_unlocked(&dir.join("build/continuation-heavy.lock"));
}
