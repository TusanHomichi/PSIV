//! Path resolution across worktrees, read-only `check-parent`, and raw-flock
//! ancestor vs unrelated-holder behavior.

use crate::harness::{
    CAPTURE_SLOTS_ENV, EXIT_HELD_BY_PARENT, GATE_BIN, HEAVY_LOCK_ENV, LockFixture, ManagedChild,
    TIMEOUT, clean_command, run_output_timeout,
};
use crate::helper::{
    append_order_inner_envs, probe_env_helper_envs, run_under_raw_flock_parent, self_helper_argv,
};
use crate::probes::{
    LockState, is_effective_root, is_flock_held, probe_lock_state, queue_dir,
    wait_for_kernel_waiter,
};
use nix::errno::Errno;
use nix::fcntl::{FcntlArg, FdFlag, fcntl};
use nix::sys::socket::{AddressFamily, MsgFlags, SockFlag, SockType, recv, socketpair};
use psiv_gate::flock::{
    AncestorHolder, AncestorScope, DeviceId, LockMode, LockSource, ProcEnv, ProcLocksRead,
};
use psiv_testkit::{TempDir, scratch_dir};
use std::fs::{self, File, OpenOptions};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

struct SharedRepoFixture {
    _dir: TempDir,
    main: PathBuf,
    worktree: PathBuf,
    nested: PathBuf,
    exported: PathBuf,
}

impl SharedRepoFixture {
    fn new(label: &str) -> Self {
        let dir = scratch_dir(label);
        let base = fs::canonicalize(dir.path()).expect("canonicalize scratch dir");
        let main = base.join("main");
        let worktree = base.join("lanes").join("lane-a");
        let home = base.join("home");
        let exported = base.join("exported");
        fs::create_dir_all(&main).expect("create main");
        fs::create_dir_all(&home).expect("create home");
        fs::create_dir_all(&exported).expect("create exported");

        Self::git(&home, &main, &["init", "-q", "-b", "main"]);
        // Disable background maintenance so detached `git maintenance` never races worktree add.
        Self::git(&home, &main, &["config", "maintenance.auto", "false"]);
        Self::git(
            &home,
            &main,
            &["config", "user.email", "lock@example.invalid"],
        );
        Self::git(&home, &main, &["config", "user.name", "lock test"]);
        Self::git(&home, &main, &["config", "commit.gpgsign", "false"]);
        fs::write(main.join(".gitignore"), "build/\n").expect("write .gitignore");
        Self::git(&home, &main, &["add", "-A"]);
        Self::git(&home, &main, &["commit", "-q", "-m", "init"]);
        Self::git(
            &home,
            &main,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "lane-a",
                worktree.to_str().expect("utf-8 worktree path"),
            ],
        );
        let nested = worktree.join("tools");
        fs::create_dir_all(&nested).expect("create nested subdir");
        Self {
            _dir: dir,
            main,
            worktree,
            nested,
            exported,
        }
    }

    fn git(home: &Path, cwd: &Path, args: &[&str]) {
        let mut cmd = Command::new("git");
        cmd.current_dir(cwd)
            .args(args)
            .env("HOME", home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR");
        let out = run_output_timeout(cmd, TIMEOUT);
        assert_eq!(
            out.status.code(),
            Some(0),
            "git {args:?} failed: stdout={:?} stderr={:?}",
            out.stdout,
            out.stderr
        );
    }

    fn lock_path_from(&self, cwd: &Path, args: &[&str], extra_env: &[(&str, &str)]) -> PathBuf {
        let mut cmd = clean_command(GATE_BIN);
        cmd.current_dir(cwd).arg("lock").args(args);
        for &(key, val) in extra_env {
            cmd.env(key, val);
        }
        let out = run_output_timeout(cmd, TIMEOUT);
        assert_eq!(
            out.status.code(),
            Some(0),
            "psiv-gate lock {args:?} failed: stderr={:?}",
            out.stderr
        );
        assert!(out.stderr.is_empty(), "unexpected stderr: {:?}", out.stderr);
        PathBuf::from(out.stdout.trim_end_matches('\n'))
    }
}

#[test]
fn heavy_lock_path_is_shared_across_main_worktree_and_subdir() {
    let repo = SharedRepoFixture::new("lock-path-shared");
    let expected = repo.main.join("build").join("continuation-heavy.lock");
    for start in [&repo.main, &repo.worktree, &repo.nested] {
        assert_eq!(repo.lock_path_from(start, &[], &[]), expected);
    }
    // Negative control: a per-checkout relative default under the worktree differs.
    let per_checkout = repo.worktree.join("build").join("continuation-heavy.lock");
    assert_ne!(per_checkout, expected);
}

#[test]
fn gate_lock_path_is_shared_across_main_worktree_and_subdir() {
    let repo = SharedRepoFixture::new("lock-gate-path-shared");
    let expected = repo.main.join("build").join("gate").join(".lock");
    for start in [&repo.main, &repo.worktree, &repo.nested] {
        assert_eq!(repo.lock_path_from(start, &["--gate"], &[]), expected);
    }
    // PSIV_HEAVY_LOCK overrides only the heavy lock, never `--gate`.
    let override_path = repo.worktree.join("override.lock");
    assert_eq!(
        repo.lock_path_from(
            &repo.nested,
            &["--gate"],
            &[(HEAVY_LOCK_ENV, override_path.to_str().expect("utf-8"))],
        ),
        expected
    );
}

#[test]
fn heavy_lock_env_overrides_path() {
    let repo = SharedRepoFixture::new("lock-path-env");
    let override_path = repo.worktree.join("elsewhere.lock");
    let got = repo.lock_path_from(
        &repo.worktree,
        &[],
        &[(HEAVY_LOCK_ENV, override_path.to_str().expect("utf-8"))],
    );
    assert_eq!(got, override_path);
}

#[test]
fn exported_directory_falls_back_to_local_build_dir() {
    let repo = SharedRepoFixture::new("lock-path-exported");
    assert_eq!(
        repo.lock_path_from(&repo.exported, &[], &[]),
        repo.exported.join("build").join("continuation-heavy.lock")
    );
    assert_eq!(
        repo.lock_path_from(&repo.exported, &["--gate"], &[]),
        repo.exported.join("build").join("gate").join(".lock")
    );
}

#[test]
fn check_parent_is_read_only_and_refuses_both_raw_flock_modes_across_worktrees() {
    let repo = SharedRepoFixture::new("lock-check-parent");
    let lock = repo.main.join("build").join("continuation-heavy.lock");
    let build_dir = lock.parent().expect("build dir");

    let run_check = |extra_env: &[(&str, &str)]| {
        let mut cmd = clean_command(GATE_BIN);
        cmd.current_dir(&repo.nested).args(["lock", "check-parent"]);
        for &(key, val) in extra_env {
            cmd.env(key, val);
        }
        run_output_timeout(cmd, TIMEOUT)
    };

    let clean = run_check(&[]);
    assert_eq!(clean.status.code(), Some(0), "stderr={:?}", clean.stderr);
    assert!(clean.stdout.is_empty());
    assert!(clean.stderr.is_empty());
    assert!(!build_dir.exists(), "check-parent must not create build/");

    fs::create_dir_all(build_dir).expect("create build dir");
    let my_pid = std::process::id().to_string();
    let lock_text = lock.to_string_lossy().into_owned();
    let other_lock = repo.worktree.join("other.lock");
    let other_text = other_lock.to_string_lossy().into_owned();

    for exclusive in [false, true] {
        let held = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock)
            .expect("open lock");
        if exclusive {
            held.try_lock().expect("try_lock exclusive");
        } else {
            held.try_lock_shared().expect("try_lock shared");
        }

        let refused = run_check(&[]);
        assert_eq!(
            refused.status.code(),
            Some(EXIT_HELD_BY_PARENT),
            "exclusive={exclusive}: stderr={:?}",
            refused.stderr
        );
        assert!(refused.stdout.is_empty());
        assert!(
            refused.stderr.contains(&lock_text) && refused.stderr.contains(&my_pid),
            "expected lock path and parent pid {my_pid} in stderr: {:?}",
            refused.stderr
        );

        let other = run_check(&[(HEAVY_LOCK_ENV, &other_text)]);
        assert_eq!(other.status.code(), Some(0), "stderr={:?}", other.stderr);
        assert!(other.stdout.is_empty());
        assert!(other.stderr.is_empty());

        let entries: Vec<PathBuf> = fs::read_dir(build_dir)
            .expect("read build dir")
            .map(|e| e.expect("dir entry").path())
            .collect();
        assert_eq!(
            entries,
            vec![lock.clone()],
            "check-parent must stay read-only"
        );
        // A concurrent fork may keep a copy of this fixture's open file
        // description until exec. Release it before changing lock modes.
        held.unlock().expect("release raw parent fixture");
        drop(held);
        crate::probes::assert_released(&lock);
    }

    // Negative control: under a marked `lock run` holder, `check-parent` passes.
    let mut marked = clean_command(GATE_BIN);
    marked.current_dir(&repo.nested).args([
        "lock",
        "run",
        "--class",
        "build",
        "--",
        GATE_BIN,
        "lock",
        "check-parent",
    ]);
    let out = run_output_timeout(marked, TIMEOUT);
    assert_eq!(out.status.code(), Some(0), "stderr={:?}", out.stderr);
    assert!(out.stdout.is_empty());
    assert!(out.stderr.is_empty());
}

#[test]
fn run_refuses_unmarked_raw_flock_parent_in_both_modes() {
    for exclusive in [true, false] {
        let fx = LockFixture::new("lock-raw-parent");
        let pid_file = fx.root().join("parent.pid");
        let mut lock_args = vec![
            "run".to_owned(),
            "--class".to_owned(),
            "exclusive".to_owned(),
            "--".to_owned(),
        ];
        lock_args.extend(
            self_helper_argv()
                .into_iter()
                .map(|arg| arg.to_string_lossy().into_owned()),
        );
        let inner = append_order_inner_envs(fx.order(), "should-not-run");
        let out =
            run_under_raw_flock_parent(fx.lock(), exclusive, false, &lock_args, &pid_file, &inner);
        let parent_pid = fs::read_to_string(&pid_file)
            .expect("read parent pid")
            .trim()
            .to_owned();

        assert_eq!(
            out.status.code(),
            Some(EXIT_HELD_BY_PARENT),
            "exclusive={exclusive}: stdout={:?} stderr={:?}",
            out.stdout,
            out.stderr
        );
        assert!(
            fx.granted().is_empty(),
            "child must never run under raw flock parent"
        );
        assert!(
            out.stderr.contains(&fx.lock_str()) && out.stderr.contains(&parent_pid),
            "expected lock path and parent pid {parent_pid} in stderr: {:?}",
            out.stderr
        );
    }
}

#[test]
fn run_refuses_inherited_raw_flock_descriptor_on_self() {
    for exclusive in [true, false] {
        let fx = LockFixture::new("lock-raw-self");
        let pid_file = fx.root().join("self.pid");
        let mut lock_args = vec![
            "run".to_owned(),
            "--class".to_owned(),
            "exclusive".to_owned(),
            "--".to_owned(),
        ];
        lock_args.extend(
            self_helper_argv()
                .into_iter()
                .map(|arg| arg.to_string_lossy().into_owned()),
        );
        let inner = append_order_inner_envs(fx.order(), "should-not-run");
        let out =
            run_under_raw_flock_parent(fx.lock(), exclusive, true, &lock_args, &pid_file, &inner);

        assert_eq!(
            out.status.code(),
            Some(EXIT_HELD_BY_PARENT),
            "exclusive={exclusive}: stdout={:?} stderr={:?}",
            out.stdout,
            out.stderr
        );
        assert!(
            fx.granted().is_empty(),
            "child must never run with inherited raw flock"
        );
        assert!(
            out.stderr.contains(&fx.lock_str()),
            "expected lock path in stderr: {:?}",
            out.stderr
        );
    }
}

#[test]
fn run_exports_markers_and_nested_acquire_proceeds_without_blocking() {
    let fx = LockFixture::new("lock-nested-ok");
    let mut cmd = fx.lock_cmd(
        &[
            "run",
            "--class",
            "exclusive",
            "--",
            GATE_BIN,
            "lock",
            "run",
            "--class",
            "exclusive",
            "--",
        ],
        &[(CAPTURE_SLOTS_ENV, "4")],
    );
    cmd.args(self_helper_argv());
    for (key, val) in probe_env_helper_envs("NESTED_OK", "", 0) {
        cmd.env(key, val);
    }
    let out = run_output_timeout(cmd, TIMEOUT);
    assert_eq!(out.status.code(), Some(0), "stderr={:?}", out.stderr);
    assert!(
        !out.stderr.to_ascii_lowercase().contains("waiting"),
        "nested acquire must not wait: stderr={:?}",
        out.stderr
    );
    assert!(
        out.stdout
            .contains(&format!("PROBE_HELD={}", fx.lock_str()))
    );
    assert!(out.stdout.contains("PROBE_CLASS=exclusive"));
    assert!(out.stdout.contains("PROBE_SLOTS=4"));
    assert!(out.stdout.contains("PROBE_LOCK_STATE=HeldExclusive"));
    assert!(out.stdout.contains("NESTED_OK"));
    crate::probes::assert_released(fx.lock());
}

#[test]
fn unrelated_raw_flock_holder_is_waited_for_and_then_granted() {
    let fx = LockFixture::new("lock-unrelated-holder");
    let mut raw = fx.spawn_raw_holder(fx.lock(), true, None);
    assert_eq!(probe_lock_state(fx.lock()), LockState::HeldExclusive);

    let (mut waiter, first_line) = fx.spawn_waiter("after-raw", "exclusive", &[], &[]);
    assert!(
        first_line.contains(&fx.lock_str()),
        "waiting line should name lock: {first_line:?}"
    );
    wait_for_kernel_waiter(fx.lock(), waiter.pid(), TIMEOUT);
    assert!(
        waiter.is_alive(),
        "waiter must stay blocked while raw holder holds"
    );
    assert!(fx.granted().is_empty());

    raw.release_ok(TIMEOUT);
    assert_eq!(fx.finish(&mut [waiter]), vec!["after-raw"]);
    crate::probes::assert_released(fx.lock());
}

fn assert_no_live_queue_entries(lock: &Path) {
    let dir = queue_dir(lock);
    let Ok(entries) = fs::read_dir(&dir) else {
        return;
    };
    let live: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| is_flock_held(path))
        .collect();
    assert!(
        live.is_empty(),
        "refused wait left live queue entries under {}: {live:?}",
        dir.display()
    );
}

fn assert_fd_has_cloexec(fd: RawFd) {
    let flags = fcntl(fd, FcntlArg::F_GETFD).expect("F_GETFD on parent lock descriptor");
    assert!(
        FdFlag::from_bits_truncate(flags).contains(FdFlag::FD_CLOEXEC),
        "parent lock descriptor {fd} must keep FD_CLOEXEC"
    );
}

fn run_acquire_expect_refusal(fx: &LockFixture, class: &str) -> crate::harness::CommandOutput {
    static SPAWN_LOCK: Mutex<()> = Mutex::new(());
    let (parent_sock, child_sock) = socketpair(
        AddressFamily::Unix,
        SockType::SeqPacket,
        None,
        SockFlag::SOCK_CLOEXEC,
    )
    .expect("create AF_UNIX SOCK_SEQPACKET pair");
    let child_fd = child_sock.as_raw_fd();
    let mut cmd = fx.lock_cmd(&["acquire", "--class", class], &[]);
    cmd.arg(child_fd.to_string());
    let mut child = {
        let _guard = SPAWN_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        fcntl(child_fd, FcntlArg::F_SETFD(FdFlag::empty()))
            .expect("clear FD_CLOEXEC on acquire socket");
        let spawned = ManagedChild::spawn(cmd);
        let _ = fcntl(child_fd, FcntlArg::F_SETFD(FdFlag::FD_CLOEXEC));
        spawned
    };
    drop(child_sock);
    child.release_stdin();
    let out = child.wait_with_output(TIMEOUT);
    let mut buf = [0u8; 64];
    match recv(parent_sock.as_raw_fd(), &mut buf, MsgFlags::MSG_DONTWAIT) {
        Ok(0) | Err(Errno::EAGAIN) => {}
        other => panic!("refused acquire must not send a grant packet: {other:?}"),
    }
    out
}

#[test]
fn run_refuses_cloexec_hard_link_parent_alone_and_beside_visible_shared_holder() {
    check_cloexec_parent("exclusive");
}

#[test]
fn shared_run_refuses_compatible_cloexec_parent_before_grant() {
    // The parent's raw shared lock does not contend with a new build.
    // The runner must refuse even when it could grant without waiting.
    check_cloexec_parent("build");
}

fn check_cloexec_parent(class: &str) {
    for with_visible_shared in [false, true] {
        let label = if with_visible_shared {
            "lock-hardlink-run-beside-shared"
        } else {
            "lock-hardlink-run-alone"
        };
        let fx = LockFixture::new(label);
        let mut visible = if with_visible_shared {
            let holder = fx.spawn_holder("build", &[], &[]);
            assert_eq!(probe_lock_state(fx.lock()), LockState::HeldShared);
            let fdinfo = ProcEnv::live()
                .held_locks(fx.lock(), ProcLocksRead::Never)
                .expect("read live fdinfo locks");
            assert!(
                fdinfo.iter().any(|entry| entry.pid == Some(holder.pid())),
                "fdinfo must see visible build holder pid {}: {fdinfo:?}",
                holder.pid()
            );
            Some(holder)
        } else {
            fs::write(fx.lock(), "").expect("seed lock file");
            None
        };

        // Place the hard link outside `build/` so `fdinfo_locks` readlink prefix
        // matching against `fx.lock()` cannot see it.
        let alias = fx.root().join("alias");
        fs::hard_link(fx.lock(), &alias).expect("create hard link outside build/");

        let pid_file = fx.root().join("parent.pid");
        let mut lock_args = vec![
            "run".to_owned(),
            "--class".to_owned(),
            class.to_owned(),
            "--".to_owned(),
        ];
        lock_args.extend(
            self_helper_argv()
                .into_iter()
                .map(|arg| arg.to_string_lossy().into_owned()),
        );
        let mut inner = append_order_inner_envs(fx.order(), "should-not-run");
        inner.push((HEAVY_LOCK_ENV, fx.lock_str()));
        let out = run_under_raw_flock_parent(&alias, false, false, &lock_args, &pid_file, &inner);
        let parent_pid = fs::read_to_string(&pid_file)
            .expect("read parent pid")
            .trim()
            .to_owned();

        assert_eq!(
            out.status.code(),
            Some(EXIT_HELD_BY_PARENT),
            "with_visible_shared={with_visible_shared}: stdout={:?} stderr={:?}",
            out.stdout,
            out.stderr
        );
        assert!(
            fx.granted().is_empty(),
            "child must never run under O_CLOEXEC hard-link parent"
        );
        assert!(
            out.stderr.contains(&fx.lock_str())
                && out
                    .stderr
                    .contains(&format!("already held by your parent pid {parent_pid}")),
            "with_visible_shared={with_visible_shared}: expected lock path and parent pid {parent_pid} in stderr: {:?}",
            out.stderr
        );
        assert_no_live_queue_entries(fx.lock());

        if let Some(mut holder) = visible.take() {
            assert_eq!(probe_lock_state(fx.lock()), LockState::HeldShared);
            holder.release_ok(TIMEOUT);
        }
        crate::probes::assert_released(fx.lock());
    }
}

#[test]
fn acquire_and_check_parent_refuse_cloexec_hard_link_parent_alone_and_beside_visible_shared_holder()
{
    let my_pid = std::process::id();
    for with_visible_shared in [false, true] {
        let label = if with_visible_shared {
            "lock-hardlink-acquire-beside-shared"
        } else {
            "lock-hardlink-acquire-alone"
        };
        let fx = LockFixture::new(label);
        let mut visible = if with_visible_shared {
            let holder = fx.spawn_holder("build", &[], &[]);
            assert_eq!(probe_lock_state(fx.lock()), LockState::HeldShared);
            let fdinfo = ProcEnv::live()
                .held_locks(fx.lock(), ProcLocksRead::Never)
                .expect("read live fdinfo locks");
            assert!(
                fdinfo.iter().any(|entry| entry.pid == Some(holder.pid())),
                "fdinfo must see visible build holder pid {}: {fdinfo:?}",
                holder.pid()
            );
            Some(holder)
        } else {
            fs::write(fx.lock(), "").expect("seed lock file");
            None
        };

        let alias = fx.root().join("alias");
        fs::hard_link(fx.lock(), &alias).expect("create hard link outside build/");
        let alias_file = OpenOptions::new()
            .read(true)
            .open(&alias)
            .expect("open hard link");
        alias_file.lock_shared().expect("lock_shared hard link");
        assert_fd_has_cloexec(alias_file.as_raw_fd());

        // `check-parent` must refuse the O_CLOEXEC hard-link parent in both cases.
        let check_out = run_output_timeout(fx.lock_cmd(&["check-parent"], &[]), TIMEOUT);
        assert_eq!(
            check_out.status.code(),
            Some(EXIT_HELD_BY_PARENT),
            "with_visible_shared={with_visible_shared}: check-parent stderr={:?}",
            check_out.stderr
        );
        assert!(check_out.stdout.is_empty());
        assert!(
            check_out.stderr.contains(&fx.lock_str())
                && check_out
                    .stderr
                    .contains(&format!("already held by your parent pid {my_pid}")),
            "check-parent stderr={:?}",
            check_out.stderr
        );

        // `acquire --class exclusive` queues behind the shared lock and refuses via ParentCheck.
        let acquire_out = run_acquire_expect_refusal(&fx, "exclusive");
        assert_eq!(
            acquire_out.status.code(),
            Some(EXIT_HELD_BY_PARENT),
            "with_visible_shared={with_visible_shared}: acquire stderr={:?}",
            acquire_out.stderr
        );
        assert!(acquire_out.stdout.is_empty());
        assert!(
            acquire_out.stderr.contains(&fx.lock_str())
                && acquire_out
                    .stderr
                    .contains(&format!("already held by your parent pid {my_pid}")),
            "acquire stderr={:?}",
            acquire_out.stderr
        );
        assert_no_live_queue_entries(fx.lock());

        // Public command admission now matches the refusal proved above for
        // private grants. A compatible child still may not bypass its raw parent.
        let refused = fx.immediate("forbidden", "build", &[], &[]);
        assert_eq!(refused.status.code(), Some(EXIT_HELD_BY_PARENT));
        assert!(
            refused.stderr.contains(&fx.lock_str())
                && refused
                    .stderr
                    .contains(&format!("already held by your parent pid {my_pid}")),
            "shared runner stderr={:?}",
            refused.stderr
        );
        assert!(fx.granted().is_empty());
        assert_no_live_queue_entries(fx.lock());

        // Releasing just the parent's descriptor must restore the fast path.
        // Include the unrelated shared holder so rejection cannot be based on
        // the presence of a shared lock alone.
        drop(alias_file);
        let shared_fast = fx.immediate("shared-fast-grant", "build", &[], &[]);
        assert_eq!(
            shared_fast.status.code(),
            Some(0),
            "{:?}",
            shared_fast.stderr
        );
        assert_eq!(fx.granted(), vec!["shared-fast-grant"]);
        assert_no_live_queue_entries(fx.lock());
        if let Some(mut holder) = visible.take() {
            assert_eq!(probe_lock_state(fx.lock()), LockState::HeldShared);
            holder.release_ok(TIMEOUT);
        }
        crate::probes::assert_released(fx.lock());
    }
}

struct RestoreDirMode {
    path: PathBuf,
    mode: u32,
}

impl Drop for RestoreDirMode {
    fn drop(&mut self) {
        let _ = fs::set_permissions(&self.path, fs::Permissions::from_mode(self.mode));
    }
}

fn write_synth_stat(proc_root: &Path, pid: u32, comm: &str, ppid: u32) {
    let dir = proc_root.join(pid.to_string());
    fs::create_dir_all(&dir).expect("create synthetic pid dir");
    let mut stat = format!("{pid} ({comm}) S {ppid}");
    for _ in 0..17 {
        stat.push_str(" 0");
    }
    stat.push_str(" 100 0\n");
    fs::write(dir.join("stat"), stat).expect("write synthetic stat");
}

fn escape_mountinfo_bytes(path: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(path.len());
    for &b in path {
        match b {
            b' ' | b'\t' | b'\n' | b'\\' => out.extend_from_slice(format!("\\{b:03o}").as_bytes()),
            other => out.push(other),
        }
    }
    out
}

#[test]
fn synthetic_unseen_parent_beside_visible_non_ancestor_shared_holder_is_refused() {
    let tmp = scratch_dir("lock-synth-raw-parent");
    let base = fs::canonicalize(tmp.path()).expect("canonicalize scratch dir");
    let proc_root = base.join("proc");
    let build_dir = base.join("build");
    fs::create_dir_all(&build_dir).expect("create build dir");
    let lock = build_dir.join("continuation-heavy.lock");
    File::create(&lock).expect("create lock");
    let alias = base.join("alias");
    fs::hard_link(&lock, &alias).expect("create hard link outside build/");
    let meta = fs::metadata(&lock).expect("stat lock");
    let dev = DeviceId::from_raw_dev(meta.dev());
    let ino = meta.ino();

    fs::create_dir_all(proc_root.join("self")).expect("create proc/self");
    let mut mountinfo = format!("1 1 {}:{} / ", dev.major, dev.minor).into_bytes();
    mountinfo.extend_from_slice(&escape_mountinfo_bytes(base.as_os_str().as_bytes()));
    mountinfo.extend_from_slice(b" rw - tmpfs tmpfs rw\n");
    fs::write(proc_root.join("self/mountinfo"), mountinfo).expect("write mountinfo");

    // Process tree: child (300) -> unseen_parent (200) -> init (1);
    // visible_shared (450) -> init (1) is a non-ancestor shared holder.
    write_synth_stat(&proc_root, 1, "init", 0);
    write_synth_stat(&proc_root, 200, "other-user-parent", 1);
    write_synth_stat(&proc_root, 300, "child", 200);
    write_synth_stat(&proc_root, 450, "visible-build", 1);

    for pid in [1u32, 300, 450] {
        fs::create_dir_all(proc_root.join(format!("{pid}/fd"))).expect("create fd dir");
        fs::create_dir_all(proc_root.join(format!("{pid}/fdinfo"))).expect("create fdinfo dir");
    }

    // Visible non-ancestor shared holder (450) on `<lock>`.
    symlink(&lock, proc_root.join("450/fd/3")).expect("symlink 450/fd/3");
    fs::write(
        proc_root.join("450/fdinfo/3"),
        format!(
            "pos:\t0\nlock:\t1: FLOCK ADVISORY READ 450 {}:{ino} 0 EOF\n",
            dev.to_hex_string()
        ),
    )
    .expect("write 450/fdinfo/3");

    // Unseen other-user ancestor (200): fdinfo unreadable (or absent if root),
    // visible only in `/proc/locks` beside visible non-ancestor 450.
    let parent_fdinfo = proc_root.join("200/fdinfo");
    let restore_parent_fdinfo = if !is_effective_root() {
        fs::create_dir_all(&parent_fdinfo).expect("create 200/fdinfo");
        fs::set_permissions(&parent_fdinfo, fs::Permissions::from_mode(0o000))
            .expect("chmod 000 200/fdinfo");
        Some(RestoreDirMode {
            path: parent_fdinfo.clone(),
            mode: 0o755,
        })
    } else {
        None
    };

    fs::write(
        proc_root.join("locks"),
        format!(
            "1: FLOCK ADVISORY READ 450 {}:{ino} 0 EOF\n\
             2: FLOCK ADVISORY READ 200 {}:{ino} 0 EOF\n",
            dev.to_hex_string(),
            dev.to_hex_string()
        ),
    )
    .expect("write proc/locks");

    let env = ProcEnv::synthetic(&proc_root, 300);

    // `fdinfo` sees only non-ancestor 450; `WhenUnseen` therefore skips `/proc/locks`.
    let fdinfo_only = env
        .held_locks(&lock, ProcLocksRead::Never)
        .expect("fdinfo held_locks");
    assert_eq!(fdinfo_only.len(), 1);
    assert_eq!(fdinfo_only[0].pid, Some(450));
    assert_eq!(fdinfo_only[0].mode, LockMode::Read);
    assert_eq!(fdinfo_only[0].source, LockSource::Fdinfo);
    assert_eq!(
        env.held_locks(&lock, ProcLocksRead::WhenUnseen)
            .expect("WhenUnseen held_locks"),
        fdinfo_only
    );

    // `raw_flock_parent` always consults `/proc/locks` and refuses unseen parent 200
    // even while visible non-ancestor shared holder 450 is present in `fdinfo`.
    let expected_unseen_parent = AncestorHolder {
        pid: 200,
        lock_pid: Some(200),
        mode: LockMode::Read,
        source: LockSource::ProcLocks,
    };
    assert_eq!(
        env.raw_flock_parent(&lock, AncestorScope::IncludeSelf)
            .expect("raw_flock_parent IncludeSelf"),
        Some(expected_unseen_parent)
    );
    assert_eq!(
        env.raw_flock_parent(&lock, AncestorScope::ExcludeSelf)
            .expect("raw_flock_parent ExcludeSelf"),
        Some(expected_unseen_parent)
    );

    // Negative control: replacing parent 200 with a non-ancestor PID in `/proc/locks`
    // while keeping visible non-ancestor 450 reports no raw parent.
    let unseen_non_ancestor = 4_194_000u32;
    fs::write(
        proc_root.join("locks"),
        format!(
            "1: FLOCK ADVISORY READ 450 {}:{ino} 0 EOF\n\
             2: FLOCK ADVISORY READ {unseen_non_ancestor} {}:{ino} 0 EOF\n",
            dev.to_hex_string(),
            dev.to_hex_string()
        ),
    )
    .expect("rewrite proc/locks for negative control");
    assert_eq!(
        env.raw_flock_parent(&lock, AncestorScope::IncludeSelf)
            .expect("negative control IncludeSelf"),
        None
    );
    assert_eq!(
        env.raw_flock_parent(&lock, AncestorScope::ExcludeSelf)
            .expect("negative control ExcludeSelf"),
        None
    );

    // Hard-link ancestor control beside visible non-ancestor 450: even if `/proc/locks`
    // omits parent 200, ancestor `fdinfo` matches `<alias>` by `(device, inode)` while
    // prefix-based `fdinfo_locks(&lock)` sees only 450.
    drop(restore_parent_fdinfo);
    fs::create_dir_all(proc_root.join("200/fd")).expect("create 200/fd");
    fs::create_dir_all(&parent_fdinfo).expect("ensure 200/fdinfo");
    symlink(&alias, proc_root.join("200/fd/4")).expect("symlink 200/fd/4 -> alias");
    fs::write(
        parent_fdinfo.join("4"),
        format!(
            "pos:\t0\nlock:\t1: FLOCK ADVISORY READ 200 {}:{ino} 0 EOF\n",
            dev.to_hex_string()
        ),
    )
    .expect("write 200/fdinfo/4");
    fs::write(
        proc_root.join("locks"),
        format!(
            "1: FLOCK ADVISORY READ 450 {}:{ino} 0 EOF\n",
            dev.to_hex_string()
        ),
    )
    .expect("rewrite proc/locks without parent 200");

    let prefix_fdinfo = env.fdinfo_locks(&lock).expect("prefix fdinfo_locks");
    assert_eq!(prefix_fdinfo.len(), 1);
    assert_eq!(prefix_fdinfo[0].pid, Some(450));
    assert_eq!(
        env.raw_flock_parent(&lock, AncestorScope::ExcludeSelf)
            .expect("hard-link ancestor beside visible shared holder"),
        Some(AncestorHolder {
            pid: 200,
            lock_pid: Some(200),
            mode: LockMode::Read,
            source: LockSource::Fdinfo,
        })
    );
}
