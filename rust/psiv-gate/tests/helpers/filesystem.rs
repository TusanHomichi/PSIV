//! Non-regular helper inputs and workspace-target preservation controls.

use crate::support::{
    CargoPlan, ENV_NATIVE, Fixture, Install, MANIFEST, NATIVE, assert_build_call,
    assert_clean_call, assert_identity_requests, assert_mapping, assert_no_hold_or_build,
    assert_refused, root_string, write_file, write_identity_script,
};
use nix::sys::signal::{Signal, kill};
use nix::sys::stat::Mode;
use nix::unistd::{Pid, mkfifo};
use serde_json::json;
use std::fs;
use std::os::unix::fs::symlink;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(10);
const POLL_STEP: Duration = Duration::from_millis(10);

struct BoundedChild {
    child: Option<Child>,
    label: String,
}

impl BoundedChild {
    fn spawn(mut command: Command, label: &str) -> Self {
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0);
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
        match child.try_wait() {
            Ok(status) => status,
            Err(error) => panic!("poll {label}: {error}"),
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
            let pgid = i32::try_from(child.id()).expect("child pid fits in i32");
            let _ = kill(Pid::from_raw(-pgid), Signal::SIGKILL);
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for BoundedChild {
    fn drop(&mut self) {
        self.terminate();
    }
}

fn run_helpers_bounded(fixture: &Fixture, flags: &[&str], label: &str) -> Output {
    let mut args = vec!["--root", fixture.root_arg()];
    args.extend_from_slice(flags);
    args.push(NATIVE);
    let command = fixture.command(&args);
    BoundedChild::spawn(command, label).wait_output(TIMEOUT, label)
}

fn replace_with_directory(path: &Path) {
    fs::remove_file(path)
        .unwrap_or_else(|error| panic!("remove input {}: {error}", path.display()));
    fs::create_dir(path).unwrap_or_else(|error| panic!("mkdir {}: {error}", path.display()));
}

fn replace_with_symlink_loop(path: &Path) {
    fs::remove_file(path)
        .unwrap_or_else(|error| panic!("remove input {}: {error}", path.display()));
    let name = path.file_name().expect("input path has a file name");
    symlink(Path::new(name), path)
        .unwrap_or_else(|error| panic!("symlink loop at {}: {error}", path.display()));
}

fn replace_with_fifo(path: &Path) {
    fs::remove_file(path)
        .unwrap_or_else(|error| panic!("remove input {}: {error}", path.display()));
    mkfifo(path, Mode::S_IRUSR | Mode::S_IWUSR)
        .unwrap_or_else(|error| panic!("mkfifo {}: {error}", path.display()));
}

#[test]
fn non_regular_manifest_and_identity_inputs_fail_clearly_before_probe_or_cargo() {
    let inputs = [
        ("manifest", MANIFEST),
        ("input", "rust/psiv-compare/Cargo.toml"),
    ];
    type ReplaceInput = fn(&Path);
    let kinds: [(&str, ReplaceInput); 3] = [
        ("directory", replace_with_directory),
        ("loop", replace_with_symlink_loop),
        ("fifo", replace_with_fifo),
    ];
    for (input_label, relative) in inputs {
        for (kind_label, prepare) in kinds {
            for (flag_label, flags) in [("lookup", &[][..]), ("check", &["--check"][..])] {
                let label = format!("helpers-fs-{input_label}-{kind_label}-{flag_label}");
                let fixture = Fixture::new(&label);
                let workspace = fixture.default_workspace();
                let candidate = fixture.helper_target(&workspace).join("debug").join(NATIVE);
                let request_log = fixture.logs.join("candidate identity requests.log");
                // A current candidate exists, but freshness cannot be established
                // without reading the replaced input. It must not be probed.
                fixture.write_current_identity(&candidate, &request_log);

                let path = fixture.root.join(relative);
                prepare(&path);
                let what = format!("{input_label} {kind_label} under {flag_label}");
                let output = run_helpers_bounded(&fixture, flags, &what);
                let stderr = assert_refused(&output, &what);
                assert!(
                    stderr.starts_with("psiv-gate helpers: "),
                    "{what}: expected helper diagnostic, got {stderr:?}"
                );
                assert!(
                    stderr.contains(root_string(&path)),
                    "{what}: diagnostic does not name {}: {stderr}",
                    path.display()
                );
                if kind_label != "loop" {
                    assert!(
                        stderr.contains("not a regular build input"),
                        "{what}: expected non-regular input refusal, got {stderr}"
                    );
                }
                assert!(
                    !stderr.contains("missing or stale"),
                    "{what}: refused as missing instead of non-regular: {stderr}"
                );
                assert_no_hold_or_build(&fixture);
                assert_identity_requests(&request_log, 0);
                assert!(
                    candidate.exists(),
                    "{what}: refused probe removed the candidate {}",
                    candidate.display()
                );
            }
        }
    }
}

#[test]
fn successful_verifier_refresh_preserves_unrelated_workspace_target_sentinels() {
    let fixture = Fixture::new("helpers-fs-workspace-sentinels");
    let workspace = fixture.default_workspace();
    let helper_target = fixture.helper_target(&workspace);
    let destination = helper_target.join("debug").join(NATIVE);
    let stale_log = fixture.logs.join("stale refresh requests.log");
    write_identity_script(
        &destination,
        &stale_log,
        r#"{"rust/Cargo.toml":"stale"}"#,
        0,
    );
    let built_source = fixture.logs.join("rebuilt verifier source");
    let built_log = fixture.logs.join("rebuilt verifier requests.log");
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

    let sentinels = [
        (
            workspace.join("debug/deps/gate-test"),
            b"running gate test".as_slice(),
        ),
        (
            workspace.join("release/deps/unrelated.rlib"),
            b"unrelated release artifact".as_slice(),
        ),
        (
            workspace.join("sentinel.txt"),
            b"workspace target marker".as_slice(),
        ),
    ];
    for (path, contents) in &sentinels {
        write_file(path, contents);
    }

    let output = fixture.helpers(&[], &[NATIVE]);
    assert_mapping(&output, &[(ENV_NATIVE, destination.as_path())]);
    let calls = fixture.cargo_calls();
    assert_eq!(
        calls.len(),
        2,
        "expected one clean and one build: {calls:?}"
    );
    assert_clean_call(&calls[0], &fixture, &helper_target, &["psiv-native-verify"]);
    assert_build_call(&calls[1], &fixture, &helper_target, &["psiv-native-verify"]);
    assert_identity_requests(&stale_log, 2);
    assert_identity_requests(&built_log, 1);
    for (path, contents) in &sentinels {
        let actual = fs::read(path)
            .unwrap_or_else(|error| panic!("read sentinel {}: {error}", path.display()));
        assert_eq!(
            actual.as_slice(),
            *contents,
            "sentinel {} was altered or removed",
            path.display()
        );
    }
}
