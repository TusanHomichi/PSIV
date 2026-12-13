//! Exercise the real executor in throwaway roots. No Cargo, Python, Nix or
//! game inputs are used by its lanes. The Python side of this exec boundary
//! has its own hosted tests in tests/test_gate_lanes.py.
#![cfg(target_os = "linux")]
#![forbid(unsafe_code)]

use nix::fcntl::{FcntlArg, FdFlag, fcntl};
use nix::sys::signal::{Signal, kill};
use nix::unistd::{Pid, setpgid, setsid};
use psiv_testkit::{TempDir, scratch_dir};
use serde_json::{Value, json};
use std::env;
use std::fs::{self, File};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const EXE: &str = env!("CARGO_BIN_EXE_psiv-gate");
const HELPER: &str = "PSIV_GATE_TEST_CHILD";
const RECEIPT: &str = "out/receipt.json";

fn helper() -> Command {
    let mut cmd = Command::new(env::current_exe().unwrap());
    cmd.args(["--exact", "child", "--nocapture"]);
    cmd
}

fn inherit(file: &File) -> i32 {
    let fd = file.as_raw_fd();
    fcntl(fd, FcntlArg::F_SETFD(FdFlag::empty())).unwrap();
    fd
}

// Self-spawn so descriptors are never made inheritable in the parallel test
// runner. Also stand in for timeout's separate group and a detached session.
#[test]
fn child() {
    let Ok(mode) = env::var(HELPER) else {
        return;
    };
    if mode == "admit" {
        fs::create_dir_all("build/gate").unwrap();
        let gate = File::create("build/gate/.lock").unwrap();
        let foreign = File::create("foreign.fd").unwrap();
        foreign.try_lock().unwrap();
        inherit(&foreign);
        let reservation = env::var_os("PSIV_HEAVY_LOCK")
            .unwrap_or_else(|| "build/continuation-heavy.lock".into());
        let heavy = File::create(&reservation).unwrap();
        gate.try_lock().unwrap();
        if !Path::new("unlocked").exists() && !Path::new("nested").exists() {
            heavy.try_lock().unwrap();
        }
        let root = env::current_dir().unwrap();
        let git = if root.join("nogit").exists() {
            json!({"candidate_sha":null,"short_sha":"nogit","dirty":null,"dirty_paths":[],"git_error":"exported tree"})
        } else {
            json!({"candidate_sha":"abcdef123","short_sha":"abcdef1","dirty":true,"dirty_paths":["?? scratch"]})
        };
        let locks = match env::var("LOCKS").as_deref() {
            Ok("foreign") => vec![inherit(&foreign)],
            Ok("wrong-gate") => vec![inherit(&foreign), inherit(&heavy)],
            Ok("wrong-heavy") => vec![inherit(&gate), inherit(&foreign)],
            Ok("swapped") => vec![inherit(&heavy), inherit(&gate)],
            Ok("repeated") => vec![inherit(&gate), inherit(&gate)],
            Ok("nested") => vec![inherit(&gate)],
            _ => vec![inherit(&gate), inherit(&heavy)],
        };
        let request = json!({
            "locks":locks,"git":git,"receipt_dir":root.join("out"),
            "cpu_count":16,"tier":env::var("TIER").unwrap(),"lock_class":"exclusive"
        });
        fs::write("request", request.to_string()).unwrap();
        let file = File::open("request").unwrap();
        let mut cmd = Command::new(EXE);
        cmd.arg("run-admitted")
            .arg(inherit(&file).to_string())
            .env("PSIV_HEAVY_LOCK_HELD", root.join(&reservation))
            .env("PSIV_HEAVY_LOCK_CLASS", "exclusive")
            .env("CARGO_BUILD_JOBS", "8")
            .env("RUST_TEST_THREADS", "8")
            .env("TEST_EXE", env::current_exe().unwrap())
            .env(
                "PATH",
                env::join_paths(
                    std::iter::once(root).chain(env::split_paths(&env::var_os("PATH").unwrap())),
                )
                .unwrap(),
            );
        panic!("{}", cmd.exec());
    }
    let mut zombie = None;
    match mode.as_str() {
        "timed" => {
            setpgid(Pid::from_raw(0), Pid::from_raw(0)).unwrap();
        }
        "session" => {
            setsid().unwrap();
        }
        "orphaner" => {
            let orphan = helper().env(HELPER, "orphan").spawn().unwrap();
            std::hint::black_box(orphan.id());
            std::process::exit(0);
        }
        "zombie" => {
            let child = Command::new("true").spawn().unwrap();
            fs::write("zombie-child.pid", format!("{}\n", child.id())).unwrap();
            zombie = Some(child);
        }
        "stubborn" => {
            signal_hook::flag::register(Signal::SIGTERM as i32, std::sync::Arc::default()).unwrap();
        }
        "grouped" | "orphan" => (),
        _ => panic!("unknown test helper"),
    }
    fs::write(format!("{mode}.pid"), format!("{}\n", std::process::id())).unwrap();
    thread::sleep(Duration::from_secs(30));
    fs::write("woke", mode).unwrap();
    if let Some(mut child) = zombie {
        child.wait().unwrap();
    }
}

fn script(root: &Path, name: &str, text: &str) {
    let path = root.join(name);
    fs::write(&path, format!("#!/bin/sh\n{text}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn fixture() -> TempDir {
    let dir = scratch_dir("gate");
    script(
        &dir,
        "cargo",
        r#"
test -z "${PROJ_WAIT_DIR+x}" || exit 99
echo "$1" >> order
echo "$CARGO_BUILD_JOBS $RUST_TEST_THREADS $PSIV_HEAVY_LOCK_CLASS"
for f in /proc/$$/fd/*; do
    for private in "$PSIV_HEAVY_LOCK_HELD" build/gate/.lock request foreign.fd; do
        if test "$f" -ef "$private"; then echo "leaked $private"; exit 98; fi
    done
done
if test "$1" = run; then
    while test "$#" -gt 1 && test "$1" != --target-dir; do shift; done
    test "$2" = "${CARGO_TARGET_DIR:-rust/target}/psiv-check" || exit 97
fi
if test "$1" = test; then
    echo "test result: ok. 2 passed; 0 failed; 1 ignored;" >&2
fi
if test "$1" = "$FAIL"; then echo "failed on purpose" >&2; exit 4; fi
exit 0
"#,
    );
    script(
        &dir,
        "python3",
        r#"
echo suite >> order
test "$PYTHONPATH" = . || exit 99
echo "Ran 2 tests in 0.000s" >&2
echo "OK (skipped=1)" >&2
"#,
    );
    script(
        &dir,
        "nix",
        r#"
echo certify >> order
test "$PSIV_GODOT_SLOTS" = 4
"#,
    );
    dir
}

fn gate(root: &Path, tier: &str) -> Command {
    let mut cmd = helper();
    cmd.current_dir(root)
        .env(HELPER, "admit")
        .env("TIER", tier)
        .env("PROJ_WAIT_DIR", root.join("waits"))
        .env_remove("FAIL")
        .env_remove("LOCKS")
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("PSIV_HEAVY_LOCK")
        .stderr(Stdio::piped())
        .stdout(Stdio::piped());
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
        let dir = fixture();
        let output = gate(&dir, "full").env("FAIL", fail).output().unwrap();
        let r = receipt(&dir, &output, i32::from(!fail.is_empty()));
        assert_eq!(r["candidate_sha"], "abcdef123");
        assert_eq!(r["dirty"], true);
        assert_eq!(r["dirty_paths"], json!(["?? scratch"]));
        assert!(r.get("git_error").is_none());
        assert_eq!(r["tier"], "full");
        assert_eq!(r["lanes"], json!([[3, 4], [0, 1], [2, 5]]));
        assert_eq!(r["cpu_count"], 16);
        assert_eq!(r["cargo_build_jobs"], 8);
        assert_eq!(r["rust_test_threads"], 8);
        assert_eq!(r["heavy_lock_class"], "exclusive");
        let records = r["commands"].as_array().unwrap();
        assert_eq!(records.len(), 6);
        let logs = [
            "out/01-cargo-run.log",
            "out/02-python3-tools-py_suite.py.log",
            "out/03-cargo-fmt.log",
            "out/04-cargo-test.log",
            "out/05-cargo-clippy.log",
            "out/06-nix-develop.log",
        ];
        let inventory: Value = serde_json::from_str(include_str!("../commands.json")).unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains("gate: 6 commands in 3 lane(s) -> out"));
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
                assert!(log.contains("8 8 exclusive"));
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
    }
}

#[test]
fn fast_runs_in_one_lane_even_after_failure_and_handles_missing_git_and_dangling_inputs() {
    let dir = fixture();
    fs::write(dir.join("nogit"), "").unwrap();
    fs::write(dir.join("Phantasy Star IV (USA).md"), "").unwrap();
    fs::create_dir(dir.join("reference")).unwrap();
    symlink("..", dir.join("reference/ps4disasm")).unwrap();
    symlink("absent", dir.join("runtime-pack")).unwrap();
    let result = gate(&dir, "fast").env("FAIL", "fmt").output().unwrap();
    let r = receipt(&dir, &result, 1);
    assert_eq!(r["tier"], "fast");
    assert_eq!(r["git_error"], "exported tree");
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
    let r = receipt(&dir, &gate(&dir, "fast").output().unwrap(), 0);
    assert_eq!(r["missing_inputs"], json!([]));
    let summary = r["summary"].as_str().unwrap();
    assert!(!summary.contains("partial") && summary.starts_with("fast tier OK: 5/5"));
}

#[test]
fn rendezvous_meets_across_lanes_but_times_out_in_one_lane() {
    let dir = fixture();
    script(
        &dir,
        "cargo",
        r#"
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
    let r = receipt(&dir, &gate(&dir, "full").output().unwrap(), 0);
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
    let r = receipt(&dir, &gate(&dir, "fast").output().unwrap(), 1);
    assert_eq!(r["commands"][0]["exit_code"], 3);
}

#[test]
fn a_signalled_command_is_a_negative_code_and_not_a_driver_error() {
    let dir = fixture();
    script(
        &dir,
        "cargo",
        "if test \"$1\" = fmt; then kill -TERM $$; fi",
    );
    let r = receipt(&dir, &gate(&dir, "fast").output().unwrap(), 1);
    assert_eq!(r["commands"][1]["exit_code"], -15);
    assert_eq!(r["commands"][4]["exit_code"], 0);
}

#[test]
fn no_admission_no_commands() {
    let dir = fixture();
    let output = Command::new(EXE)
        .current_dir(&dir)
        .arg("run-admitted")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(!dir.join("out").exists());

    // Passing open files and heavy markers alone is insufficient.
    fs::write(dir.join("unlocked"), "").unwrap();
    let rejected = gate(&dir, "full").output().unwrap();
    assert_eq!(rejected.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("expected an exclusive lock"));
    assert!(!dir.join("out").exists());
}

#[test]
fn exclusive_locks_on_unrelated_inodes_never_admit_a_run() {
    for case in [
        "foreign",
        "wrong-gate",
        "wrong-heavy",
        "repeated",
        "swapped",
    ] {
        let dir = fixture();
        let output = gate(&dir, "fast").env("LOCKS", case).output().unwrap();
        assert_eq!(output.status.code(), Some(1), "{case}: {output:?}");
        assert!(!dir.join("out").exists(), "{case}");
        assert!(!dir.join("order").exists(), "{case}");
    }
}

#[test]
fn nested_admission_requires_a_real_exclusive_parent() {
    let dir = fixture();
    fs::create_dir_all(dir.join("build")).unwrap();
    fs::write(dir.join("nested"), "").unwrap();
    let outer = File::create(dir.join("build/continuation-heavy.lock")).unwrap();
    let attempt = || gate(&dir, "fast").env("LOCKS", "nested").output().unwrap();
    for shared in [false, true] {
        if shared {
            outer.try_lock_shared().unwrap();
        }
        let rejected = attempt();
        assert_eq!(rejected.status.code(), Some(1), "{rejected:?}");
        assert!(!dir.join("out").exists());
    }
    outer.unlock().unwrap();
    outer.try_lock().unwrap();
    receipt(&dir, &attempt(), 0);
}

#[test]
fn caller_file_descriptors_stay_private_and_target_paths_are_one_argument() {
    let dir = fixture();
    let output = gate(&dir, "fast")
        .env("PSIV_HEAVY_LOCK", "outside reservation.lock")
        .env("CARGO_TARGET_DIR", dir.join("target (cache)"))
        .output()
        .unwrap();
    receipt(&dir, &output, 0);
}

const ESCAPES: [&str; 6] = [
    "grouped",
    "timed",
    "session",
    "orphan",
    "zombie",
    "zombie-child",
];

fn published_pid(path: &Path) -> Option<i32> {
    let text = fs::read_to_string(path).ok()?;
    let digits = text.strip_suffix('\n')?;
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok().filter(|&v| v > 0)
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

fn escaping_gate(root: &Path, stubborn: bool) -> (Child, Vec<i32>) {
    script(
        root,
        "cargo",
        r#"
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
    let mut child = gate(root, "full")
        .env("STUBBORN", if stubborn { "stubborn" } else { "" })
        .spawn()
        .unwrap();
    let mut names = ESCAPES.to_vec();
    if stubborn {
        names.push("stubborn");
    }
    let deadline = Instant::now() + Duration::from_secs(15);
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
    let deadline = Instant::now() + Duration::from_secs(15);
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
    for path in ["build/gate/.lock", "build/continuation-heavy.lock"] {
        File::open(dir.join(path)).unwrap().try_lock().unwrap();
    }
    output
}

#[test]
fn every_stop_signal_reaps_orphans_other_groups_sessions_and_zombies() {
    for signal in [Signal::SIGTERM, Signal::SIGINT, Signal::SIGHUP] {
        let dir = fixture();
        let (child, pids) = escaping_gate(&dir, false);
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
    let dir = fixture();
    let (child, pids) = escaping_gate(&dir, true);
    let pid = Pid::from_raw(child.id() as i32);
    let began = Instant::now();
    kill(pid, Signal::SIGTERM).unwrap();
    thread::sleep(Duration::from_millis(500));
    for signal in [Signal::SIGTERM, Signal::SIGINT, Signal::SIGHUP] {
        for path in ["build/gate/.lock", "build/continuation-heavy.lock"] {
            assert!(matches!(
                File::open(dir.join(path)).unwrap().try_lock(),
                Err(fs::TryLockError::WouldBlock)
            ));
        }
        kill(pid, signal).unwrap();
        thread::sleep(Duration::from_millis(100));
    }
    assert_stopped(&dir, child, pids, 143);
    assert!(began.elapsed() >= Duration::from_secs(5));
}

#[test]
fn lane_io_error_aborts_every_other_lane_before_next_command() {
    let dir = fixture();
    let (child, pids) = escaping_gate(&dir, false);
    // The checks command is waiting. Its next log cannot open as a file.
    fs::create_dir(dir.join("out/02-python3-tools-py_suite.py.log")).unwrap();
    fs::write(dir.join("release"), "").unwrap();
    let result = assert_stopped(&dir, child, pids, 1);
    assert!(String::from_utf8_lossy(&result.stderr).contains("Is a directory"));
}

#[test]
fn second_lane_cannot_open_its_first_log_after_the_first_lane_started() {
    let dir = fixture();
    let path = dir.join("out/01-cargo-run.log");
    fs::create_dir_all(path).unwrap();
    script(
        &dir,
        "cargo",
        "if test \"$1\" = test; then sleep 30; else touch after; fi",
    );
    let started = Instant::now();
    let output = gate(&dir, "full").output().unwrap();
    assert!(started.elapsed() < Duration::from_secs(15));
    assert_eq!(output.status.code(), Some(1));
    let out = String::from_utf8_lossy(&output.stdout);
    assert!(out.contains("[4/6] cargo test") && out.contains("[1/6] cargo run"));
    assert!(!dir.join(RECEIPT).exists() && !dir.join("after").exists());
}

#[test]
fn stopping_while_the_final_summary_is_blocked_never_publishes_success() {
    use std::io::{BufRead, BufReader, Read, Write, pipe};
    let dir = fixture();
    script(
        &dir,
        "cargo",
        r#"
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
    let child = gate(&dir, "fast")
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
}
