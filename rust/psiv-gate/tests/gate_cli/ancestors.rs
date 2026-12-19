//! Exercise gate nesting through public commands while the outer owner is alive.

use super::{
    EXE, TIMEOUT, assert_locked, assert_unlocked, fixture_with_bin, init_git_repo, path_with_bin,
    script, scrub_gate_env,
};
use nix::sys::signal::{Signal, kill};
use nix::sys::stat::Mode;
use nix::unistd::{Pid, mkfifo};
use psiv_gate::admission::{
    CLASS_FILE_KIND, DEFAULT_CAPTURE_SLOTS, LockClass, MAX_CLASS_UNITS, UNIT_FILE_KIND,
    numbered_path,
};
use psiv_gate::flock::{LockMode, held_by_pid};
use rustix::event::{PollFd, PollFlags, poll};
use serde_json::{Value, json};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{Read, Write};
use std::os::fd::AsFd;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

// The driver writes only one reply per request. Each lane reports its PID
// on a separate FIFO because the gate redirects lane output into the receipt.
const DRIVER: &str = r#"
printf '%s|%s|%s\n' "$PSIV_HEAVY_LOCK_HELD" "$PSIV_HEAVY_LOCK_CLASS" "$PSIV_HEAVY_LOCK_SLOTS"
while IFS= read -r mode; do
    export PSIV_GATE_RECEIPT="build/$mode" PROJ_WAIT_DIR="$PWD/out/waits"
    set -- "$GATE_BIN" gate --fast --wait
    case "$mode" in
      nested) set -- "$GATE_BIN" lock run --class exclusive -- "$@" ;;
      forged) export PSIV_HEAVY_LOCK_CLASS=exclusive ;;
    esac
    "$@" </dev/null >"out/$mode.out" 2>"out/$mode.err" &
    pid=$!
    printf '%s\n' "$pid"
    wait "$pid"
    printf '%s\n' "$?"
done
"#;

fn reply(pipe: &mut (impl Read + AsFd)) -> String {
    let deadline = Instant::now() + TIMEOUT;
    let mut line = Vec::new();
    loop {
        let timeout = deadline
            .saturating_duration_since(Instant::now())
            .try_into()
            .unwrap();
        let mut fds = [PollFd::new(&*pipe, PollFlags::IN)];
        assert_ne!(
            poll(&mut fds, Some(&timeout)).unwrap(),
            0,
            "holder timed out"
        );
        let mut byte = [0];
        pipe.read_exact(&mut byte).expect("holder closed its pipe");
        if byte[0] == b'\n' {
            return String::from_utf8(line).unwrap();
        }
        line.push(byte[0]);
    }
}

fn fifo(path: &Path) -> File {
    mkfifo(path, Mode::S_IRUSR | Mode::S_IWUSR).unwrap();
    // Linux permits opening both ends without waiting for the lane.
    OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .unwrap()
}

struct Holder {
    child: Child,
    out: PathBuf,
    entered: File,
    release: File,
}

impl Holder {
    fn start(dir: &Path, bin: &Path, class: LockClass, heavy: &Path) -> Self {
        let out = dir.join("out");
        fs::create_dir_all(out.join("waits")).unwrap();
        let entered = fifo(&out.join("entered"));
        let release = fifo(&out.join("release"));
        let mut cmd = Command::new(EXE);
        scrub_gate_env(&mut cmd);
        if class == LockClass::Build {
            cmd.env("PSIV_LOCK_UNITS", MAX_CLASS_UNITS.to_string());
        }
        let child = cmd
            .current_dir(dir)
            .args([
                "lock",
                "run",
                "--class",
                &class.to_string(),
                "--",
                "sh",
                "-c",
                DRIVER,
            ])
            .env("PATH", path_with_bin(bin))
            .env("GATE_BIN", EXE)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut holder = Self {
            child,
            out,
            entered,
            release,
        };
        let slots = if class == LockClass::Exclusive {
            DEFAULT_CAPTURE_SLOTS
        } else {
            0
        };
        assert_eq!(
            holder.line(),
            format!("{}|{class}|{slots}", heavy.display())
        );
        holder
    }

    fn line(&mut self) -> String {
        reply(self.child.stdout.as_mut().unwrap())
    }

    fn start_gate(&mut self, mode: &str) -> u32 {
        writeln!(self.child.stdin.as_mut().unwrap(), "{mode}").unwrap();
        self.line().parse().unwrap()
    }

    fn completed(&mut self, mode: &str, expected: i32) -> String {
        let code = self.line();
        let out = fs::read_to_string(self.out.join(format!("{mode}.out"))).unwrap();
        let err = fs::read_to_string(self.out.join(format!("{mode}.err"))).unwrap();
        assert_eq!(code, expected.to_string(), "{out}\n{err}");
        assert_no_wait_activity(&out, &err, &self.out.join("waits"));
        err
    }

    fn finish(mut self) {
        drop(self.child.stdin.take());
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert!(status.success(), "{status}");
                return;
            }
            assert!(Instant::now() < deadline, "holder did not exit");
            thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Holder {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(Some(_))) {
            return;
        }
        let _ = writeln!(self.release, "release");
        drop(self.child.stdin.take());
        let _ = kill(Pid::from_raw(self.child.id() as i32), Signal::SIGTERM);
        let deadline = Instant::now() + TIMEOUT;
        while Instant::now() < deadline {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn canonical_heavy(dir: &Path) -> PathBuf {
    fs::create_dir_all(dir.join("build")).unwrap();
    fs::canonicalize(dir.join("build"))
        .unwrap()
        .join("continuation-heavy.lock")
}

fn assert_shared_locked(path: &Path) {
    let probe = OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .unwrap();
    assert!(
        matches!(probe.try_lock(), Err(TryLockError::WouldBlock)),
        "expected {} to reject exclusive flock",
        path.display()
    );
    probe
        .try_lock_shared()
        .expect("expected shared lock to allow another shared flock");
    probe.unlock().unwrap();
}

fn assert_pid_lock_mode(pid: u32, path: &Path, expected: LockMode) {
    let held = held_by_pid(pid, path).unwrap();
    assert!(
        held.iter().any(|lock| lock.mode == expected)
            && held.iter().all(|lock| lock.mode == expected),
        "expected pid {pid} to hold {expected:?} on {}, got {held:?}",
        path.display()
    );
}

fn assert_no_lock_held_by(pid: u32, path: &Path) {
    let held = held_by_pid(pid, path).unwrap();
    assert!(
        held.is_empty(),
        "expected pid {pid} to hold no lock on {}, got {held:?}",
        path.display()
    );
}

fn assert_no_wait_activity(out: &str, err: &str, waits: &Path) {
    assert!(
        !out.contains("waiting for "),
        "unexpected wait stdout: {out}"
    );
    assert!(
        !err.contains("waiting for "),
        "unexpected wait stderr: {err}"
    );
    assert!(
        fs::read_dir(waits).unwrap().next().is_none(),
        "expected {} to stay empty",
        waits.display()
    );
}

fn assert_fast_exclusive_receipt(dir: &Path, receipt_rel: &str, head: &str, heavy: &Path) {
    let receipt_dir = dir.join(receipt_rel);
    let receipt: Value =
        serde_json::from_str(&fs::read_to_string(receipt_dir.join("receipt.json")).unwrap())
            .unwrap();
    assert_eq!(receipt["tier"], "fast");
    assert_eq!(receipt["exit_code"], 0);
    assert_eq!(receipt["heavy_lock_class"], "exclusive");
    assert_eq!(receipt["candidate_sha"], head);
    assert_eq!(receipt["dirty"], false);
    assert_eq!(receipt["dirty_paths"], json!([]));
    assert_eq!(receipt["receipt_dir"], receipt_rel);

    let expected_bin = fs::canonicalize(EXE).unwrap();
    let expected_marker = format!(
        "class=exclusive slots={DEFAULT_CAPTURE_SLOTS} held={} bin={}",
        heavy.display(),
        expected_bin.display()
    );
    let log = fs::read_to_string(receipt_dir.join("01-cargo-run.log")).unwrap();
    assert!(log.contains(&expected_marker), "{log}");
}

#[test]
fn exclusive_ancestor_and_doubly_nested_lock_run_admit_gate_without_blocking() {
    let (dir, bin) = fixture_with_bin();
    let head = init_git_repo(&dir);
    let heavy = canonical_heavy(&dir);
    let gate_lock = dir.join("build/gate/.lock");
    fs::rename(bin.join("cargo"), bin.join("real-cargo")).unwrap();
    script(
        &bin,
        "cargo",
        r#"
if test "$1" = test && test "$2" != --version; then
    printf '%s\n' "$$" > out/entered
    IFS= read -r _ < out/release
fi
exec real-cargo "$@"
"#,
    );
    let mut holder = Holder::start(&dir, &bin, LockClass::Exclusive, &heavy);
    let owner = holder.child.id();
    let check_owner = || {
        assert_locked(&heavy);
        assert_pid_lock_mode(owner, &heavy, LockMode::Write);
    };
    check_owner();
    for mode in ["direct", "nested"] {
        let runner = holder.start_gate(mode);
        let lane = reply(&mut holder.entered).parse().unwrap();
        check_owner();
        assert_locked(&gate_lock);
        assert_no_lock_held_by(runner, &heavy);
        assert_no_lock_held_by(lane, &heavy);
        assert_no_lock_held_by(lane, &gate_lock);
        if mode == "direct" {
            assert_pid_lock_mode(runner, &gate_lock, LockMode::Write);
        } else {
            assert_no_lock_held_by(runner, &gate_lock);
        }
        writeln!(holder.release, "release").unwrap();
        holder.completed(mode, 0);
        check_owner();
        assert_unlocked(&gate_lock);
        assert_fast_exclusive_receipt(&dir, &format!("build/{mode}"), &head, &heavy);
    }
    holder.finish();
    assert_unlocked(&gate_lock);
    assert_unlocked(&heavy);
}

fn refuse_narrow(class: LockClass, mode: &str, message: &str) {
    let (dir, bin) = fixture_with_bin();
    init_git_repo(&dir);
    let heavy = canonical_heavy(&dir);
    let gate_lock = dir.join("build/gate/.lock");
    let (kind, count) = if class == LockClass::Build {
        (UNIT_FILE_KIND, class.units_per_holder().unwrap())
    } else {
        (CLASS_FILE_KIND, 1)
    };
    let sidecars: Vec<_> = (0..count).map(|i| numbered_path(&heavy, kind, i)).collect();
    let mut holder = Holder::start(&dir, &bin, class, &heavy);
    let owner = holder.child.id();
    let check_owner = || {
        assert_shared_locked(&heavy);
        assert_pid_lock_mode(owner, &heavy, LockMode::Read);
        for path in &sidecars {
            assert_locked(path);
        }
    };
    check_owner();
    holder.start_gate(mode);
    let err = holder.completed(mode, 2);
    assert!(err.contains(message), "{err}");
    assert!(!dir.join("order").exists());
    assert!(!dir.join("build").join(mode).exists());
    check_owner();
    if gate_lock.exists() {
        assert_unlocked(&gate_lock);
    }
    holder.finish();
    if gate_lock.exists() {
        assert_unlocked(&gate_lock);
    }
    assert_unlocked(&heavy);
    for path in &sidecars {
        assert_unlocked(path);
    }
}

#[test]
fn honestly_marked_narrow_class_ancestor_refuses_gate_early_without_blocking() {
    refuse_narrow(
        LockClass::Python,
        "narrow",
        "an exclusive run was started under a python-class holder",
    );
}

#[test]
fn build_ancestor_forging_exclusive_class_refuses_gate_early_without_blocking() {
    refuse_narrow(
        LockClass::Build,
        "forged",
        "without an exclusive ancestor lock",
    );
}
