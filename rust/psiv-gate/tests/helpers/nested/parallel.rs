//! Two gate lanes may share one exclusive reservation. Stage a competing
//! clean precisely while the winner is inside Cargo, before publication.
use super::*;
use crate::support::write_executable;
use nix::sys::stat::Mode;
use nix::unistd::mkfifo;
use std::fs::File;
use std::io::Write;
use std::path::PathBuf;

const ROOT: &str = "PSIV_TEST_SIBLING_ROOT";
const HERE: &str = "nested::parallel::sibling_helpers_share_one_build";

fn until(child: &mut ChildGuard, what: &str, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + TIMEOUT;
    while !ready() {
        assert!(
            child.poll_exit().is_none(),
            "{} exited before {what}",
            child.label
        );
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        thread::sleep(POLL_STEP);
    }
}

fn client(root: &Path, label: &str, alias: bool) -> ChildGuard {
    let mut cmd = Command::new(EXE);
    if alias {
        cmd.env("PSIV_HEAVY_LOCK", root.join("alias.lock"));
    }
    cmd.args(["helpers", "--root"])
        .arg(root)
        .arg(NATIVE)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    ChildGuard::spawn(cmd, label)
}

fn waiter(root: &Path, label: &str) -> ChildGuard {
    let mut peer = client(root, label, true);
    let id = peer.child.as_ref().unwrap().id();
    let fds = format!("/proc/{id}/fd");
    let mut path = env::var_os("PSIV_HEAVY_LOCK").unwrap();
    path.push(".helpers");
    let path = PathBuf::from(path);
    until(&mut peer, "the peer to open the shared lock", || {
        assert!(
            !root.join("duplicate").exists(),
            "peer invoked Cargo during the winner's clean"
        );
        fs::read_dir(&fds)
            .unwrap()
            .flatten()
            .filter_map(|fd| fs::read_link(fd.path()).ok())
            .any(|target| target == path)
    });
    peer
}

// Run under a real exclusive holder and again with independent build reservations.
fn siblings(root: &Path) {
    let fifo = root.join("release");
    mkfifo(&fifo, Mode::S_IRUSR | Mode::S_IWUSR).unwrap();
    let mut release = File::options().read(true).write(true).open(fifo).unwrap();
    let lock = env::var_os("PSIV_HEAVY_LOCK").unwrap();
    std::os::unix::fs::symlink(&lock, root.join("alias.lock")).unwrap();
    // Independent lanes can start through a dangling alias. Once the first
    // helper creates the heavy lock, later lookups resolve the real file.
    let first_alias = env::var_os("PSIV_HEAVY_LOCK_HELD").is_none();
    assert_eq!(Path::new(&lock).exists(), !first_alias);
    let mut first = client(root, "first", first_alias);
    until(&mut first, "first clean", || root.join("clean").exists());
    let cancelled = waiter(root, "cancelled peer");
    let pid = cancelled.child.as_ref().unwrap().id();
    kill(Pid::from_raw(i32::try_from(pid).unwrap()), Signal::SIGTERM).unwrap();
    let cancelled = cancelled.wait_output(TIMEOUT, "peer cancellation");
    assert_eq!(cancelled.status.code(), Some(143), "{cancelled:?}");
    assert!(cancelled.stdout.is_empty());
    assert!(first.poll_exit().is_none());
    let heavy = File::open(lock).unwrap();
    assert!(matches!(
        heavy.try_lock(),
        Err(fs::TryLockError::WouldBlock)
    ));

    let second = waiter(root, "second");
    writeln!(release, "go").unwrap();
    let expected = root.join("rust/target/rust-helpers/debug").join(NATIVE);
    for child in [first, second] {
        let out = child.wait_output(TIMEOUT, "helper publication");
        assert_mapping(&out, &[(ENV_NATIVE, expected.as_path())]);
    }
    if env::var_os("PSIV_HEAVY_LOCK_HELD").is_some() {
        assert!(matches!(
            heavy.try_lock(),
            Err(fs::TryLockError::WouldBlock)
        ));
    } else {
        heavy.try_lock().expect("both independent holders released");
    }
}

#[test]
fn sibling_helpers_share_one_build() {
    if let Some(root) = env::var_os(ROOT) {
        return siblings(&PathBuf::from(root));
    }
    competing_builds(true);
    competing_builds(false);
}

fn competing_builds(inherited: bool) {
    let f = Fixture::new(if inherited {
        "helpers-parallel-gate-lanes"
    } else {
        "helpers-parallel-builds"
    });
    let workspace = f.default_workspace();
    let target = f.helper_target(&workspace);
    let destination = target.join("debug").join(NATIVE);
    let (stale_log, fresh_log) = install_refresh(&f, &destination);
    let cargo = f.bin_dir.join("cargo");
    fs::rename(&cargo, f.bin_dir.join("cargo-inner")).unwrap();
    write_executable(
        &cargo,
        r#"#!/bin/sh
set -eu
if [ "$1" = clean ]; then
    if ! mkdir "$PSIV_TEST_SIBLING_ROOT/clean" 2>/dev/null; then
        touch "$PSIV_TEST_SIBLING_ROOT/duplicate"
        exit 1
    fi
    IFS= read -r line < "$PSIV_TEST_SIBLING_ROOT/release"
fi
exec cargo-inner "$@"
"#,
    );
    let this_test = env::current_exe().unwrap();
    let mut command = if inherited {
        let mut holder = lock_run_command(&f);
        holder
            .args(["lock", "run", "--class", "exclusive", "--"])
            .arg(this_test);
        holder
    } else {
        with_fixture_env(&f, Command::new(this_test))
    };
    command
        .args(["--exact", HERE])
        .env(ROOT, &f.root)
        .env("CARGO_TARGET_DIR", &workspace)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let result = ChildGuard::spawn(command, "competing helpers")
        .wait_output(TIMEOUT * 4, "competing helpers");
    assert!(result.status.success(), "{result:?}");
    assert!(!f.root.join("duplicate").exists());
    let calls = f.cargo_calls();
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert_clean_call(&calls[0], &f, &target, &["psiv-native-verify"]);
    assert_build_call(&calls[1], &f, &target, &["psiv-native-verify"]);
    assert_identity_requests(&stale_log, 4);
    assert_identity_requests(&fresh_log, 2);
    assert!(!f.root.join("alias.lock.helpers").exists());
    if inherited {
        assert_sidecars(&f.lock, &[]);
    }
    assert_queue_empty(&f.lock);
    File::open(&f.lock)
        .unwrap()
        .try_lock()
        .expect("holder released");
}
