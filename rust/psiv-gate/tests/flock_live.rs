//! Live Linux kernel `flock(2)` ownership, wrapper, orphan, waiter, and
//! ancestor detection integration tests for `psiv_gate::flock`.
//!
//! Uses self-spawned helper processes (as in `tests/gate.rs` and
//! `tests/tree_rss.rs`) so inheritable descriptors and process reparenting
//! stay completely isolated from the parallel test runner.

#![cfg(target_os = "linux")]
#![forbid(unsafe_code)]

use std::collections::BTreeSet;
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader};
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use nix::fcntl::{FcntlArg, FdFlag, fcntl};
use psiv_gate::flock::{
    AncestorScope, DeviceId, LockMode, LockSource, PROC_LOCKS_PATH, ProcEnv, ProcLocksRead,
    ancestor_holders, ancestor_pids, cmdline, fdinfo_locks, file_devices, held_here, held_locks,
    lock_devices, parse_lock_lines, parse_waiter_lines, process_age, raw_flock_parent,
};
use psiv_gate::procfs::{PROC_ROOT, clock_ticks_per_second};
use psiv_testkit::scratch_dir;
use serde_json::{Value, json};

const HELPER_ENV: &str = "PSIV_FLOCK_TEST_HELPER";
const LOCK_ENV: &str = "PSIV_FLOCK_TEST_LOCK";
const ALIAS_ENV: &str = "PSIV_FLOCK_TEST_ALIAS";
const MODE_ENV: &str = "PSIV_FLOCK_TEST_MODE";
const INHERITED_FD_ENV: &str = "PSIV_FLOCK_TEST_INHERITED_FD";
const DEAD_PARENT_ENV: &str = "PSIV_FLOCK_TEST_DEAD_PARENT";
const OUT_ENV: &str = "PSIV_FLOCK_TEST_OUT";

const FOREIGN: DeviceId = DeviceId::new(0xfe, 0xfe);
const UNSEEN_PID: u32 = 4_194_000;
const TIMEOUT: Duration = Duration::from_secs(20);

fn helper_cmd(role: &str) -> Command {
    let mut cmd = Command::new(env::current_exe().unwrap());
    cmd.args(["--exact", "helper", "--nocapture"])
        .env(HELPER_ENV, role);
    cmd
}

fn make_inheritable(file: &File) {
    fcntl(file.as_raw_fd(), FcntlArg::F_SETFD(FdFlag::empty())).unwrap();
}

fn open_and_lock(path: &Path, shared: bool) -> File {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .unwrap();
    if shared {
        file.try_lock_shared().unwrap();
    } else {
        file.try_lock().unwrap();
    }
    file
}

// Read the actual kernel field independently of the parser under test.
// In a child PID namespace Linux prints zero once the acquirer is reaped.
// In the initial namespace it can still print the saved PID.
fn orphan_acquirer(dead_parent: u32) -> Option<u32> {
    let deadline = Instant::now() + TIMEOUT;
    let proc = Path::new("/proc").join(dead_parent.to_string());
    while proc.try_exists().unwrap() {
        assert!(
            Instant::now() < deadline,
            "parent {dead_parent} was never reaped"
        );
        thread::sleep(Duration::from_millis(10));
    }
    let parents = ancestor_pids(std::process::id(), AncestorScope::ExcludeSelf).unwrap();
    assert!(!parents.contains(&dead_parent));
    let fd: i32 = env::var(INHERITED_FD_ENV).unwrap().parse().unwrap();
    let raw = fs::read_to_string(format!("/proc/self/fdinfo/{fd}")).unwrap();
    let line = raw.lines().find_map(|s| s.strip_prefix("lock:")).unwrap();
    let pid: u32 = line
        .split_ascii_whitespace()
        .nth(4)
        .unwrap()
        .parse()
        .unwrap();
    assert!(pid == 0 || pid == dead_parent, "{line}");
    (pid != 0).then_some(pid)
}

fn read_tagged_line(child: &mut Child, prefix: &str) -> String {
    let stdout = child.stdout.as_mut().expect("piped stdout");
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    loop {
        line.clear();
        let n = reader.read_line(&mut line).unwrap();
        assert!(n > 0, "helper closed stdout before {prefix:?}");
        let trimmed = line.trim();
        if trimmed.starts_with(prefix) {
            return trimmed.to_owned();
        }
    }
}

fn parse_json_line(stdout: &[u8]) -> Value {
    let text = String::from_utf8_lossy(stdout);
    let line = text
        .lines()
        .find(|l| l.starts_with('{'))
        .unwrap_or_else(|| panic!("expected JSON line in helper stdout, got:\n{text}"));
    serde_json::from_str(line).unwrap()
}

struct ChildGuard(Option<Child>);

impl ChildGuard {
    fn new(child: Child) -> Self {
        Self(Some(child))
    }

    fn as_mut(&mut self) -> &mut Child {
        self.0.as_mut().unwrap()
    }

    fn id(&self) -> u32 {
        self.0.as_ref().unwrap().id()
    }

    fn release(mut self) {
        if let Some(mut child) = self.0.take() {
            drop(child.stdin.take());
            let _ = child.wait();
        }
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Dispatcher for spawned live-flock helper processes. Does nothing when
/// invoked directly by `cargo test`.
#[test]
fn helper() {
    let Ok(role) = env::var(HELPER_ENV) else {
        return;
    };
    match role.as_str() {
        "hold_until_eof" => {
            let lock = PathBuf::from(env::var_os(LOCK_ENV).unwrap());
            let shared = env::var(MODE_ENV).as_deref() == Ok("shared");
            let mut held = vec![open_and_lock(&lock, shared)];
            if let Some(extra) = env::var_os(ALIAS_ENV) {
                for path in env::split_paths(&extra) {
                    held.push(open_and_lock(&path, true));
                }
            }
            println!("held {}", std::process::id());
            let mut buf = String::new();
            let _ = std::io::stdin().read_line(&mut buf);
            drop(held);
            std::process::exit(0);
        }
        "block_until_lock" => {
            let lock = PathBuf::from(env::var_os(LOCK_ENV).unwrap());
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(&lock)
                .unwrap();
            println!("blocking {}", std::process::id());
            file.lock().unwrap();
            println!("acquired {}", std::process::id());
            std::process::exit(0);
        }
        "probe_self" => {
            let lock = PathBuf::from(env::var_os(LOCK_ENV).unwrap());
            let report = json!({
                "pid": std::process::id(),
                "held_here": held_here(&lock).unwrap(),
                "include_self": ancestor_holders(&lock, std::process::id(), AncestorScope::IncludeSelf)
                    .unwrap()
                    .into_iter()
                    .map(|h| json!({
                        "pid": h.pid,
                        "lock_pid": h.lock_pid,
                        "write": h.mode.is_write(),
                        "source": format!("{:?}", h.source),
                    }))
                    .collect::<Vec<_>>(),
                "exclude_self": ancestor_holders(&lock, std::process::id(), AncestorScope::ExcludeSelf)
                    .unwrap()
                    .into_iter()
                    .map(|h| json!({
                        "pid": h.pid,
                        "lock_pid": h.lock_pid,
                        "write": h.mode.is_write(),
                        "source": format!("{:?}", h.source),
                    }))
                    .collect::<Vec<_>>(),
            });
            println!("{report}");
            std::process::exit(0);
        }
        "parent_wrapper" => {
            let lock = PathBuf::from(env::var_os(LOCK_ENV).unwrap());
            let target = env::var_os(ALIAS_ENV)
                .map(PathBuf::from)
                .unwrap_or_else(|| lock.clone());
            let mode = env::var(MODE_ENV).unwrap_or_else(|_| "cloexec_ex".to_owned());
            let shared = mode.ends_with("_sh");
            let inheritable = mode.starts_with("inheritable_");
            let multi_level = mode.starts_with("grandparent_");
            let file = open_and_lock(&target, shared);
            if inheritable {
                make_inheritable(&file);
            }
            let next_role = if multi_level {
                "middle_wrapper"
            } else {
                "probe_self"
            };
            let out = helper_cmd(next_role)
                .env(LOCK_ENV, &lock)
                .env_remove(ALIAS_ENV)
                .env_remove(MODE_ENV)
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
            let mut parsed = parse_json_line(&out.stdout);
            parsed["wrapper_pid"] = json!(std::process::id());
            println!("{parsed}");
            drop(file);
            std::process::exit(0);
        }
        "middle_wrapper" => {
            let lock = PathBuf::from(env::var_os(LOCK_ENV).unwrap());
            let out = helper_cmd("probe_self")
                .env(LOCK_ENV, &lock)
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
            let mut parsed = parse_json_line(&out.stdout);
            parsed["middle_pid"] = json!(std::process::id());
            println!("{parsed}");
            std::process::exit(0);
        }
        "orphan_self_spawner" => {
            let lock = PathBuf::from(env::var_os(LOCK_ENV).unwrap());
            let out_path = PathBuf::from(env::var_os(OUT_ENV).unwrap());
            let file = open_and_lock(&lock, false);
            make_inheritable(&file);
            let _child = helper_cmd("orphan_self_child")
                .env(LOCK_ENV, &lock)
                .env(OUT_ENV, &out_path)
                .env(INHERITED_FD_ENV, file.as_raw_fd().to_string())
                .env(DEAD_PARENT_ENV, std::process::id().to_string())
                .spawn()
                .unwrap();
            // Exit immediately so the child becomes a real kernel orphan still holding `file`.
            std::process::exit(0);
        }
        "orphan_self_child" => {
            let lock = PathBuf::from(env::var_os(LOCK_ENV).unwrap());
            let out_path = PathBuf::from(env::var_os(OUT_ENV).unwrap());
            let dead_parent: u32 = env::var(DEAD_PARENT_ENV).unwrap().parse().unwrap();
            let expected = orphan_acquirer(dead_parent);
            let my_pid = std::process::id();
            let fd_locks = fdinfo_locks(&lock).unwrap();
            let all_locks = held_locks(&lock, ProcLocksRead::Always).unwrap();
            let report = json!({
                "child_pid": my_pid,
                "dead_parent": dead_parent,
                "reported_acquirer": expected,
                "held_here": held_here(&lock).unwrap(),
                "fdinfo": fd_locks.iter().map(|h| json!({
                    "pid": h.pid, "lock_pid": h.lock_pid, "write": h.mode.is_write(),
                    "source": format!("{:?}", h.source),
                })).collect::<Vec<_>>(),
                "held_locks": all_locks.iter().map(|h| json!({
                    "pid": h.pid, "lock_pid": h.lock_pid, "write": h.mode.is_write(),
                    "source": format!("{:?}", h.source),
                })).collect::<Vec<_>>(),
            });
            let tmp = out_path.with_extension("tmp");
            fs::write(&tmp, report.to_string()).unwrap();
            fs::rename(&tmp, &out_path).unwrap();
            std::process::exit(0);
        }
        "orphan_parent_spawner" => {
            let lock = PathBuf::from(env::var_os(LOCK_ENV).unwrap());
            let out_path = PathBuf::from(env::var_os(OUT_ENV).unwrap());
            let file = open_and_lock(&lock, false);
            make_inheritable(&file);
            let _child = helper_cmd("orphan_parent_middle")
                .env(LOCK_ENV, &lock)
                .env(OUT_ENV, &out_path)
                .env(INHERITED_FD_ENV, file.as_raw_fd().to_string())
                .env(DEAD_PARENT_ENV, std::process::id().to_string())
                .spawn()
                .unwrap();
            std::process::exit(0);
        }
        "orphan_parent_middle" => {
            let lock = PathBuf::from(env::var_os(LOCK_ENV).unwrap());
            let out_path = PathBuf::from(env::var_os(OUT_ENV).unwrap());
            let dead_gp: u32 = env::var(DEAD_PARENT_ENV).unwrap().parse().unwrap();
            let expected = orphan_acquirer(dead_gp);
            // Set CLOEXEC on every inherited fd >= 3 before spawning grandchild so the
            // grandchild does NOT inherit the locked fd; only this orphaned parent holds it.
            for entry in fs::read_dir("/proc/self/fd").unwrap().flatten() {
                if let Ok(fd) = entry.file_name().to_string_lossy().parse::<i32>()
                    && fd >= 3
                {
                    let _ = fcntl(fd, FcntlArg::F_SETFD(FdFlag::FD_CLOEXEC));
                }
            }
            let out = helper_cmd("probe_self")
                .env(LOCK_ENV, &lock)
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
            let mut report = parse_json_line(&out.stdout);
            report["orphan_parent_pid"] = json!(std::process::id());
            report["reported_acquirer"] = json!(expected);
            let tmp = out_path.with_extension("tmp");
            fs::write(&tmp, report.to_string()).unwrap();
            fs::rename(&tmp, &out_path).unwrap();
            std::process::exit(0);
        }
        "bind_mount_probe" => {
            let lock = PathBuf::from(env::var_os(LOCK_ENV).unwrap());
            let file = OpenOptions::new().read(true).open(&lock).unwrap();
            let unlocked = held_here(&lock).unwrap();
            file.try_lock_shared().unwrap();
            let locked = held_here(&lock).unwrap();
            let report = json!({
                "dir_dev": fs::metadata(lock.parent().unwrap()).unwrap().dev(),
                "file_dev": fs::metadata(&lock).unwrap().dev(),
                "unlocked": unlocked,
                "locked": locked,
            });
            println!("{report}");
            std::process::exit(0);
        }
        other => panic!("unknown helper role: {other}"),
    }
}

#[test]
fn live_held_here_covers_unlocked_shared_exclusive_hard_link_and_other_file() {
    let tmp = scratch_dir("flock-live-held-here");
    let lock = tmp.path().join("continuation-heavy.lock");
    let alias = tmp.path().join("alias");
    let other = tmp.path().join("other");

    assert!(!held_here(&lock).unwrap(), "nonexistent lock is not held");
    File::create(&lock).unwrap();
    fs::hard_link(&lock, &alias).unwrap();
    File::create(&other).unwrap();

    // Open descriptor alone holds nothing; lock on another file does not match.
    let unlocked = File::open(&lock).unwrap();
    let other_file = open_and_lock(&other, true);
    assert!(!held_here(&lock).unwrap());
    other_file.unlock().unwrap();
    drop(other_file);
    drop(unlocked);

    // Shared lock through hard link is detected. Explicit `unlock()` releases
    // the OFD immediately even if a sibling test thread is mid-fork before exec.
    let alias_handle = open_and_lock(&alias, true);
    assert!(held_here(&lock).unwrap());
    alias_handle.unlock().unwrap();
    drop(alias_handle);
    assert!(!held_here(&lock).unwrap());

    // Exclusive lock on lock itself is detected.
    let lock_handle = open_and_lock(&lock, false);
    assert!(held_here(&lock).unwrap());
    lock_handle.unlock().unwrap();
    drop(lock_handle);
    assert!(!held_here(&lock).unwrap());
}

#[test]
fn live_held_locks_fdinfo_siblings_page_race_recovery_and_read_policies() {
    let tmp = scratch_dir("flock-live-held-locks");
    let base = fs::canonicalize(tmp.path()).unwrap();
    let lock = base.join("continuation-heavy.lock");
    let unit0 = base.join("continuation-heavy.lock.unit0");
    let unit1 = base.join("continuation-heavy.lock.unit1");
    let capture0 = base.join("continuation-heavy.lock.capture0");

    let extra = env::join_paths([&unit0, &unit1, &capture0]).unwrap();
    let mut holder = ChildGuard::new(
        helper_cmd("hold_until_eof")
            .env(LOCK_ENV, &lock)
            .env(MODE_ENV, "shared")
            .env(ALIAS_ENV, extra)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let line = read_tagged_line(holder.as_mut(), "held ");
    assert_eq!(line, format!("held {}", holder.id()));

    let lock_ino = fs::metadata(&lock).unwrap().ino();
    let u0_ino = fs::metadata(&unit0).unwrap().ino();
    let u1_ino = fs::metadata(&unit1).unwrap().ino();
    let g0_ino = fs::metadata(&capture0).unwrap().ino();

    // Never policy sees lock + all sibling files through fdinfo alone.
    let never = held_locks(&lock, ProcLocksRead::Never).unwrap();
    let inodes: BTreeSet<u64> = never.iter().map(|h| h.inode).collect();
    for expected in [lock_ino, u0_ino, u1_ino, g0_ino] {
        assert!(
            inodes.contains(&expected),
            "missing inode {expected} in {never:?}"
        );
    }
    assert!(
        never
            .iter()
            .all(|h| h.pid == Some(holder.id()) && h.source == LockSource::Fdinfo)
    );

    // Fake /proc/locks drops unit1 (simulating #204 page-race), adds a foreign-device
    // lock on unit1's inode (#380), and adds UNSEEN_PID on the lock's own device.
    let dir_dev = DeviceId::from_raw_dev(fs::metadata(&base).unwrap().dev());
    assert_ne!(dir_dev, FOREIGN);
    let fake_locks = base.join("fake-proc-locks");
    fs::write(
        &fake_locks,
        format!(
            "1: FLOCK ADVISORY READ {} {}:{u0_ino} 0 EOF\n\
             2: FLOCK ADVISORY WRITE {UNSEEN_PID} {}:{u1_ino} 0 EOF\n\
             3: FLOCK ADVISORY WRITE {UNSEEN_PID} {}:{lock_ino} 0 EOF\n",
            holder.id(),
            dir_dev.to_hex_string(),
            FOREIGN.to_hex_string(),
            dir_dev.to_hex_string(),
        ),
    )
    .unwrap();

    // Negative control: parsing fake_locks alone misses unit1 (the foreign-device line is rejected).
    let dir_devices = lock_devices(&lock).unwrap();
    let from_fake_only = parse_lock_lines(&fs::read(&fake_locks).unwrap(), b"", Some(&dir_devices));
    assert!(!from_fake_only.iter().any(|r| r.inode == u1_ino));

    // Always policy recovers unit1 via fdinfo AND picks up UNSEEN_PID on lock_ino.
    let env_fake = ProcEnv::live().with_proc_locks(&fake_locks);
    let always = env_fake.held_locks(&lock, ProcLocksRead::Always).unwrap();
    assert!(
        always
            .iter()
            .any(|h| h.inode == u1_ino && h.pid == Some(holder.id()))
    );
    assert!(
        always
            .iter()
            .any(|h| h.inode == lock_ino && h.pid == Some(UNSEEN_PID) && h.mode == LockMode::Write)
    );
    assert!(
        !always
            .iter()
            .any(|h| h.inode == u1_ino && h.pid == Some(UNSEEN_PID)),
        "foreign device line on unit1 must be ignored"
    );

    // WhenUnseen skips reading /proc/locks because visible `holder` holds lock_ino:
    // neither UNSEEN_PID appears, nor does an unreadable proc_locks directory fail!
    let unseen = env_fake
        .held_locks(&lock, ProcLocksRead::WhenUnseen)
        .unwrap();
    assert!(!unseen.iter().any(|h| h.pid == Some(UNSEEN_PID)));
    let dir_as_locks = ProcEnv::live().with_proc_locks(&base);
    assert!(
        dir_as_locks
            .held_locks(&lock, ProcLocksRead::WhenUnseen)
            .is_ok()
    );
    assert!(
        dir_as_locks
            .held_locks(&lock, ProcLocksRead::Always)
            .is_err()
    );

    // After holder releases, fdinfo sees nobody -> WhenUnseen DOES read /proc/locks and sees UNSEEN_PID.
    holder.release();
    let after = env_fake
        .held_locks(&lock, ProcLocksRead::WhenUnseen)
        .unwrap();
    assert!(
        after
            .iter()
            .any(|h| h.pid == Some(UNSEEN_PID) && h.inode == lock_ino)
    );
    assert!(
        dir_as_locks
            .held_locks(&lock, ProcLocksRead::WhenUnseen)
            .is_err()
    );
}

#[test]
fn live_kernel_waiter_is_excluded_from_holders_and_captured_by_parse_waiter_lines() {
    let tmp = scratch_dir("flock-live-waiter");
    let lock = tmp.path().join("heavy.lock");
    let held = open_and_lock(&lock, false);
    let lock_ino = fs::metadata(&lock).unwrap().ino();
    let devices = file_devices(&lock).unwrap();

    let mut waiter = ChildGuard::new(
        helper_cmd("block_until_lock")
            .env(LOCK_ENV, &lock)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let line = read_tagged_line(waiter.as_mut(), "blocking ");
    assert_eq!(line, format!("blocking {}", waiter.id()));

    let deadline = Instant::now() + TIMEOUT;
    let mut saw_waiter = false;
    while Instant::now() < deadline {
        let raw = fs::read(PROC_LOCKS_PATH).unwrap();
        let holders = parse_lock_lines(&raw, b"", Some(&devices));
        assert!(
            !holders
                .iter()
                .any(|h| h.inode == lock_ino && h.lock_pid == Some(waiter.id())),
            "blocked waiter must never be reported as a holder"
        );
        let waiters = parse_waiter_lines(&raw, Some(&devices));
        if waiters
            .iter()
            .any(|w| w.inode == lock_ino && w.lock_pid == Some(waiter.id()))
        {
            saw_waiter = true;
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert!(saw_waiter, "never observed -> waiter line in /proc/locks");

    held.unlock().unwrap();
    drop(held);
    let acquired = read_tagged_line(waiter.as_mut(), "acquired ");
    assert_eq!(acquired, format!("acquired {}", waiter.id()));
    waiter.release();
}

#[test]
fn live_wrappers_cloexec_inheritable_hardlink_grandparent_and_queued_self() {
    let tmp = scratch_dir("flock-live-wrappers");
    let lock = tmp.path().join("heavy.lock");
    let alias = tmp.path().join("hardlink-alias");
    File::create(&lock).unwrap();
    fs::hard_link(&lock, &alias).unwrap();

    // 1. CLOEXEC parent holding exclusive and shared locks: child has held_here=false, parent detected.
    for (mode, expect_write) in [("cloexec_ex", true), ("cloexec_sh", false)] {
        let out = helper_cmd("parent_wrapper")
            .env(LOCK_ENV, &lock)
            .env(MODE_ENV, mode)
            .output()
            .unwrap();
        assert!(out.status.success(), "{mode}: {out:?}");
        let v = parse_json_line(&out.stdout);
        assert_eq!(v["held_here"], false, "{mode}: {v}");
        let parent_pid = v["wrapper_pid"].as_u64().unwrap();
        assert_eq!(v["exclude_self"][0]["pid"], parent_pid, "{mode}: {v}");
        assert_eq!(v["exclude_self"][0]["write"], expect_write, "{mode}: {v}");
        assert_eq!(v["include_self"][0]["pid"], parent_pid, "{mode}: {v}");
    }

    // 2. Hard-link parent beside another visible shared holder: parent is detected, unrelated holder is not.
    let mut sibling = ChildGuard::new(
        helper_cmd("hold_until_eof")
            .env(LOCK_ENV, &lock)
            .env(MODE_ENV, "shared")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    assert_eq!(
        read_tagged_line(sibling.as_mut(), "held "),
        format!("held {}", sibling.id())
    );
    // Negative control: unrelated sibling holder is NOT an ancestor of this process.
    assert_eq!(
        raw_flock_parent(&lock, AncestorScope::IncludeSelf).unwrap(),
        None
    );

    let out = helper_cmd("parent_wrapper")
        .env(LOCK_ENV, &lock)
        .env(ALIAS_ENV, &alias)
        .env(MODE_ENV, "cloexec_sh")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let v = parse_json_line(&out.stdout);
    let parent_pid = v["wrapper_pid"].as_u64().unwrap();
    assert_eq!(v["exclude_self"].as_array().unwrap().len(), 1, "{v}");
    assert_eq!(v["exclude_self"][0]["pid"], parent_pid, "{v}");
    sibling.release();

    // 3. Inheritable fd wrapper (default flock(1)): child sees held_here=true, both child and parent detected.
    let out = helper_cmd("parent_wrapper")
        .env(LOCK_ENV, &lock)
        .env(MODE_ENV, "inheritable_ex")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let v = parse_json_line(&out.stdout);
    assert_eq!(v["held_here"], true, "{v}");
    let child_pid = v["pid"].as_u64().unwrap();
    let parent_pid = v["wrapper_pid"].as_u64().unwrap();
    assert_eq!(v["include_self"][0]["pid"], child_pid, "{v}");
    assert_eq!(v["include_self"][1]["pid"], parent_pid, "{v}");
    assert_eq!(v["exclude_self"][0]["pid"], parent_pid, "{v}");

    // 4. Multi-level grandparent -> middle -> child wrapper.
    let out = helper_cmd("parent_wrapper")
        .env(LOCK_ENV, &lock)
        .env(MODE_ENV, "grandparent_ex")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let v = parse_json_line(&out.stdout);
    assert_eq!(v["held_here"], false, "{v}");
    assert_eq!(v["exclude_self"][0]["pid"], v["wrapper_pid"], "{v}");

    // 5. Queued waiter holding its own lock: ExcludeSelf leaves self out, IncludeSelf catches self.
    let self_hold = open_and_lock(&lock, false);
    assert_eq!(
        raw_flock_parent(&lock, AncestorScope::ExcludeSelf).unwrap(),
        None
    );
    let included = raw_flock_parent(&lock, AncestorScope::IncludeSelf)
        .unwrap()
        .unwrap();
    assert_eq!(included.pid, std::process::id());
    assert_eq!(included.mode, LockMode::Write);
    self_hold.unlock().unwrap();
    drop(self_hold);
}

fn wait_for_unlock(path: &Path) {
    let deadline = Instant::now() + TIMEOUT;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .unwrap();
    loop {
        match file.try_lock() {
            Ok(()) => {
                file.unlock().unwrap();
                return;
            }
            Err(fs::TryLockError::WouldBlock) => {
                assert!(
                    Instant::now() < deadline,
                    "orphan lock {} never released",
                    path.display()
                );
                thread::sleep(Duration::from_millis(10));
            }
            Err(err) => panic!(
                "failed to probe orphan lock release on {}: {err}",
                path.display()
            ),
        }
    }
}

#[test]
fn live_orphaned_self_and_orphaned_parent_wrapper_are_detected() {
    let tmp = scratch_dir("flock-live-orphans");
    let lock1 = tmp.path().join("orphan-self.lock");
    File::create(&lock1).unwrap();
    let lock2 = tmp.path().join("orphan-parent.lock");
    File::create(&lock2).unwrap();

    // 1. Orphaned self: parent acquires flock on inheritable fd, spawns child, parent exits.
    let out1 = tmp.path().join("orphan-self.json");
    let status = helper_cmd("orphan_self_spawner")
        .env(LOCK_ENV, &lock1)
        .env(OUT_ENV, &out1)
        .status()
        .unwrap();
    assert!(status.success());
    let deadline = Instant::now() + TIMEOUT;
    while !out1.exists() {
        assert!(
            Instant::now() < deadline,
            "orphan_self_child did not report"
        );
        thread::sleep(Duration::from_millis(20));
    }
    let v1: Value = serde_json::from_str(&fs::read_to_string(&out1).unwrap()).unwrap();
    let child_pid = v1["child_pid"].as_u64().unwrap();
    let dead_parent = v1["dead_parent"].as_u64().unwrap();
    assert_eq!(v1["held_here"], true, "{v1}");
    let fdinfo = v1["fdinfo"].as_array().unwrap();
    assert!(
        fdinfo.iter().any(|h| h["pid"] == child_pid
            && h["lock_pid"] == v1["reported_acquirer"]
            && h["source"] == "Fdinfo"
            && h["write"] == true),
        "fdinfo must attribute orphaned lock to live child: {v1}"
    );
    let all = v1["held_locks"].as_array().unwrap();
    assert!(
        all.iter().any(|h| h["pid"] == child_pid),
        "held_locks must include live orphan child: {v1}"
    );
    assert!(
        !all.iter().any(|h| h["pid"] == dead_parent),
        "held_locks must not duplicate dead original acquirer: {v1}"
    );
    wait_for_unlock(&lock1);

    // 2. Orphaned parent wrapper: GP acquires inheritable lock, spawns P, GP exits,
    // P becomes orphaned and spawns grandchild C with O_CLOEXEC.
    // The global record may be hidden. The descriptor must identify P in either namespace.
    let out2 = tmp.path().join("orphan-parent.json");
    let status = helper_cmd("orphan_parent_spawner")
        .env(LOCK_ENV, &lock2)
        .env(OUT_ENV, &out2)
        .status()
        .unwrap();
    assert!(status.success());
    let deadline = Instant::now() + TIMEOUT;
    while !out2.exists() {
        assert!(
            Instant::now() < deadline,
            "orphan_parent_middle did not report"
        );
        thread::sleep(Duration::from_millis(20));
    }
    let v2: Value = serde_json::from_str(&fs::read_to_string(&out2).unwrap()).unwrap();
    assert_eq!(v2["held_here"], false, "{v2}");
    let orphan_parent = v2["orphan_parent_pid"].as_u64().unwrap();
    let excl = v2["exclude_self"].as_array().unwrap();
    assert_eq!(excl.len(), 1, "expected orphaned parent holder: {v2}");
    assert_eq!(excl[0]["pid"], orphan_parent, "{v2}");
    assert_eq!(excl[0]["lock_pid"], v2["reported_acquirer"], "{v2}");
    assert_eq!(excl[0]["source"], "Fdinfo", "{v2}");
    wait_for_unlock(&lock2);
}

#[test]
fn live_single_file_bind_mount_is_detected_when_unshare_is_available() {
    let tmp = scratch_dir("flock-live-bind");
    let source = tmp.path().join("source");
    let bound_dir = tmp.path().join("bound");
    fs::create_dir_all(&source).unwrap();
    fs::create_dir_all(&bound_dir).unwrap();
    let lock = bound_dir.join("continuation-heavy.lock");
    let exe = env::current_exe().unwrap();

    // Run inside a private user + mount namespace; skip cleanly when sandboxing forbids it.
    let script = r#"
set -e
mount -t tmpfs tmpfs "$1" || exit 77
: > "$1/lock"
: > "$2"
mount --bind "$1/lock" "$2" || exit 77
exec env PSIV_FLOCK_TEST_HELPER=bind_mount_probe PSIV_FLOCK_TEST_LOCK="$2" "$3" --exact helper --nocapture
"#;
    let flags = ["--user", "--map-root-user", "--mount"];
    // Probe the external capability separately. Once the namespace is
    // available, any failure in the child must fail the test.
    match Command::new("unshare").args(flags).arg("true").output() {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return,
        Err(err) => panic!("checking mount namespaces: {err}"),
        Ok(check) if !check.status.success() => return,
        Ok(_) => {}
    }
    let output = Command::new("unshare")
        .args(flags)
        .args(["sh", "-c", script, "sh"])
        .arg(&source)
        .arg(&lock)
        .arg(&exe)
        .output()
        .unwrap();
    if output.status.code() == Some(77) {
        return; // Mounting is unavailable in this namespace.
    }
    assert!(output.status.success(), "{output:?}");
    let v = parse_json_line(&output.stdout);
    assert_ne!(
        v["file_dev"], v["dir_dev"],
        "bind-mounted file must be on a distinct filesystem: {v}"
    );
    assert_eq!(v["unlocked"], false, "{v}");
    assert_eq!(v["locked"], true, "{v}");
}

#[test]
fn live_procfs_metadata_ancestors_age_auxv_and_cmdline() {
    let my_pid = std::process::id();
    let with_self = ancestor_pids(my_pid, AncestorScope::IncludeSelf).unwrap();
    let without_self = ancestor_pids(my_pid, AncestorScope::ExcludeSelf).unwrap();
    assert_eq!(with_self.first().copied(), Some(my_pid));
    assert_eq!(&with_self[1..], without_self.as_slice());

    let clk = clock_ticks_per_second(Path::new(PROC_ROOT));
    assert!(
        clk.is_some_and(|hz| hz > 0),
        "expected AT_CLKTCK in /proc/self/auxv, got {clk:?}"
    );

    let age = process_age(my_pid).expect("current process age");
    assert!(age.is_finite() && age >= 0.0, "age={age}");

    let cmd = cmdline(my_pid);
    assert!(!cmd.is_empty() && cmd != "?", "cmd={cmd:?}");
    // Nonexistent high pid falls back to "?" and None.
    assert_eq!(cmdline(u32::MAX), "?");
    assert_eq!(process_age(u32::MAX), None);
}
