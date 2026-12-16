//! Job-runner wait directory (`PROJ_WAIT_DIR`) behavior for queued `lock run`
//! waiters: flocked wait files while waiting, cleanup on grant, killed-waiter
//! release, missing/unremovable directory resilience, and concurrent waiters.

use crate::harness::{LockFixture, RUNNER_WAIT_ENV, TIMEOUT, run_output_timeout, wait_until};
use crate::helper::{assert_wait_dir_empty_envs, self_helper_argv};
use crate::probes::{LockState, is_effective_root, is_flock_held, probe_lock_state};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

fn list_files(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = fs::read_dir(dir)
        .expect("read wait dir")
        .map(|entry| entry.expect("dir entry").path())
        .collect();
    files.sort();
    files
}

fn wait_for_locked_wait_files(dir: &Path, expected_count: usize) -> Vec<PathBuf> {
    wait_until(
        TIMEOUT,
        &format!("{expected_count} locked wait file(s) in {}", dir.display()),
        || {
            let files = list_files(dir);
            if files.len() == expected_count
                && files.iter().all(|path| {
                    is_flock_held(path)
                        && fs::read_to_string(path).is_ok_and(|body| body.ends_with('\n'))
                })
            {
                Some(files)
            } else {
                None
            }
        },
    )
}

struct RestoreDirMode {
    path: PathBuf,
}

impl RestoreDirMode {
    fn lock_read_only(path: &Path) -> Self {
        fs::set_permissions(path, fs::Permissions::from_mode(0o555)).expect("chmod 555");
        Self {
            path: path.to_path_buf(),
        }
    }
}

impl Drop for RestoreDirMode {
    fn drop(&mut self) {
        let _ = fs::set_permissions(&self.path, fs::Permissions::from_mode(0o755));
    }
}

#[test]
fn waiter_creates_locked_wait_file_while_waiting_and_removes_on_grant() {
    for lock_class in ["exclusive", "build"] {
        let fx = LockFixture::new("lock-runner-wait");
        let waits = fx.root().join("waits");
        fs::create_dir_all(&waits).expect("create waits dir");
        let waits_str = waits.to_string_lossy().into_owned();

        let mut holder = fx.spawn_holder("exclusive", &[], &[]);
        let (waiter, _) = fx.spawn_waiter(
            lock_class,
            lock_class,
            &[],
            &[(RUNNER_WAIT_ENV, waits_str.as_str())],
        );

        let files = wait_for_locked_wait_files(&waits, 1);
        let body = fs::read_to_string(&files[0]).expect("read wait file");
        assert!(
            body.contains("heavy-run lock") && body.contains(lock_class),
            "wait file should describe heavy-run lock and class {lock_class}: {body:?}"
        );
        assert!(
            !body.contains('/') && !body.contains(&fx.lock_str()),
            "wait file must never contain a filesystem path: {body:?}"
        );
        assert!(is_flock_held(&files[0]));

        holder.release_ok(TIMEOUT);
        assert_eq!(fx.finish(&mut [waiter]), vec![lock_class]);
        assert!(
            list_files(&waits).is_empty(),
            "wait file must be removed once lock is granted"
        );
    }
}

#[test]
fn free_lock_creates_no_wait_file() {
    let fx = LockFixture::new("lock-runner-wait-free");
    let waits = fx.root().join("waits");
    fs::create_dir_all(&waits).expect("create waits dir");
    let waits_str = waits.to_string_lossy().into_owned();

    let mut cmd = fx.lock_cmd(
        &["run", "--class", "exclusive", "--"],
        &[(RUNNER_WAIT_ENV, waits_str.as_str())],
    );
    cmd.args(self_helper_argv());
    for (k, v) in assert_wait_dir_empty_envs(&waits) {
        cmd.env(k, v);
    }
    let out = run_output_timeout(cmd, TIMEOUT);
    assert_eq!(out.status.code(), Some(0), "stderr={:?}", out.stderr);
    assert!(list_files(&waits).is_empty());
}

#[test]
fn missing_wait_dir_does_not_stop_wait_or_grant() {
    let fx = LockFixture::new("lock-runner-wait-missing");
    let gone = fx.root().join("gone");
    let gone_str = gone.to_string_lossy().into_owned();

    let mut holder = fx.spawn_holder("exclusive", &[], &[]);
    let (waiter, _) = fx.spawn_waiter(
        "missing-dir",
        "exclusive",
        &[],
        &[(RUNNER_WAIT_ENV, gone_str.as_str())],
    );
    holder.release_ok(TIMEOUT);
    assert_eq!(fx.finish(&mut [waiter]), vec!["missing-dir"]);
    assert!(!gone.exists());
}

#[test]
fn killed_waiter_leaves_wait_file_unheld() {
    let fx = LockFixture::new("lock-runner-wait-killed");
    let waits = fx.root().join("waits");
    fs::create_dir_all(&waits).expect("create waits dir");
    let waits_str = waits.to_string_lossy().into_owned();

    let mut holder = fx.spawn_holder("exclusive", &[], &[]);
    let (mut waiter, _) = fx.spawn_waiter(
        "killed",
        "exclusive",
        &[],
        &[(RUNNER_WAIT_ENV, waits_str.as_str())],
    );

    let files = wait_for_locked_wait_files(&waits, 1);
    assert!(is_flock_held(&files[0]));

    waiter.kill_and_wait(TIMEOUT);
    assert!(
        !is_flock_held(&files[0]),
        "killed waiter's wait file must immediately stop being flocked"
    );
    assert_eq!(probe_lock_state(fx.lock()), LockState::HeldExclusive);
    holder.release_ok(TIMEOUT);
}

#[test]
fn unremovable_wait_file_releases_flock_and_strands_no_heavy_lock() {
    if is_effective_root() {
        return;
    }
    let fx = LockFixture::new("lock-runner-wait-unremovable");
    let waits = fx.root().join("waits");
    fs::create_dir_all(&waits).expect("create waits dir");
    let waits_str = waits.to_string_lossy().into_owned();

    let mut holder = fx.spawn_holder("exclusive", &[], &[]);
    let (waiter, _) = fx.spawn_waiter(
        "unremovable",
        "exclusive",
        &[],
        &[(RUNNER_WAIT_ENV, waits_str.as_str())],
    );

    let files = wait_for_locked_wait_files(&waits, 1);
    let _guard = RestoreDirMode::lock_read_only(&waits);

    holder.release_ok(TIMEOUT);
    assert_eq!(fx.finish(&mut [waiter]), vec!["unremovable"]);

    let remaining = list_files(&waits);
    assert_eq!(remaining, files, "read-only dir prevents unlink");
    assert!(
        !is_flock_held(&remaining[0]),
        "unremovable wait file must still have its flock closed"
    );
    assert_eq!(
        probe_lock_state(fx.lock()),
        LockState::Free,
        "failed wait-file unlink must never strand the heavy lock"
    );
}

#[test]
fn concurrent_waiters_create_distinct_wait_files_and_only_remove_their_own() {
    let fx = LockFixture::new("lock-runner-wait-concurrent");
    let waits = fx.root().join("waits");
    fs::create_dir_all(&waits).expect("create waits dir");
    let waits_str = waits.to_string_lossy().into_owned();

    let mut holder = fx.spawn_holder("exclusive", &[], &[]);
    let (mut first, _) = fx.spawn_waiter(
        "first",
        "exclusive",
        &[],
        &[(RUNNER_WAIT_ENV, waits_str.as_str())],
    );
    let (second, _) = fx.spawn_waiter(
        "second",
        "build",
        &[],
        &[(RUNNER_WAIT_ENV, waits_str.as_str())],
    );

    let files = wait_for_locked_wait_files(&waits, 2);
    assert_ne!(files[0], files[1]);

    first.kill_and_wait(TIMEOUT);
    let held_after_kill: Vec<&PathBuf> = files.iter().filter(|p| is_flock_held(p)).collect();
    assert_eq!(
        held_after_kill.len(),
        1,
        "killing one waiter must leave the other waiter's file flocked"
    );

    holder.release_ok(TIMEOUT);
    assert_eq!(fx.finish(&mut [second]), vec!["second"]);
    assert!(
        list_files(&waits).iter().all(|p| !is_flock_held(p)),
        "no wait file may stay flocked after all waiters finish"
    );
}

/// A directory in the pathname makes unlink fail even for uid 0. Keep
/// the original inode linked elsewhere so the assertion tests its flock.
#[test]
fn displaced_wait_file_is_unlocked_even_if_unlink_would_remove_a_directory() {
    let fx = LockFixture::new("lock-runner-wait-displaced");
    let waits = fx.root().join("waits");
    fs::create_dir(&waits).unwrap();
    let mut holder = fx.spawn_holder("exclusive", &[], &[]);
    let (waiter, _) = fx.spawn_waiter(
        "displaced",
        "exclusive",
        &[],
        &[(RUNNER_WAIT_ENV, waits.to_str().unwrap())],
    );
    let files = wait_for_locked_wait_files(&waits, 1);
    let displaced = fx.root().join("previous");
    fs::rename(&files[0], &displaced).unwrap();
    fs::create_dir(&files[0]).unwrap();
    assert!(is_flock_held(&displaced));

    holder.release_ok(TIMEOUT);
    assert_eq!(fx.finish(&mut [waiter]), vec!["displaced"]);
    assert!(files[0].is_dir());
    assert!(!is_flock_held(&displaced));
    assert_eq!(probe_lock_state(fx.lock()), LockState::Free);
}
