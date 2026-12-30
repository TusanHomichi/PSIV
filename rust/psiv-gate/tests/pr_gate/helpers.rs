//! Self-reexec helper binaries used as stand-ins for `systemd-run`,
//! `systemctl`, `git`, `cargo`, pinned `psiv-gate`, and the candidate gate.

use super::support::{MAIN_GATE_SPEC_PATH, write_helper_shim};
use nix::sys::signal::{Signal, kill};
use nix::unistd::{Pid, close, dup2, setsid};
use psiv_gate::tree_rss::format_utc;
use regex::Regex;
use rustix::fs::{Mode, OFlags, open as rustix_open};
use rustix::io::{Errno as RustixErrno, write as rustix_write};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::env;
use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

const MARKER: &str = "psiv-gate-worktree";

pub(super) fn maybe_run_helper() {
    let Ok(mode) = env::var("PR_GATE_HELPER_MODE") else {
        return;
    };
    if env::var("PR_GATE_HELPER_SAVED_STDOUT").as_deref() == Ok("3") {
        dup2(3, 1).expect("restore stdout from fd 3");
        let _ = close(3);
    }
    let argc: usize = env::var("PR_GATE_HELPER_ARGC")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let mut args = Vec::with_capacity(argc);
    for i in 0..argc {
        args.push(env::var(format!("PR_GATE_HELPER_ARG_{i}")).unwrap_or_default());
    }
    let code = match mode.as_str() {
        "systemd-run" => run_fake_systemd_run(&args),
        "systemctl" => run_fake_systemctl(&args),
        "git" => run_fake_git(&args),
        "cargo" => run_fake_cargo(&args),
        "psiv-gate" => run_fake_psiv_gate(&args),
        "fake-gate" => run_fake_gate(&args),
        "sleep" => {
            thread::sleep(Duration::from_secs(300));
            0
        }
        "sleep-detached" => run_sleep_detached(&args),
        "argv-dump" => run_argv_dump(&args),
        "leave-orphans" => run_leave_orphans(&args),
        "live-unit-caller" => run_live_unit_caller(&args),
        other => {
            eprintln!("unknown pr-gate test helper mode: {other}");
            2
        }
    };
    std::process::exit(code);
}

fn clean_helper_env() -> BTreeMap<OsString, OsString> {
    env::vars_os()
        .filter(|(k, _)| !k.as_encoded_bytes().starts_with(b"PR_GATE_HELPER_"))
        .collect()
}

fn leaked_binary_env() -> Map<String, Value> {
    let mut leaked = Map::new();
    for (k, v) in env::vars() {
        if k.starts_with("PSIV_") && k.ends_with("_BINARY") {
            leaked.insert(k, Value::String(v));
        }
    }
    leaked
}

fn append_line(path: &str, line: &str) {
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .expect("open log");
    writeln!(file, "{line}").expect("write log");
}

fn atomic_write(path: &Path, text: &str) {
    let part = path.with_extension("part");
    fs::write(&part, text).expect("write temp file");
    fs::rename(&part, path).expect("rename temp file");
}

fn proc_scope_members(unit: &str) -> Vec<i32> {
    let needle = format!("FAKE_SCOPE={unit}").into_bytes();
    let mut found = Vec::new();
    let Ok(entries) = fs::read_dir("/proc") else {
        return found;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(s) = name.to_str() else {
            continue;
        };
        let Ok(pid) = s.parse::<i32>() else {
            continue;
        };
        let Ok(stat) = fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        let state = stat
            .rsplit_once(')')
            .and_then(|(_, rest)| rest.split_whitespace().next());
        if state == Some("Z") {
            continue;
        }
        let Ok(environ) = fs::read(entry.path().join("environ")) else {
            continue;
        };
        if environ.split(|b| *b == 0).any(|entry| entry == needle) {
            found.push(pid);
        }
    }
    found
}

fn run_fake_systemd_run(args: &[String]) -> i32 {
    let Some(split) = args.iter().position(|a| a == "--") else {
        eprintln!("fake systemd-run: missing --");
        return 1;
    };
    let head = &args[..split];
    let unit = head
        .iter()
        .find_map(|a| a.strip_prefix("--unit="))
        .expect("missing --unit=")
        .to_owned();
    if let Ok(log) = env::var("FAKE_SYSTEMD_LOG") {
        let mut line = String::from("run");
        for arg in head {
            line.push(' ');
            line.push_str(arg);
        }
        append_line(&log, &line);
    }
    if let Ok(hold_path) = env::var("FAKE_SYSTEMD_HOLD_BEFORE_SCOPE")
        && !hold_path.is_empty()
    {
        atomic_write(Path::new(&hold_path), &std::process::id().to_string());
        thread::sleep(Duration::from_secs(300));
        return 1;
    }
    if env::var("FAKE_SCOPE_FAILS").is_ok_and(|v| !v.is_empty()) {
        eprintln!("Failed to start transient scope unit: Access denied");
        return 1;
    }
    let mut command = args[split + 1..].to_vec();
    if !head.iter().any(|a| a == "--expand-environment=no") {
        let re = Regex::new(r"\$\{(\w+)\}|\$(\w+)").unwrap();
        command = command
            .into_iter()
            .map(|arg| {
                re.replace_all(&arg, |caps: &regex::Captures<'_>| {
                    let var = caps.get(1).or_else(|| caps.get(2)).unwrap().as_str();
                    env::var(var).unwrap_or_default()
                })
                .into_owned()
            })
            .collect();
    }
    if !proc_scope_members(&unit).is_empty() {
        eprintln!("Failed to start transient scope unit: Unit {unit} already exists.");
        return 1;
    }
    let mut child_env = clean_helper_env();
    child_env.insert(OsString::from("FAKE_SCOPE"), OsString::from(unit));
    let err = Command::new(&command[0])
        .args(&command[1..])
        .env_clear()
        .envs(child_env)
        .exec();
    eprintln!("fake systemd-run: exec {} failed: {err}", command[0]);
    127
}

fn run_fake_systemctl(args: &[String]) -> i32 {
    if env::var("FAKE_NO_MANAGER").is_ok_and(|v| !v.is_empty()) {
        eprintln!("Failed to connect to bus: No medium found");
        return 1;
    }
    let verb = args.get(1).map(String::as_str).unwrap_or("");
    let unit = args.last().map(String::as_str).unwrap_or("");
    if verb == "show" {
        let left = proc_scope_members(unit);
        if left.is_empty() {
            println!("ActiveState=inactive");
            println!("ControlGroup=");
        } else {
            println!("ActiveState=active");
            println!("ControlGroup=/fake/{unit}");
        }
        return 0;
    }
    if let Ok(log) = env::var("FAKE_SYSTEMD_LOG") {
        let count = proc_scope_members(unit).len();
        append_line(&log, &format!("stop {unit} {count}"));
    }
    for sig in [Signal::SIGTERM, Signal::SIGKILL] {
        for pid in proc_scope_members(unit) {
            let _ = kill(Pid::from_raw(pid), sig);
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        while !proc_scope_members(unit).is_empty() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(50));
        }
    }
    i32::from(!proc_scope_members(unit).is_empty())
}

fn run_fake_git(args: &[String]) -> i32 {
    let real_git = env::var("FAKE_REAL_GIT").expect("FAKE_REAL_GIT");
    if let Ok(log) = env::var("FAKE_ARCHIVE_LOG")
        && let Some(idx) = args.iter().position(|a| a == "archive")
        && idx + 1 < args.len()
    {
        let rev = args.last().cloned().unwrap_or_default();
        append_line(&log, &json!({"rev": rev, "argv": args}).to_string());
    }
    let err = Command::new(&real_git)
        .args(args)
        .env_clear()
        .envs(clean_helper_env())
        .exec();
    eprintln!("fake git: exec {real_git} failed: {err}");
    127
}

fn run_fake_cargo(args: &[String]) -> i32 {
    let leaked = leaked_binary_env();
    let die = |msg: &str, code: i32| -> i32 {
        eprintln!("fake cargo: {msg}");
        code
    };
    if args.len() < 3 || args[0] != "build" || args[1] != "--release" || args[2] != "--locked" {
        return die(&format!("expected build --release --locked in {args:?}"), 1);
    }
    let mut manifest = None;
    let mut target_dir = None;
    let mut bin_name = None;
    let mut idx = 3;
    while idx < args.len() {
        match args[idx].as_str() {
            "--manifest-path" if idx + 1 < args.len() => {
                manifest = Some(args[idx + 1].as_str());
                idx += 2;
            }
            "--target-dir" if idx + 1 < args.len() => {
                target_dir = Some(PathBuf::from(&args[idx + 1]));
                idx += 2;
            }
            "--bin" if idx + 1 < args.len() => {
                bin_name = Some(args[idx + 1].as_str());
                idx += 2;
            }
            other => return die(&format!("unexpected argument {other:?} in {args:?}"), 1),
        }
    }
    if manifest != Some("rust/Cargo.toml") {
        return die(&format!("unexpected --manifest-path {manifest:?}"), 1);
    }
    if bin_name != Some("psiv-gate") {
        return die(&format!("unexpected --bin {bin_name:?}"), 1);
    }
    let Some(target_dir) = target_dir else {
        return die("missing --target-dir", 1);
    };
    let src_dir = env::current_dir().unwrap();
    let log_path = env::var("FAKE_CARGO_LOG").ok();
    let record = |extra: Option<Map<String, Value>>| {
        if let Some(ref path) = log_path {
            let mut obj = Map::new();
            obj.insert("argv".into(), json!(args));
            obj.insert("cwd".into(), json!(src_dir.to_string_lossy()));
            obj.insert("target_dir".into(), json!(target_dir.to_string_lossy()));
            obj.insert("leaked_binary_env".into(), Value::Object(leaked.clone()));
            if let Some(ext) = extra {
                for (k, v) in ext {
                    obj.insert(k, v);
                }
            }
            append_line(path, &Value::Object(obj).to_string());
        }
    };

    if let Ok(hold_path) = env::var("FAKE_CARGO_HOLD")
        && !hold_path.is_empty()
    {
        let mut extra = Map::new();
        extra.insert("held".into(), Value::Bool(true));
        record(Some(extra));
        let mut child = spawn_sleep_helper();
        if let Ok(child_pid_path) = env::var("FAKE_CARGO_CHILD") {
            atomic_write(Path::new(&child_pid_path), &child.id().to_string());
        }
        if let Ok(pid_path) = env::var("FAKE_CARGO_PID") {
            atomic_write(Path::new(&pid_path), &std::process::id().to_string());
        }
        let deadline = Instant::now() + Duration::from_secs(60);
        while !Path::new(&hold_path).exists() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(50));
        }
        let _ = child.kill();
        let _ = child.wait();
    }

    if let Ok(fail_code) = env::var("FAKE_CARGO_FAIL")
        && !fail_code.is_empty()
    {
        let mut extra = Map::new();
        extra.insert("failed".into(), Value::Bool(true));
        record(Some(extra));
        return die(
            "simulated cargo build failure",
            fail_code.parse().unwrap_or(1),
        );
    }

    let spec_file = src_dir.join(MAIN_GATE_SPEC_PATH);
    let Ok(spec_text) = fs::read_to_string(&spec_file) else {
        let mut extra = Map::new();
        extra.insert("spec_error".into(), json!("missing"));
        record(Some(extra));
        return die(
            &format!(
                "missing {MAIN_GATE_SPEC_PATH} in archived tree {}",
                src_dir.display()
            ),
            1,
        );
    };
    let spec: Value = serde_json::from_str(&spec_text).unwrap();
    let tag = spec["tag"].as_str().unwrap().to_owned();
    let mode = spec["mode"].as_str().unwrap().to_owned();
    let rev = env::var("FAKE_ARCHIVE_LOG")
        .ok()
        .and_then(|p| fs::read_to_string(p).ok())
        .and_then(|text| {
            text.lines()
                .rev()
                .find(|l| !l.trim().is_empty())
                .and_then(|l| serde_json::from_str::<Value>(l).ok())
                .and_then(|v| v["rev"].as_str().map(str::to_owned))
        })
        .unwrap_or_default();
    let mut extra = Map::new();
    extra.insert("tag".into(), json!(tag));
    extra.insert("mode".into(), json!(mode));
    extra.insert("rev".into(), json!(rev));
    record(Some(extra));

    if mode == "build_fail" {
        return die(&format!("simulated poisoned build failure ({tag})"), 1);
    }

    let release_dir = target_dir.join("release");
    fs::create_dir_all(&release_dir).unwrap();
    let exe = release_dir.join("psiv-gate");
    let bad_bin = env::var("FAKE_CARGO_BAD_BIN").unwrap_or_default();
    match bad_bin.as_str() {
        "missing" => {
            let _ = fs::remove_file(&exe);
        }
        "symlink" => {
            let target = release_dir.join("real-psiv-gate");
            fs::write(&target, "#!/bin/sh\nexit 0\n").unwrap();
            fs::set_permissions(&target, fs::Permissions::from_mode(0o755)).unwrap();
            symlink(&target, &exe).unwrap();
        }
        _ => {
            let build_dir = target_dir.parent().unwrap().to_string_lossy().into_owned();
            write_helper_shim(
                &exe,
                "psiv-gate",
                &[
                    ("PR_GATE_HELPER_PSIV_TAG", &tag),
                    ("PR_GATE_HELPER_PSIV_REV", &rev),
                    ("PR_GATE_HELPER_PSIV_MODE", &mode),
                    ("PR_GATE_HELPER_PSIV_BUILD_DIR", &build_dir),
                ],
            );
            if bad_bin == "nonexec" {
                fs::set_permissions(&exe, fs::Permissions::from_mode(0o644)).unwrap();
            }
        }
    }
    0
}

fn real_git(cwd: &Path, args: &[&str]) -> Result<String, String> {
    let real = env::var("FAKE_REAL_GIT").unwrap_or_else(|_| "git".into());
    let out = Command::new(real)
        .args(args)
        .current_dir(cwd)
        .env_clear()
        .envs(clean_helper_env())
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_owned());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn run_fake_psiv_gate(args: &[String]) -> i32 {
    let tag = env::var("PR_GATE_HELPER_PSIV_TAG").unwrap_or_default();
    let rev = env::var("PR_GATE_HELPER_PSIV_REV").unwrap_or_default();
    let mode = env::var("PR_GATE_HELPER_PSIV_MODE").unwrap_or_default();
    let build_dir = env::var("PR_GATE_HELPER_PSIV_BUILD_DIR").unwrap_or_default();
    let self_path = env::var("PR_GATE_HELPER_SELF").unwrap_or_default();
    let exe_canon = fs::canonicalize(&self_path)
        .unwrap_or_else(|_| PathBuf::from(&self_path))
        .to_string_lossy()
        .into_owned();
    let cwd = env::current_dir().unwrap();

    if let Ok(log_path) = env::var("FAKE_WORKTREE_LOG") {
        let entry = json!({
            "tag": tag,
            "rev": rev,
            "mode": mode,
            "exe": exe_canon,
            "argv": args,
            "cwd": cwd.to_string_lossy(),
            "build_dir": build_dir,
            "build_dir_exists": Path::new(&build_dir).is_dir(),
            "leaked_binary_env": Value::Object(leaked_binary_env()),
        });
        append_line(&log_path, &entry.to_string());
    }

    if mode == "worktree_signal" {
        let _ = kill(Pid::this(), Signal::SIGTERM);
        thread::sleep(Duration::from_secs(5));
        return 1;
    }

    if args.len() == 2 && args[0] == "local-inputs" && args[1] == "link" {
        if mode == "inputs_fail" {
            eprintln!("poisoned fake psiv-gate local-inputs ({tag}) executed");
            return 9;
        }
        let ov = env::var("PR_GATE_TEST_INPUTS").unwrap_or_default();
        if ov == "fail" {
            return 1;
        }
        if let Ok(code) = ov.parse::<i32>() {
            return code;
        }
        let Ok(common_str) = real_git(
            &cwd,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        ) else {
            return 1;
        };
        let common = fs::canonicalize(common_str).unwrap();
        let target = common.parent().unwrap().join("build");
        if symlink(&target, cwd.join("build")).is_err() {
            return 1;
        }
        return 0;
    }

    if mode == "worktree_fail" {
        eprintln!("poisoned fake psiv-gate ({tag}) executed");
        return 9;
    }

    if args.len() != 3 || args[0] != "worktree" {
        eprintln!("fake psiv-gate: unexpected args {args:?}");
        return 2;
    }

    let worktree = PathBuf::from(&args[1]);
    let commit = &args[2];
    let Ok(common_str) = real_git(
        &cwd,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    ) else {
        return 1;
    };
    let common = fs::canonicalize(common_str).unwrap();
    let repo = common.parent().unwrap();
    let spec = format!("{commit}^{{commit}}");
    let Ok(sha) = real_git(repo, &["rev-parse", "--verify", &spec]) else {
        return 1;
    };

    if fs::symlink_metadata(&worktree).is_err() {
        let wt_str = worktree.to_string_lossy().into_owned();
        if real_git(
            repo,
            &["worktree", "add", "--force", "--detach", &wt_str, &sha],
        )
        .is_err()
        {
            return 1;
        }
        let Ok(wt_git_dir) = real_git(&worktree, &["rev-parse", "--absolute-git-dir"]) else {
            return 1;
        };
        let marker = fs::canonicalize(wt_git_dir).unwrap().join(MARKER);
        fs::write(marker, "the gate's kept worktree: psiv-gate worktree\n").unwrap();
    } else {
        let Ok(meta) = fs::symlink_metadata(&worktree) else {
            return 2;
        };
        if !meta.file_type().is_dir() || meta.file_type().is_symlink() {
            return 2;
        }
        let (Ok(top), Ok(wt_dir), Ok(wt_common)) = (
            real_git(&worktree, &["rev-parse", "--show-toplevel"]),
            real_git(&worktree, &["rev-parse", "--absolute-git-dir"]),
            real_git(
                &worktree,
                &["rev-parse", "--path-format=absolute", "--git-common-dir"],
            ),
        ) else {
            return 2;
        };
        let wt_git_dir = fs::canonicalize(wt_dir).unwrap();
        if fs::canonicalize(top).unwrap() != fs::canonicalize(&worktree).unwrap()
            || fs::canonicalize(wt_common).unwrap() != common
            || wt_git_dir == common
            || !wt_git_dir.join(MARKER).is_file()
        {
            return 2;
        }
        if real_git(
            &worktree,
            &["checkout", "--quiet", "--detach", "--force", &sha],
        )
        .is_err()
        {
            return 1;
        }
        if real_git(&worktree, &["clean", "-ffdxq", "-e", "/rust/target/"]).is_err() {
            return 1;
        }
    }
    0
}

fn spawn_sleep_helper() -> std::process::Child {
    let exe = env::current_exe().unwrap();
    let mut child_env = clean_helper_env();
    child_env.insert(
        OsString::from("PR_GATE_HELPER_MODE"),
        OsString::from("sleep"),
    );
    child_env.insert(OsString::from("PR_GATE_HELPER_ARGC"), OsString::from("0"));
    Command::new(exe)
        .args(["--exact", "helper", "--nocapture", "--quiet"])
        .env_clear()
        .envs(child_env)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn sleep helper")
}

fn spawn_detached_sleep_helper(pid_file: &Path) {
    let exe = env::current_exe().unwrap();
    let mut child_env = clean_helper_env();
    child_env.insert(
        OsString::from("PR_GATE_HELPER_MODE"),
        OsString::from("sleep-detached"),
    );
    child_env.insert(OsString::from("PR_GATE_HELPER_ARGC"), OsString::from("1"));
    child_env.insert(
        OsString::from("PR_GATE_HELPER_ARG_0"),
        pid_file.as_os_str().to_owned(),
    );
    #[expect(
        clippy::zombie_processes,
        reason = "detached sleeper stays running so scope teardown is tested"
    )]
    let _child = Command::new(exe)
        .args(["--exact", "helper", "--nocapture", "--quiet"])
        .env_clear()
        .envs(child_env)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn detached sleep helper");
    let deadline = Instant::now() + Duration::from_secs(15);
    while !pid_file.exists() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
    assert!(
        pid_file.exists(),
        "detached sleep helper never published pid"
    );
}

fn run_sleep_detached(args: &[String]) -> i32 {
    let _ = setsid();
    if let Some(pid_file) = args.first() {
        atomic_write(Path::new(pid_file), &std::process::id().to_string());
    }
    thread::sleep(Duration::from_secs(300));
    0
}

fn run_fake_gate(args: &[String]) -> i32 {
    let spec: Value = serde_json::from_str(&fs::read_to_string(&args[0]).unwrap()).unwrap();
    let cwd = env::current_dir().unwrap();
    let head = real_git(&cwd, &["rev-parse", "HEAD"]).expect("fake gate rev-parse HEAD");
    fs::write(
        cwd.join("build/ran.json"),
        json!({"cwd": cwd.to_string_lossy(), "head": head}).to_string(),
    )
    .unwrap();

    if let Some(env_out) = spec.get("env_out").and_then(Value::as_str) {
        let has_receipt = env::var("PSIV_GATE_RECEIPT").is_ok_and(|v| !v.is_empty());
        fs::write(
            env_out,
            json!({
                "binary_env": Value::Object(leaked_binary_env()),
                "has_receipt_env": has_receipt,
            })
            .to_string(),
        )
        .unwrap();
    }
    if let Some(me) = spec.get("me").and_then(Value::as_str) {
        atomic_write(Path::new(me), &std::process::id().to_string());
    }
    if let Some(mark) = spec.get("mark").and_then(Value::as_str) {
        atomic_write(Path::new(mark), "1");
    }
    if let Some(hold) = spec.get("hold").and_then(Value::as_str) {
        if let Some(detach) = spec.get("detach").and_then(Value::as_str) {
            spawn_detached_sleep_helper(Path::new(detach));
        }
        let mut child = spawn_sleep_helper();
        if let Some(child_path) = spec.get("child").and_then(Value::as_str) {
            atomic_write(Path::new(child_path), &child.id().to_string());
        }
        let deadline = Instant::now() + Duration::from_secs(60);
        while !Path::new(hold).exists() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(50));
        }
        let _ = child.kill();
        let _ = child.wait();
    }
    if let Some(sig) = spec.get("signal").and_then(Value::as_i64) {
        let signal = Signal::try_from(sig as i32).unwrap();
        let _ = kill(Pid::this(), signal);
        thread::sleep(Duration::from_secs(5));
        return 1;
    }
    if let Some(others) = spec.get("others").and_then(Value::as_array) {
        for other in others {
            let name = other["name"].as_str().unwrap();
            let mut rec = other["receipt"].as_object().unwrap().clone();
            rec.insert("candidate_sha".into(), json!(head));
            let out = cwd.join("build/gate").join(name);
            fs::create_dir_all(&out).unwrap();
            fs::write(out.join("receipt.json"), Value::Object(rec).to_string()).unwrap();
        }
    }
    if spec.get("write").and_then(Value::as_bool).unwrap_or(true) {
        let commands = spec.get("commands").cloned().unwrap_or_else(|| {
            json!([{
                "command": "cargo fmt --all --check",
                "exit_code": 0,
                "duration_s": 1.5,
                "counts": {},
            }])
        });
        let any_failed = commands.as_array().is_some_and(|arr| {
            arr.iter()
                .any(|c| c["exit_code"].as_i64().unwrap_or(0) != 0)
        });
        let mut receipt = Map::new();
        receipt.insert(
            "candidate_sha".into(),
            spec.get("sha").cloned().unwrap_or_else(|| json!(head)),
        );
        receipt.insert(
            "dirty".into(),
            spec.get("dirty").cloned().unwrap_or(Value::Bool(false)),
        );
        receipt.insert(
            "tier".into(),
            spec.get("tier").cloned().unwrap_or_else(|| json!("full")),
        );
        receipt.insert("duration_s".into(), json!(754.2));
        receipt.insert("exit_code".into(), json!(i32::from(any_failed)));
        receipt.insert("commands".into(), commands);
        if let Some(missing) = spec.get("missing") {
            receipt.insert("missing_inputs".into(), missing.clone());
        }
        if let Some(extra) = spec.get("extra").and_then(Value::as_object) {
            for (k, v) in extra {
                receipt.insert(k.clone(), v.clone());
            }
        }
        let is_old = spec.get("old").and_then(Value::as_bool).unwrap_or(false);
        let asked = env::var("PSIV_GATE_RECEIPT").ok().filter(|v| !v.is_empty());
        let out_dir = match (is_old, asked) {
            (false, Some(dir)) => PathBuf::from(dir),
            _ => {
                let stamp = format_utc(SystemTime::now()).replace(['-', ':'], "");
                cwd.join("build/gate")
                    .join(format!("{stamp}-{}", &head[..7]))
            }
        };
        fs::create_dir_all(&out_dir).unwrap();
        fs::write(
            out_dir.join("receipt.json"),
            Value::Object(receipt).to_string(),
        )
        .unwrap();
    }
    if spec
        .get("fill_stdout_pipe")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        && let Ok(fd) = rustix_open(
            "/proc/self/fd/1",
            OFlags::WRONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )
    {
        let chunk = [b'x'; 4096];
        loop {
            match rustix_write(&fd, &chunk) {
                Ok(0) | Err(RustixErrno::AGAIN | RustixErrno::PIPE) => break,
                Err(RustixErrno::INTR) => continue,
                Ok(_) => continue,
                Err(_) => break,
            }
        }
        // Top off any partial page left below 4 KiB so the very next byte blocks.
        let one = [b'x'; 1];
        loop {
            match rustix_write(&fd, &one) {
                Ok(0) | Err(RustixErrno::AGAIN | RustixErrno::PIPE) => break,
                Err(RustixErrno::INTR) => continue,
                Ok(_) => continue,
                Err(_) => break,
            }
        }
    }
    if let Some(ended) = spec.get("ended").and_then(Value::as_str) {
        atomic_write(Path::new(ended), "1");
    }
    spec.get("exit").and_then(Value::as_i64).unwrap_or(0) as i32
}

fn run_argv_dump(args: &[String]) -> i32 {
    fs::write(&args[0], json!(&args[1..]).to_string()).unwrap();
    0
}

fn run_leave_orphans(args: &[String]) -> i32 {
    #[expect(
        clippy::zombie_processes,
        reason = "orphan sleeper stays running so scope teardown is tested"
    )]
    let orphan = spawn_sleep_helper();
    atomic_write(Path::new(&args[0]), &orphan.id().to_string());
    spawn_detached_sleep_helper(Path::new(&args[1]));
    0
}

fn run_live_unit_caller(args: &[String]) -> i32 {
    // args: [result_json, psiv_gate_exe, repo_dir, gate_dir, head_sha, summary_md, fake_gate_sh, spec_json, tag]
    let result_path = Path::new(&args[0]);
    let psiv_gate_exe = &args[1];
    let repo_dir = Path::new(&args[2]);
    let gate_dir = &args[3];
    let head = &args[4];
    let summary_md = &args[5];
    let fake_gate_sh = &args[6];
    let spec_json = &args[7];
    let tag = &args[8];

    let cgroup = fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
    let unit = cgroup
        .lines()
        .find_map(|line| {
            let rest = line.strip_prefix("0::")?;
            let parts: Vec<&str> = rest.split('/').collect();
            let (&last, parents) = parts.split_last()?;
            (parents
                .iter()
                .any(|p| p.starts_with("user@") && p.ends_with(".service"))
                && (last.ends_with(".service") || last.ends_with(".scope")))
            .then(|| last.to_owned())
        })
        .unwrap_or_default();

    let step = Command::new(psiv_gate_exe)
        .args([
            "pr-gate",
            gate_dir,
            head,
            "--summary",
            summary_md,
            "--",
            fake_gate_sh,
            spec_json,
        ])
        .current_dir(repo_dir)
        .env_clear()
        .envs(clean_helper_env())
        .output()
        .expect("run psiv-gate pr-gate inside escaped unit");

    let raw = Command::new("systemd-run")
        .args([
            "--user",
            "--scope",
            "--quiet",
            "--collect",
            &format!("--unit={tag}-raw.scope"),
            &format!("--property=BindsTo={unit}"),
            "--",
            "true",
        ])
        .env_clear()
        .envs(clean_helper_env())
        .output()
        .expect("run negative control systemd-run");

    let report = json!({
        "unit": unit,
        "step_code": step.status.code().unwrap_or(-1),
        "step_out": String::from_utf8_lossy(&step.stdout),
        "step_err": String::from_utf8_lossy(&step.stderr),
        "raw_code": raw.status.code().unwrap_or(-1),
        "raw_err": String::from_utf8_lossy(&raw.stderr),
    });
    atomic_write(result_path, &report.to_string());
    0
}
