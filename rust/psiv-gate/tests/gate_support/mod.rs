//! Shared reusable fixtures, stand-in toolchain/lane executables, and
//! self-spawned process helpers for `psiv-gate gate` integration tests.
#![allow(
    dead_code,
    reason = "shared across separate gate integration test crates"
)]

use nix::fcntl::{FcntlArg, FdFlag, fcntl};
use nix::sys::signal::Signal;
use nix::unistd::{Pid, setpgid, setsid};
use psiv_testkit::{TempDir, scratch_dir};
use std::env;
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{BufRead, BufReader, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::Duration;

pub const EXE: &str = env!("CARGO_BIN_EXE_psiv-gate");
pub const TIMEOUT: Duration = Duration::from_secs(15);
pub const ESCAPES: [&str; 6] = [
    "grouped",
    "timed",
    "session",
    "orphan",
    "zombie",
    "zombie-child",
];

pub fn helper(env_key: &str) -> Command {
    let mut cmd = Command::new(env::current_exe().unwrap());
    cmd.args(["--exact", "child", "--nocapture"])
        .env_remove(env_key);
    cmd
}

pub fn run_child_mode(env_key: &str) {
    let Ok(mode) = env::var(env_key) else {
        return;
    };
    let mut zombie = None;
    match mode.as_str() {
        "hold-ex" | "hold-sh" => {
            let lock_path = env::var("LOCK_PATH").unwrap();
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(&lock_path)
                .unwrap();
            if mode == "hold-ex" {
                file.lock().unwrap();
            } else {
                file.lock_shared().unwrap();
            }
            println!("held");
            let mut line = String::new();
            let _ = std::io::stdin().read_line(&mut line);
            return;
        }
        "old-gate" => {
            let gate_path = env::var("GATE_LOCK").unwrap();
            let heavy_path = env::var("HEAVY_LOCK").unwrap();
            let gate = OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(&gate_path)
                .unwrap();
            gate.lock().unwrap();
            println!("gate");
            let mut line = String::new();
            let _ = std::io::stdin().read_line(&mut line);
            let heavy = OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(&heavy_path)
                .unwrap();
            heavy.lock().unwrap();
            println!("ran");
            return;
        }
        "nested-parent" => {
            let lock_path = env::var("LOCK_PATH").unwrap();
            let lock_mode = env::var("LOCK_MODE").unwrap();
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(&lock_path)
                .unwrap();
            let _unrelated = if let Ok(unrelated_path) = env::var("UNRELATED_LOCK_PATH") {
                let other = OpenOptions::new()
                    .read(true)
                    .write(true)
                    .create(true)
                    .truncate(false)
                    .open(&unrelated_path)
                    .unwrap();
                other.lock().unwrap();
                Some(other)
            } else {
                None
            };
            match lock_mode.as_str() {
                "ex" => file.lock().unwrap(),
                "sh" => file.lock_shared().unwrap(),
                "none" => (),
                other => panic!("unknown LOCK_MODE {other}"),
            }
            let args: Vec<String> = env::var("GATE_ARGS")
                .unwrap_or_default()
                .split_whitespace()
                .map(str::to_owned)
                .collect();
            let mut cmd = Command::new(EXE);
            cmd.arg("gate").args(&args);
            if let Ok(held) = env::var("SET_HELD") {
                cmd.env("PSIV_HEAVY_LOCK_HELD", held);
            } else {
                cmd.env_remove("PSIV_HEAVY_LOCK_HELD");
            }
            if let Ok(class) = env::var("SET_CLASS") {
                cmd.env("PSIV_HEAVY_LOCK_CLASS", class);
            } else {
                cmd.env_remove("PSIV_HEAVY_LOCK_CLASS");
            }
            let out = cmd.output().unwrap();
            // Keep parent lock held while verifying it stayed held across child execution.
            if lock_mode == "ex" {
                let probe = File::open(&lock_path).unwrap();
                assert!(matches!(
                    probe.try_lock_shared(),
                    Err(TryLockError::WouldBlock)
                ));
            }
            let _ = std::io::stdout().write_all(&out.stdout);
            let _ = std::io::stderr().write_all(&out.stderr);
            std::process::exit(out.status.code().unwrap_or(1));
        }
        "inherit-fd-exec" => {
            let foreign = File::create("foreign.fd").unwrap();
            if env::var("LOCK_FOREIGN").as_deref() == Ok("1") {
                foreign.try_lock().unwrap();
            }
            fcntl(foreign.as_raw_fd(), FcntlArg::F_SETFD(FdFlag::empty())).unwrap();
            let args: Vec<String> = env::var("GATE_ARGS")
                .unwrap_or_default()
                .split_whitespace()
                .map(str::to_owned)
                .collect();
            let err = Command::new(EXE).arg("gate").args(&args).exec();
            panic!("exec failed: {err}");
        }
        "self-locked-exec" => {
            let lock_path = env::var("LOCK_PATH").unwrap();
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(&lock_path)
                .unwrap();
            file.lock().unwrap();
            fcntl(file.as_raw_fd(), FcntlArg::F_SETFD(FdFlag::empty())).unwrap();
            let args: Vec<String> = env::var("GATE_ARGS")
                .unwrap_or_default()
                .split_whitespace()
                .map(str::to_owned)
                .collect();
            let mut cmd = Command::new(EXE);
            cmd.arg("gate").args(&args);
            if let Ok(held) = env::var("SET_HELD") {
                cmd.env("PSIV_HEAVY_LOCK_HELD", held);
            } else {
                cmd.env_remove("PSIV_HEAVY_LOCK_HELD");
            }
            if let Ok(class) = env::var("SET_CLASS") {
                cmd.env("PSIV_HEAVY_LOCK_CLASS", class);
            } else {
                cmd.env_remove("PSIV_HEAVY_LOCK_CLASS");
            }
            let err = cmd.exec();
            panic!("exec failed: {err}");
        }
        "timed" => {
            setpgid(Pid::from_raw(0), Pid::from_raw(0)).unwrap();
        }
        "session" => {
            setsid().unwrap();
        }
        "orphaner" => {
            let orphan = helper(env_key).env(env_key, "orphan").spawn().unwrap();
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
        _ => panic!("unknown test helper {mode}"),
    }
    fs::write(format!("{mode}.pid"), format!("{}\n", std::process::id())).unwrap();
    thread::sleep(Duration::from_secs(30));
    fs::write("woke", mode).unwrap();
    if let Some(mut child) = zombie {
        child.wait().unwrap();
    }
}

pub fn script(dir: &Path, name: &str, text: &str) {
    let path = dir.join(name);
    fs::write(&path, format!("#!/bin/sh\n{text}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

pub fn git_cmd(root: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

pub fn init_git_repo(root: &Path) -> String {
    git_cmd(root, &["init", "-q"]);
    git_cmd(root, &["config", "user.email", "gate@example.invalid"]);
    git_cmd(root, &["config", "user.name", "gate test"]);
    git_cmd(root, &["config", "commit.gpgsign", "false"]);
    fs::write(
        root.join(".gitignore"),
        "build/\nbin/\nout/\norder\nforeign.fd\n",
    )
    .unwrap();
    fs::write(root.join("README.md"), "# throwaway repo\n").unwrap();
    git_cmd(root, &["add", "-A"]);
    git_cmd(root, &["commit", "-q", "-m", "init"]);
    git_cmd(root, &["rev-parse", "HEAD"])
}

pub fn path_with_bin(bin: &Path) -> OsString {
    env::join_paths(
        std::iter::once(bin.to_path_buf())
            .chain(env::split_paths(&env::var_os("PATH").unwrap_or_default())),
    )
    .unwrap()
}

pub fn fixture_with_bin(prefix: &str) -> (TempDir, PathBuf) {
    let dir = scratch_dir(prefix);
    let bin = dir.join("bin");
    fs::create_dir(&bin).unwrap();
    script(
        &bin,
        "python3",
        r#"
if test "$1" = --version; then
    exit 0
fi
echo suite >> order
test "$PYTHONPATH" = . || exit 99
echo "Ran 2 tests in 0.000s" >&2
echo "OK (skipped=1)" >&2
"#,
    );
    script(
        &bin,
        "cargo",
        r#"
subcmd="$1"
if test "$subcmd" = --version || test "$2" = --version; then
    exit 0
fi
test -z "${PROJ_WAIT_DIR+x}" || exit 99
test -z "${PSIV_GATE_RECEIPT+x}" || exit 98
echo "jobs=$CARGO_BUILD_JOBS threads=$RUST_TEST_THREADS class=$PSIV_HEAVY_LOCK_CLASS slots=$PSIV_HEAVY_LOCK_SLOTS held=$PSIV_HEAVY_LOCK_HELD bin=$PSIV_GATE_BINARY"
for f in /proc/$$/fd/*; do
    for private in "$PSIV_HEAVY_LOCK_HELD" build/gate/.lock foreign.fd; do
        if test -e "$private" && test "$f" -ef "$private"; then echo "leaked $private"; exit 96; fi
    done
done
if test "$subcmd" = run; then
    target=""
    pkg=""
    prev=""
    for arg in "$@"; do
        if test "$prev" = --target-dir; then target="$arg"; fi
        if test "$prev" = -p; then pkg="$arg"; fi
        prev="$arg"
    done
    case "$pkg" in
        psiv-check)
            test "$target" = "${CARGO_TARGET_DIR:-rust/target}/psiv-check" || exit 97
            echo run >> order
            ;;
        psiv-native-verify)
            test -z "$target" || exit 95
            test "$PSIV_CAPTURE_SLOTS" = 4 || exit 94
            echo certify >> order
            ;;
        *)
            echo "$subcmd" >> order
            ;;
    esac
else
    echo "$subcmd" >> order
fi
if test "$subcmd" = test; then
    echo "test result: ok. 2 passed; 0 failed; 1 ignored;" >&2
fi
if test "$subcmd" = "$FAIL"; then echo "failed on purpose" >&2; exit 4; fi
exit 0
"#,
    );
    (dir, bin)
}

pub fn scrub_gate_env(cmd: &mut Command) {
    cmd.env_remove("PSIV_HEAVY_LOCK")
        .env_remove("PSIV_HEAVY_LOCK_HELD")
        .env_remove("PSIV_HEAVY_LOCK_CLASS")
        .env_remove("PSIV_HEAVY_LOCK_SLOTS")
        .env_remove("PSIV_LOCK_PRIORITY")
        .env_remove("PSIV_CAPTURE_SLOTS")
        .env_remove("PSIV_LOCK_UNITS")
        .env_remove("PSIV_GATE_RECEIPT")
        .env_remove("PSIV_GATE_BINARY")
        .env_remove("PROJ_WAIT_DIR")
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("FAIL");
}

pub fn gate_cmd(root: &Path, bin: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new(EXE);
    cmd.current_dir(root)
        .arg("gate")
        .args(args)
        .env("PATH", path_with_bin(bin))
        .env("TEST_EXE", env::current_exe().unwrap())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    scrub_gate_env(&mut cmd);
    cmd
}

pub fn read_until_line(reader: &mut BufReader<std::process::ChildStdout>, expected: &str) {
    let mut line = String::new();
    loop {
        line.clear();
        let n = reader.read_line(&mut line).unwrap();
        assert_ne!(n, 0, "helper exited before emitting {expected:?}");
        if line.trim() == expected {
            return;
        }
    }
}

pub fn spawn_holder(env_key: &str, path: &Path, mode: &str) -> Child {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let mut child = helper(env_key)
        .env(env_key, mode)
        .env("LOCK_PATH", path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    read_until_line(&mut reader, "held");
    child.stdout = Some(reader.into_inner());
    child
}

pub fn stop_holder(mut child: Child) {
    drop(child.stdin.take());
    let status = child.wait().unwrap();
    assert!(status.success(), "{status:?}");
}

pub fn assert_unlocked(path: &Path) {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .unwrap();
    file.try_lock().expect("lock should be released");
    // A concurrent fork could keep a copy open until its exec.
    file.unlock().expect("release probe before the next gate");
}

pub fn assert_locked(path: &Path) {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .unwrap();
    assert!(matches!(
        file.try_lock_shared(),
        Err(TryLockError::WouldBlock)
    ));
}

pub fn published_pid(path: &Path) -> Option<i32> {
    let text = fs::read_to_string(path).ok()?;
    let digits = text.strip_suffix('\n')?;
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok().filter(|&v| v > 0)
}
