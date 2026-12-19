//! Real heavy-lock reservation, peer-build recheck, and interruption coverage
//! for `psiv-gate helpers`.

use crate::support::{
    CargoPlan, ENV_NATIVE, ENV_ORACLE, ENV_SCENE, EXE, Fixture, Install, NATIVE, SCENE,
    assert_build_call, assert_clean_call, assert_identity_requests, assert_mapping,
    assert_no_cargo, assert_refused, root_string, write_executable, write_identity_script,
};
use nix::errno::Errno;
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use psiv_gate::admission::{LockClass, MAX_CLASS_UNITS};
use psiv_gate::procfs::{PROC_ROOT, read_stat};
use serde_json::json;
use std::fs::{self, File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(10);
const REAP_TIMEOUT: Duration = Duration::from_secs(15);
const POLL_STEP: Duration = Duration::from_millis(10);

fn single_build_budget() -> String {
    let build_units = LockClass::Build
        .units_per_holder()
        .expect("build class has a unit cost");
    // One holder consumes `build_units`, leaving fewer than another holder
    // needs, so a real narrow build reservation still serializes two holders.
    MAX_CLASS_UNITS.max(build_units * 2 - 1).to_string()
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn lock_command(fixture: &Fixture, budget: &str) -> Command {
    let mut command = Command::new(EXE);
    command.current_dir(&fixture.caller);
    for key in [
        "CARGO_TARGET_DIR",
        "CARGO_BUILD_TARGET_DIR",
        ENV_NATIVE,
        ENV_SCENE,
        ENV_ORACLE,
        "PSIV_HEAVY_LOCK_HELD",
        "PSIV_HEAVY_LOCK_CLASS",
        "PSIV_HEAVY_LOCK_SLOTS",
        "PSIV_CAPTURE_SLOTS",
        "PSIV_LOCK_UNITS",
        "PSIV_LOCK_PRIORITY",
        "PROJ_WAIT_DIR",
    ] {
        command.env_remove(key);
    }
    command.env("PSIV_HEAVY_LOCK", &fixture.lock);
    command.env("PSIV_LOCK_UNITS", budget);
    command
}

struct ChildGuard {
    child: Option<Child>,
    label: String,
}

impl ChildGuard {
    fn spawn(mut command: Command, label: &str) -> Self {
        let child = command
            .spawn()
            .unwrap_or_else(|error| panic!("spawn {label}: {error}"));
        Self {
            child: Some(child),
            label: label.to_owned(),
        }
    }

    fn id(&self) -> u32 {
        self.child.as_ref().expect("child still owned").id()
    }

    fn poll_exit(&mut self) -> Option<ExitStatus> {
        let label = self.label.clone();
        let child = self.child.as_mut()?;
        child
            .try_wait()
            .unwrap_or_else(|error| panic!("poll {label}: {error}"))
    }

    fn send_signal(&self, signal: Signal) {
        let pid = self.id();
        kill(Pid::from_raw(pid as i32), signal)
            .unwrap_or_else(|error| panic!("send {signal:?} to {} pid {pid}: {error}", self.label));
    }

    fn release_stdin(&mut self) {
        if let Some(child) = self.child.as_mut() {
            drop(child.stdin.take());
        }
    }

    fn wait_output(mut self, timeout: Duration, what: &str) -> Output {
        let deadline = Instant::now() + timeout;
        loop {
            if self.poll_exit().is_some() {
                break;
            }
            if Instant::now() >= deadline {
                let label = self.label.clone();
                self.terminate();
                panic!("timed out after {timeout:?} waiting for {what} ({label})");
            }
            thread::sleep(POLL_STEP);
        }
        let label = self.label.clone();
        let child = self.child.take().expect("child still owned");
        child
            .wait_with_output()
            .unwrap_or_else(|error| panic!("collect {label} output: {error}"))
    }

    fn terminate(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            match child.try_wait() {
                Ok(Some(_)) => {}
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
        }
    }
}

fn wait_until<T>(timeout: Duration, what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(
            Instant::now() < deadline,
            "timed out after {timeout:?} waiting for {what}"
        );
        thread::sleep(POLL_STEP);
    }
}

fn wait_for<T>(
    child: &mut ChildGuard,
    timeout: Duration,
    what: &str,
    mut check: impl FnMut() -> Option<T>,
) -> T {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(value) = check() {
            return value;
        }
        if let Some(status) = child.poll_exit() {
            panic!("{} exited with {status:?} before {what}", child.label);
        }
        assert!(
            Instant::now() < deadline,
            "timed out after {timeout:?} waiting for {what}"
        );
        thread::sleep(POLL_STEP);
    }
}

fn start_build_holder(fixture: &Fixture, label: &str, budget: &str) -> ChildGuard {
    let ready = fixture.logs.join(format!("{label} holder ready"));
    let script = format!(
        "printf 'held\\n' > {}; cat >/dev/null",
        shell_quote(root_string(&ready))
    );
    let mut command = lock_command(fixture, budget);
    command
        .args([
            "lock", "run", "--class", "build", "--", "/bin/sh", "-c", &script,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let mut holder = ChildGuard::spawn(command, "build reservation holder");
    wait_for(
        &mut holder,
        TIMEOUT,
        "real narrow build reservation holder ready",
        || ready.exists().then_some(()),
    );
    holder
}

fn release_build_holder(mut holder: ChildGuard) {
    holder.release_stdin();
    let output = holder.wait_output(TIMEOUT, "build reservation holder release");
    assert_eq!(
        output.status.code(),
        Some(0),
        "holder failed: stdout={:?} stderr={:?}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn spawn_helpers(fixture: &Fixture, args: &[&str], budget: &str) -> ChildGuard {
    let mut command = fixture.command(args);
    command
        .env("PSIV_LOCK_UNITS", budget)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    ChildGuard::spawn(command, "psiv-gate helpers")
}

fn queue_dir(lock: &Path) -> PathBuf {
    let mut path = lock.as_os_str().to_os_string();
    path.push(".queue");
    PathBuf::from(path)
}

fn file_is_locked(path: &Path) -> bool {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return false,
        Err(error) => panic!("open {} for lock probe: {error}", path.display()),
    };
    match file.try_lock() {
        Ok(()) => {
            file.unlock().expect("release advisory lock probe");
            false
        }
        Err(TryLockError::WouldBlock) => true,
        Err(TryLockError::Error(error)) => {
            panic!("probe lock {}: {error}", path.display())
        }
    }
}

fn locked_sidecars(lock: &Path) -> Vec<PathBuf> {
    let Some(parent) = lock.parent() else {
        return Vec::new();
    };
    let Some(base) = lock.file_name().and_then(|name| name.to_str()) else {
        return Vec::new();
    };
    let Ok(entries) = fs::read_dir(parent) else {
        return Vec::new();
    };
    let mut held = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        for kind in ["class", "unit", "capture"] {
            let prefix = format!("{base}.{kind}");
            let Some(suffix) = name.strip_prefix(&prefix) else {
                continue;
            };
            if !suffix.is_empty()
                && suffix.bytes().all(|byte| byte.is_ascii_digit())
                && file_is_locked(&entry.path())
            {
                held.push(entry.path());
            }
        }
    }
    held.sort();
    held
}

fn live_queue_entries_for_pid(lock: &Path, pid: u32) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(queue_dir(lock)) else {
        return Vec::new();
    };
    let pid_text = pid.to_string();
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let parts: Vec<&str> = name.splitn(4, '-').collect();
        if parts.len() == 4 && parts[2] == pid_text && parts[3] == "build" && file_is_locked(&path)
        {
            found.push(path);
        }
    }
    found.sort();
    found
}

fn wait_for_queued(helper: &mut ChildGuard, lock: &Path) -> PathBuf {
    let pid = helper.id();
    let what = format!("helpers pid {pid} queued on {}", lock.display());
    wait_for(helper, TIMEOUT, &what, || {
        live_queue_entries_for_pid(lock, pid).into_iter().next()
    })
}

fn assert_reservation_held(lock: &Path) {
    assert!(
        file_is_locked(lock),
        "heavy lock {} is not held",
        lock.display()
    );
    assert!(
        !locked_sidecars(lock).is_empty(),
        "heavy reservation on {} holds no numbered sidecar",
        lock.display()
    );
}

fn assert_reservation_released(lock: &Path) {
    wait_until(
        Duration::from_secs(5),
        &format!("heavy reservation release at {}", lock.display()),
        || (!file_is_locked(lock) && locked_sidecars(lock).is_empty()).then_some(()),
    );
}

fn published_pid(path: &Path) -> Option<u32> {
    let text = fs::read_to_string(path).ok()?;
    let digits = text.trim();
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok().filter(|&pid| pid > 0)
}

fn pid_alive(pid: u32) -> bool {
    match kill(Pid::from_raw(pid as i32), None) {
        Ok(()) => true,
        Err(Errno::ESRCH) => false,
        Err(Errno::EPERM) => true,
        Err(error) => panic!("probe pid {pid}: {error}"),
    }
}

#[derive(Default)]
struct PidCleanupGuard {
    tracked: Vec<(u32, Option<u64>)>,
}

impl PidCleanupGuard {
    fn track(&mut self, pid: u32) {
        let start = read_stat(pid, Path::new(PROC_ROOT))
            .ok()
            .and_then(|stat| stat.start_ticks);
        self.tracked.push((pid, start));
    }
}

impl Drop for PidCleanupGuard {
    fn drop(&mut self) {
        for &(pid, start) in &self.tracked {
            let same = start.is_some_and(|start| {
                read_stat(pid, Path::new(PROC_ROOT))
                    .ok()
                    .and_then(|stat| stat.start_ticks)
                    == Some(start)
            });
            if same {
                let _ = kill(Pid::from_raw(pid as i32), Signal::SIGKILL);
            }
        }
    }
}

#[test]
fn fresh_verifier_and_check_proceed_under_a_real_narrow_build_reservation() {
    let fixture = Fixture::new("helpers-lock-fresh");
    let budget = single_build_budget();
    let workspace = fixture.default_workspace();
    let candidate = fixture.helper_target(&workspace).join("debug").join(NATIVE);
    let request_log = fixture.logs.join("fresh verifier requests.log");
    fixture.write_current_identity(&candidate, &request_log);

    let holder = start_build_holder(&fixture, "fresh", &budget);
    assert_reservation_held(&fixture.lock);

    let fresh = spawn_helpers(&fixture, &["--root", fixture.root_arg(), NATIVE], &budget);
    let fresh_pid = fresh.id();
    let output = fresh.wait_output(TIMEOUT, "fresh verifier lookup under contention");
    assert_mapping(&output, &[(ENV_NATIVE, candidate.as_path())]);
    assert!(
        live_queue_entries_for_pid(&fixture.lock, fresh_pid).is_empty(),
        "fresh helper queued for a heavy reservation"
    );
    assert_no_cargo(&fixture);
    assert_identity_requests(&request_log, 1);
    assert_reservation_held(&fixture.lock);

    let missing_check = spawn_helpers(
        &fixture,
        &["--root", fixture.root_arg(), "--check", SCENE],
        &budget,
    );
    let missing_pid = missing_check.id();
    let refused = missing_check.wait_output(TIMEOUT, "missing --check under contention");
    let stderr = assert_refused(&refused, "missing scene-loads under --check");
    assert!(stderr.contains("psiv-scene-loads"), "{stderr}");
    assert!(
        live_queue_entries_for_pid(&fixture.lock, missing_pid).is_empty(),
        "--check queued for a heavy reservation"
    );
    assert_no_cargo(&fixture);
    assert_identity_requests(&request_log, 1);
    assert_reservation_held(&fixture.lock);

    fs::remove_file(&candidate).expect("remove fresh verifier candidate");
    let missing_again_check = spawn_helpers(
        &fixture,
        &["--root", fixture.root_arg(), "--check", NATIVE],
        &budget,
    );
    let missing_again_pid = missing_again_check.id();
    let refused =
        missing_again_check.wait_output(TIMEOUT, "missing verifier --check under contention");
    assert_refused(&refused, "missing verifier under --check");
    assert!(
        live_queue_entries_for_pid(&fixture.lock, missing_again_pid).is_empty(),
        "missing --check queued for a heavy reservation"
    );
    assert_no_cargo(&fixture);
    assert_reservation_held(&fixture.lock);

    release_build_holder(holder);
    assert_reservation_released(&fixture.lock);
}

#[test]
fn stale_helper_rechecks_under_a_real_build_reservation_before_building() {
    let fixture = Fixture::new("helpers-lock-stale-build");
    let budget = single_build_budget();
    let workspace = fixture.default_workspace();
    let helper_target = fixture.helper_target(&workspace);
    let destination = helper_target.join("debug").join(NATIVE);
    let stale_log = fixture.logs.join("stale verifier requests.log");
    write_identity_script(
        &destination,
        &stale_log,
        r#"{"rust/Cargo.toml":"stale"}"#,
        0,
    );
    let built_source = fixture.logs.join("fresh built verifier");
    let built_log = fixture.logs.join("fresh built verifier requests.log");
    let response = serde_json::to_string(&fixture.identity).expect("serialize identity");
    write_identity_script(&built_source, &built_log, &response, 0);
    fixture.install_cargo(&CargoPlan {
        clean_removes: vec![destination.clone()],
        installs: vec![Install::overwrite(built_source, destination.clone())],
        build_report: vec![
            fixture.artifact_line("psiv-native-verify", NATIVE, &destination),
            json!({"reason": "build-finished", "success": true}).to_string(),
        ],
        ..CargoPlan::default()
    });

    let holder = start_build_holder(&fixture, "stale", &budget);
    assert_reservation_held(&fixture.lock);
    let mut helper = spawn_helpers(&fixture, &["--root", fixture.root_arg(), NATIVE], &budget);
    wait_for_queued(&mut helper, &fixture.lock);
    let helper_pid = helper.id();
    assert_identity_requests(&stale_log, 1);
    assert_no_cargo(&fixture);

    release_build_holder(holder);
    let output = helper.wait_output(TIMEOUT, "stale helper build after reservation release");
    assert!(
        live_queue_entries_for_pid(&fixture.lock, helper_pid).is_empty(),
        "helper left a queue entry after being granted the reservation"
    );
    assert_mapping(&output, &[(ENV_NATIVE, destination.as_path())]);
    let calls = fixture.cargo_calls();
    assert_eq!(calls.len(), 2, "expected clean then build: {calls:?}");
    assert_clean_call(&calls[0], &fixture, &helper_target, &["psiv-native-verify"]);
    assert_build_call(&calls[1], &fixture, &helper_target, &["psiv-native-verify"]);
    assert_identity_requests(&stale_log, 2);
    assert_identity_requests(&built_log, 1);
    assert_reservation_released(&fixture.lock);
}

#[test]
fn stale_helper_rechecks_after_a_peer_publishes_during_the_wait_without_cargo() {
    let fixture = Fixture::new("helpers-lock-peer");
    let budget = single_build_budget();
    let workspace = fixture.default_workspace();
    let destination = fixture.helper_target(&workspace).join("debug").join(NATIVE);
    let stale_log = fixture.logs.join("peer stale requests.log");
    write_identity_script(
        &destination,
        &stale_log,
        r#"{"rust/Cargo.toml":"stale"}"#,
        0,
    );
    let peer_source = fixture.logs.join("peer published verifier");
    let peer_log = fixture.logs.join("peer published verifier requests.log");
    let response = serde_json::to_string(&fixture.identity).expect("serialize identity");
    write_identity_script(&peer_source, &peer_log, &response, 0);

    let holder = start_build_holder(&fixture, "peer", &budget);
    assert_reservation_held(&fixture.lock);
    let mut helper = spawn_helpers(&fixture, &["--root", fixture.root_arg(), NATIVE], &budget);
    wait_for_queued(&mut helper, &fixture.lock);
    let helper_pid = helper.id();
    assert_identity_requests(&stale_log, 1);
    assert_no_cargo(&fixture);

    fs::rename(&peer_source, &destination).expect("publish peer-built verifier");
    assert_identity_requests(&peer_log, 0);
    release_build_holder(holder);
    let output = helper.wait_output(TIMEOUT, "recheck after peer build");
    assert!(
        live_queue_entries_for_pid(&fixture.lock, helper_pid).is_empty(),
        "helper left a queue entry after being granted the reservation"
    );
    assert_mapping(&output, &[(ENV_NATIVE, destination.as_path())]);
    assert_no_cargo(&fixture);
    assert_identity_requests(&stale_log, 1);
    assert_identity_requests(&peer_log, 1);
    assert_reservation_released(&fixture.lock);
}

#[test]
fn interruption_reaps_a_stubborn_descendant_and_releases_the_build_reservation() {
    for signal in [Signal::SIGTERM, Signal::SIGINT] {
        let fixture = Fixture::new(&format!("helpers-lock-interrupt-{}", signal as i32));
        let budget = single_build_budget();
        let workspace = fixture.default_workspace();
        let destination = fixture.helper_target(&workspace).join("debug").join(NATIVE);
        let cargo_pid_file = fixture.logs.join("cargo direct pid");
        let stubborn_pid_file = fixture.logs.join("stubborn descendant pid");
        let stubborn_ready = fixture.logs.join("stubborn descendant ready");
        let cargo = format!(
            "#!/bin/sh\n\
             if [ \"$1\" = build ]; then\n\
             \tprintf '%s\\n' \"$$\" > {cargo_pid}\n\
             \t(\n\
             \t\ttrap '' TERM INT HUP\n\
             \t\t: > {stubborn_ready}\n\
             \t\twhile :; do sleep 1; done\n\
             \t) &\n\
             \tstubborn=$!\n\
             \tprintf '%s\\n' \"$stubborn\" > {stubborn_pid}\n\
             \twait\n\
             fi\n\
             exit 96\n",
            cargo_pid = shell_quote(root_string(&cargo_pid_file)),
            stubborn_pid = shell_quote(root_string(&stubborn_pid_file)),
            stubborn_ready = shell_quote(root_string(&stubborn_ready)),
        );
        write_executable(&fixture.bin_dir.join("cargo"), &cargo);

        let mut helper = spawn_helpers(&fixture, &["--root", fixture.root_arg(), NATIVE], &budget);
        let mut cleanup = PidCleanupGuard::default();
        let (cargo_pid, stubborn_pid) = wait_for(
            &mut helper,
            TIMEOUT,
            "cargo build and stubborn descendant",
            || {
                let cargo_pid = published_pid(&cargo_pid_file)?;
                let stubborn_pid = published_pid(&stubborn_pid_file)?;
                stubborn_ready.exists().then_some((cargo_pid, stubborn_pid))
            },
        );
        cleanup.track(cargo_pid);
        cleanup.track(stubborn_pid);
        assert_ne!(cargo_pid, stubborn_pid);
        assert_ne!(cargo_pid, helper.id());
        assert_ne!(stubborn_pid, helper.id());
        assert!(pid_alive(cargo_pid));
        assert!(pid_alive(stubborn_pid));
        assert_reservation_held(&fixture.lock);
        assert!(
            !destination.exists(),
            "unfinished build published a verifier"
        );

        helper.send_signal(signal);
        wait_until(TIMEOUT, "direct cargo child killed", || {
            (!pid_alive(cargo_pid)).then_some(())
        });
        assert!(
            pid_alive(stubborn_pid),
            "{signal:?}: stubborn descendant left grace too early"
        );
        assert!(
            helper.poll_exit().is_none(),
            "{signal:?}: helpers exited before reaping its descendant"
        );
        assert_reservation_held(&fixture.lock);

        let output = helper.wait_output(REAP_TIMEOUT, "helpers interruption cleanup");
        assert_eq!(
            output.status.code(),
            Some(128 + signal as i32),
            "{signal:?}: stdout={:?} stderr={:?}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            output.stdout.is_empty(),
            "{signal:?}: unexpected stdout {:?}",
            output.stdout
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains(&format!("stopped by signal {}", signal as i32)),
            "{signal:?}: {stderr}"
        );
        wait_until(Duration::from_secs(5), "stubborn descendant reaped", || {
            (!pid_alive(stubborn_pid)).then_some(())
        });
        assert!(
            !destination.exists(),
            "interrupted build published a verifier"
        );
        assert_reservation_released(&fixture.lock);
    }
}
