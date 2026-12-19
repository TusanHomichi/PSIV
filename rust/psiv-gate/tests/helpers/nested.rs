//! Inherited narrow and eligible heavy-lock reservations for `psiv-gate helpers`.
//!
//! Run the helper through a real `psiv-gate lock run` so it receives the
//! exported holder markers and can verify the holder's real descriptors.

use crate::support::{
    CargoPlan, ENV_NATIVE, ENV_ORACLE, ENV_SCENE, EXE, Fixture, Install, NATIVE, assert_build_call,
    assert_clean_call, assert_identity_requests, assert_mapping, assert_no_cargo, assert_refused,
    write_identity_script,
};
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use psiv_gate::admission::queue_dir;
use serde_json::json;
use std::env;
use std::fs;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

mod parallel;

const TIMEOUT: Duration = Duration::from_secs(10);
const POLL_STEP: Duration = Duration::from_millis(10);

const NARROW: [(&str, Option<usize>, &[&str]); 2] = [
    ("python", None, &["class0"]),
    ("capture", Some(1), &["capture0", "class0"]),
];
const ELIGIBLE: [(&str, &[&str]); 2] = [("exclusive", &[]), ("build", &["class0"])];

struct ChildGuard {
    child: Option<Child>,
    label: String,
}

impl ChildGuard {
    fn spawn(mut command: Command, label: &str) -> Self {
        command.process_group(0);
        let child = command
            .spawn()
            .unwrap_or_else(|error| panic!("spawn {label}: {error}"));
        Self {
            child: Some(child),
            label: label.to_owned(),
        }
    }

    fn poll_exit(&mut self) -> Option<ExitStatus> {
        let label = self.label.clone();
        let child = self.child.as_mut()?;
        child
            .try_wait()
            .unwrap_or_else(|error| panic!("poll {label}: {error}"))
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
            let pgid = i32::try_from(child.id()).expect("child pid fits in i32");
            let _ = kill(Pid::from_raw(-pgid), Signal::SIGKILL);
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        self.terminate();
    }
}

fn lock_run_command(fixture: &Fixture) -> Command {
    with_fixture_env(fixture, Command::new(EXE))
}

fn with_fixture_env(fixture: &Fixture, mut command: Command) -> Command {
    command.current_dir(&fixture.caller);
    let mut paths = vec![fixture.bin_dir.clone()];
    if let Some(raw) = env::var_os("PATH") {
        paths.extend(env::split_paths(&raw));
    }
    command.env("PATH", env::join_paths(paths).expect("join test PATH"));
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
    command
}

fn run_helpers_under_lock(
    fixture: &Fixture,
    class: &str,
    slots: Option<usize>,
    flags: &[&str],
    names: &[&str],
) -> Output {
    let mut command = lock_run_command(fixture);
    command.args(["lock", "run", "--class", class]);
    if let Some(slots) = slots {
        command.arg("--slots").arg(slots.to_string());
    }
    command.arg("--");
    command.arg(EXE);
    command.arg("helpers");
    command.arg("--root");
    command.arg(fixture.root_arg());
    command.args(flags);
    command.args(names);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let child = ChildGuard::spawn(command, "psiv-gate lock run");
    child.wait_output(
        TIMEOUT,
        &format!("helpers under inherited {class} reservation"),
    )
}

fn numbered_sidecars(lock: &Path) -> Vec<String> {
    let parent = lock.parent().expect("lock has parent");
    let name = lock
        .file_name()
        .and_then(|name| name.to_str())
        .expect("lock name is UTF-8");
    let mut found = Vec::new();
    for entry in fs::read_dir(parent).expect("read lock directory") {
        let entry = entry.expect("read lock directory entry");
        let file_name = entry.file_name();
        let Some(file_name) = file_name.to_str() else {
            continue;
        };
        let Some(rest) = file_name
            .strip_prefix(name)
            .and_then(|rest| rest.strip_prefix('.'))
        else {
            continue;
        };
        for kind in ["class", "unit", "capture"] {
            let Some(index) = rest.strip_prefix(kind) else {
                continue;
            };
            if !index.is_empty() && index.bytes().all(|byte| byte.is_ascii_digit()) {
                found.push(format!("{kind}{index}"));
            }
        }
    }
    found.sort();
    found
}

fn assert_sidecars(lock: &Path, expected: &[&str]) {
    let expected: Vec<String> = expected.iter().map(|suffix| (*suffix).to_owned()).collect();
    assert_eq!(
        numbered_sidecars(lock),
        expected,
        "unexpected numbered lock sidecars at {}",
        lock.display()
    );
}

fn assert_queue_empty(lock: &Path) {
    let dir = queue_dir(lock);
    let entries: Vec<String> = match fs::read_dir(&dir) {
        Ok(entries) => entries
            .map(|entry| {
                entry
                    .expect("read queue entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => panic!("read queue {}: {error}", dir.display()),
    };
    assert!(
        entries.is_empty(),
        "unexpected queue entries in {}: {entries:?}",
        dir.display()
    );
}

#[test]
fn fresh_verifier_and_check_reuse_under_inherited_narrow_reservations() {
    for (class, slots, sidecars) in NARROW {
        let fixture = Fixture::new(&format!("helpers-nested-fresh-{class}"));
        let workspace = fixture.default_workspace();
        let candidate = fixture.helper_target(&workspace).join("debug").join(NATIVE);
        let request_log = fixture.logs.join("fresh verifier requests.log");
        fixture.write_current_identity(&candidate, &request_log);

        for (label, flags) in [("lookup", &[][..]), ("--check", &["--check"][..])] {
            let output = run_helpers_under_lock(&fixture, class, slots, flags, &[NATIVE]);
            assert_mapping(&output, &[(ENV_NATIVE, candidate.as_path())]);
            assert_no_cargo(&fixture);
            assert_sidecars(&fixture.lock, sidecars);
            assert_queue_empty(&fixture.lock);
            assert_identity_requests(&request_log, if label == "lookup" { 1 } else { 2 });
        }
        assert!(!fixture.root.join("build").exists());
        assert!(!fixture.caller.join("build").exists());
    }
}

#[test]
fn stale_helper_refuses_build_under_inherited_narrow_reservations() {
    for (class, slots, sidecars) in NARROW {
        let fixture = Fixture::new(&format!("helpers-nested-stale-{class}"));
        let workspace = fixture.default_workspace();
        let destination = fixture.helper_target(&workspace).join("debug").join(NATIVE);
        let stale_log = fixture.logs.join("stale verifier requests.log");
        write_identity_script(
            &destination,
            &stale_log,
            r#"{"rust/Cargo.toml":"stale"}"#,
            0,
        );

        let output = run_helpers_under_lock(&fixture, class, slots, &[], &[NATIVE]);
        let stderr = assert_refused(&output, &format!("stale helper under inherited {class}"));
        assert!(
            stderr.contains(&format!("started under a {class}-class holder")),
            "{class}: {stderr}"
        );
        assert!(stderr.contains(NATIVE), "{class}: {stderr}");
        assert_no_cargo(&fixture);
        assert_identity_requests(&stale_log, 1);
        assert!(
            destination.exists(),
            "{class}: refused build removed candidate"
        );
        assert_sidecars(&fixture.lock, sidecars);
        assert_queue_empty(&fixture.lock);
    }
}

#[test]
fn stale_helper_builds_under_inherited_eligible_reservations() {
    for (class, sidecars) in ELIGIBLE {
        let fixture = Fixture::new(&format!("helpers-nested-build-{class}"));
        let workspace = fixture.default_workspace();
        let helper_target = fixture.helper_target(&workspace);
        let destination = helper_target.join("debug").join(NATIVE);
        let (stale_log, built_log) = install_refresh(&fixture, &destination);
        let output = run_helpers_under_lock(&fixture, class, None, &[], &[NATIVE]);
        assert_mapping(&output, &[(ENV_NATIVE, destination.as_path())]);
        let calls = fixture.cargo_calls();
        assert_eq!(
            calls.len(),
            2,
            "{class}: expected clean then build: {calls:?}"
        );
        assert_clean_call(&calls[0], &fixture, &helper_target, &["psiv-native-verify"]);
        assert_build_call(&calls[1], &fixture, &helper_target, &["psiv-native-verify"]);
        assert_identity_requests(&stale_log, 2);
        assert_identity_requests(&built_log, 1);
        assert_sidecars(&fixture.lock, sidecars);
        assert_queue_empty(&fixture.lock);
    }
}

#[test]
fn exclusive_reservation_ignores_workspace_verifier_and_builds_in_helper_target() {
    let fixture = Fixture::new("helpers-nested-exclusive-isolated");
    let workspace = fixture.default_workspace();
    let workspace_candidate = workspace.join("debug").join(NATIVE);
    let workspace_log = fixture.logs.join("workspace verifier requests.log");
    fixture.write_current_identity(&workspace_candidate, &workspace_log);

    // Outside an inherited exclusive reservation, the current workspace binary is accepted.
    let control = fixture.helpers(&["--check"], &[NATIVE]);
    assert_mapping(&control, &[(ENV_NATIVE, workspace_candidate.as_path())]);
    assert_no_cargo(&fixture);
    assert_identity_requests(&workspace_log, 1);

    // Under an inherited exclusive reservation, --check ignores the workspace binary.
    let checked = run_helpers_under_lock(&fixture, "exclusive", None, &["--check"], &[NATIVE]);
    assert_refused(&checked, "workspace candidate under exclusive lock");
    assert_no_cargo(&fixture);
    assert_identity_requests(&workspace_log, 1);

    // Building under exclusive writes into rust-helpers and never probes the workspace binary.
    let helper_target = fixture.helper_target(&workspace);
    let helper_destination = helper_target.join("debug").join(NATIVE);
    let built_source = fixture.logs.join("isolated built verifier");
    let built_log = fixture.logs.join("isolated built verifier requests.log");
    let response = serde_json::to_string(&fixture.identity).expect("serialize identity");
    write_identity_script(&built_source, &built_log, &response, 0);
    fixture.install_cargo(&CargoPlan {
        installs: vec![Install::overwrite(built_source, helper_destination.clone())],
        build_report: vec![
            fixture.artifact_line("psiv-native-verify", NATIVE, &helper_destination),
            json!({"reason": "build-finished", "success": true}).to_string(),
        ],
        ..CargoPlan::default()
    });

    let built = run_helpers_under_lock(&fixture, "exclusive", None, &[], &[NATIVE]);
    assert_mapping(&built, &[(ENV_NATIVE, helper_destination.as_path())]);
    let calls = fixture.cargo_calls();
    assert_eq!(calls.len(), 1, "expected single build call: {calls:?}");
    assert_build_call(&calls[0], &fixture, &helper_target, &["psiv-native-verify"]);
    assert_identity_requests(&workspace_log, 1);
    assert_identity_requests(&built_log, 1);
    assert_queue_empty(&fixture.lock);
}

fn install_refresh(
    fixture: &Fixture,
    destination: &Path,
) -> (std::path::PathBuf, std::path::PathBuf) {
    let stale_log = fixture.logs.join("stale verifier requests.log");
    write_identity_script(destination, &stale_log, r#"{"rust/Cargo.toml":"stale"}"#, 0);
    let built_source = fixture.logs.join("fresh built verifier");
    let built_log = fixture.logs.join("fresh built verifier requests.log");
    let response = serde_json::to_string(&fixture.identity).expect("serialize identity");
    write_identity_script(&built_source, &built_log, &response, 0);
    fixture.install_cargo(&CargoPlan {
        clean_removes: vec![destination.to_owned()],
        installs: vec![Install::overwrite(built_source, destination.to_owned())],
        build_report: vec![
            fixture.artifact_line("psiv-native-verify", NATIVE, destination),
            json!({"reason": "build-finished", "success": true}).to_string(),
        ],
        ..CargoPlan::default()
    });

    (stale_log, built_log)
}
