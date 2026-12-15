//! `psiv-check candidate`: step order, heavy-lock dispatch, refusals,
//! overrides, `CARGO_TARGET_DIR` / space-safe argv, signal & spawn failure
//! continuation, route facts, receipts, supervision, and verdicts.

mod common;
#[cfg(target_os = "linux")]
#[path = "candidate/e2e.rs"]
mod e2e;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use psiv_check::candidate::{
    self, BUILD_LOCK_CLASS, Config, GATE_BINARY_ENV, NATIVE_VERIFY_BINARY_ENV, OWN_LOCK_CLASS,
    Options, ProcessRunner, Receipt, Runner, StepSpec,
};
use serde_json::json;
use sha2::{Digest as _, Sha256};

use common::Repo;

/// Make a throwaway repo with `.gitignore` ignoring `build/` and one clean commit.
pub(crate) fn clean_repo(label: &str) -> Repo {
    let repo = Repo::new(label);
    repo.write(".gitignore", "build/\n");
    repo.git(&["add", ".gitignore"]);
    repo.git(&[
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@example.invalid",
        "-c",
        "commit.gpgsign=false",
        "commit",
        "-q",
        "-m",
        "init",
    ]);
    repo
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

pub(crate) fn read_single_receipt(repo: &Repo) -> (PathBuf, Receipt) {
    let candidate_dir = repo.path("build/candidate");
    let mut found = Vec::new();
    for entry in fs::read_dir(&candidate_dir)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", candidate_dir.display()))
    {
        let path = entry.expect("dir entry").path().join("receipt.json");
        if path.is_file() {
            found.push(path);
        }
    }
    assert_eq!(found.len(), 1, "expected one receipt.json, found {found:?}");
    let path = found.pop().expect("one receipt");
    let text = fs::read_to_string(&path).expect("read receipt");
    let receipt: Receipt = serde_json::from_str(&text).expect("parse receipt");
    (path, receipt)
}

#[derive(Debug, Clone)]
struct RecordedStep {
    name: &'static str,
    holds_lock: bool,
    lock_class: Option<&'static str>,
    program: PathBuf,
    args: Vec<OsString>,
    env: Vec<(OsString, OsString)>,
    log_rel: PathBuf,
}

struct FakeRunner {
    parent_error: Option<String>,
    codes: BTreeMap<&'static str, i32>,
    route_result: Option<String>,
    route_digest: Option<String>,
    corrupt_report: bool,
    chapters: Vec<&'static str>,
    parent_checks: Mutex<usize>,
    calls: Mutex<Vec<RecordedStep>>,
}

impl FakeRunner {
    fn ok() -> Self {
        Self {
            parent_error: None,
            codes: BTreeMap::new(),
            route_result: Some("completed".to_owned()),
            route_digest: Some("abc".to_owned()),
            corrupt_report: false,
            chapters: vec!["one", "two"],
            parent_checks: Mutex::new(0),
            calls: Mutex::new(Vec::new()),
        }
    }

    fn recorded(&self) -> Vec<RecordedStep> {
        self.calls.lock().expect("lock calls").clone()
    }

    fn parent_check_count(&self) -> usize {
        *self.parent_checks.lock().expect("lock checks")
    }
}

impl Runner for FakeRunner {
    fn check_parent(&self, _config: &Config) -> Result<(), String> {
        *self.parent_checks.lock().expect("lock checks") += 1;
        match &self.parent_error {
            Some(error) => Err(error.clone()),
            None => Ok(()),
        }
    }

    fn run_step(
        &self,
        config: &Config,
        step: &StepSpec,
        log_rel: &Path,
        _stderr: &mut dyn Write,
    ) -> i32 {
        self.calls.lock().expect("lock calls").push(RecordedStep {
            name: step.name,
            holds_lock: step.holds_heavy_lock(),
            lock_class: step.lock_class,
            program: step.program.clone(),
            args: step.args.clone(),
            env: step.env.clone(),
            log_rel: log_rel.to_path_buf(),
        });
        let log_abs = config.root.join(log_rel);
        let mut text = String::new();
        match step.name {
            "route" => {
                let route_dir = log_abs.parent().expect("log parent").join("route");
                fs::create_dir_all(&route_dir).expect("mkdir route");
                if self.corrupt_report {
                    fs::write(route_dir.join("report.json"), "{not json").expect("write corrupt");
                } else if self.route_result.is_some() || self.route_digest.is_some() {
                    let report = json!({
                        "result": self.route_result,
                        "digest": self.route_digest,
                    });
                    fs::write(route_dir.join("report.json"), report.to_string())
                        .expect("write report");
                }
                fs::write(route_dir.join("run.tape"), b"tape").expect("write tape");
                for chapter in &self.chapters {
                    text.push_str(&format!("chapter {chapter}: 10 frames, 0 battles\n"));
                }
            }
            "resume" => {
                text.push_str("resume check: 9 of 9 resumes completed; summary=build/resume/x\n");
            }
            "flash-attack" | "gate" => {
                text.push_str(&format!(
                    "{} done; receipt=build/{}/x\n",
                    step.name, step.name
                ));
            }
            _ => {}
        }
        fs::write(&log_abs, text).expect("write step log");
        self.codes.get(step.name).copied().unwrap_or(0)
    }
}

fn test_config(repo: &Repo, options: Options) -> Config {
    Config {
        root: repo.root.clone(),
        options,
        target_dir: None,
        current_exe: PathBuf::from("/fake/bin dir/psiv-check"),
        gate_binary: None,
        native_verify_binary: None,
        heavy_lock: None,
        stamp: Some("20261212T000000Z".to_owned()),
    }
}

#[test]
fn all_steps_pass_in_order_and_only_build_holds_the_heavy_lock() {
    let repo = clean_repo("all-pass");
    let runner = FakeRunner::ok();
    let config = test_config(
        &repo,
        Options {
            expect_digest: Some("abc".to_owned()),
            expect_chapters: Some(2),
            allow_dirty: false,
        },
    );
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let ok = candidate::run(&config, &runner, &mut stdout, &mut stderr).expect("candidate run");
    assert!(ok, "stdout: {}", String::from_utf8_lossy(&stdout));
    assert_eq!(runner.parent_check_count(), 1);

    let calls = runner.recorded();
    let names: Vec<&str> = calls.iter().map(|c| c.name).collect();
    assert_eq!(
        names,
        [
            "build",
            "route",
            "resume",
            "issue-refs",
            "flash-attack",
            "gate"
        ]
    );
    let held: Vec<bool> = calls.iter().map(|c| c.holds_lock).collect();
    assert_eq!(held, [true, false, false, false, false, false]);
    let recorded_classes: Vec<Option<&str>> = calls.iter().map(|c| c.lock_class).collect();
    assert_eq!(
        recorded_classes,
        [
            Some(BUILD_LOCK_CLASS),
            None,
            None,
            None,
            Some(OWN_LOCK_CLASS),
            Some(OWN_LOCK_CLASS),
        ]
    );
    assert!(calls[0].log_rel.ends_with("build.log"));
    assert!(calls[5].log_rel.ends_with("gate.log"));

    // Build step provisions campaign, native-verify, and gate under CARGO_BUILD_JOBS=2.
    assert!(
        calls[0]
            .env
            .contains(&(OsString::from("CARGO_BUILD_JOBS"), OsString::from("2")))
    );
    let target = Path::new("rust/target")
        .join("psiv-candidate")
        .join(calls[0].log_rel.parent().unwrap().file_name().unwrap());
    assert!(calls[0].env.contains(&(
        OsString::from("CARGO_BUILD_BUILD_DIR"),
        target.as_os_str().to_owned()
    )));
    assert_eq!(
        calls[0].args,
        [
            "build",
            "--release",
            "--locked",
            "--manifest-path",
            "rust/Cargo.toml",
            "-p",
            "psiv-campaign",
            "-p",
            "psiv-native-verify",
            "-p",
            "psiv-gate",
            "--target-dir",
            target.to_str().unwrap(),
            "--message-format=json-render-diagnostics",
        ]
        .into_iter()
        .map(OsString::from)
        .collect::<Vec<_>>()
    );
    assert_eq!(calls[3].program, PathBuf::from("/fake/bin dir/psiv-check"));
    assert_eq!(calls[3].args[0], OsString::from("issues"));
    assert_eq!(calls[3].args[1], OsString::from("--cache"));
    assert_eq!(
        calls[4].program,
        candidate::native_verify_binary(Some(&target))
    );
    assert_eq!(calls[4].args, vec![OsString::from("flash-attack")]);
    assert_eq!(calls[5].program, candidate::gate_binary(Some(&target)));
    assert_eq!(
        calls[5].args,
        vec![OsString::from("gate"), OsString::from("--wait")]
    );

    let (_, receipt) = read_single_receipt(&repo);
    assert_eq!(receipt.sha.len(), 40);
    assert!(receipt.dirty.is_empty());
    let lock_classes: Vec<Option<&str>> = receipt
        .steps
        .iter()
        .map(|s| s.lock_class.as_deref())
        .collect();
    assert_eq!(
        lock_classes,
        [
            Some(BUILD_LOCK_CLASS),
            None,
            None,
            None,
            Some(OWN_LOCK_CLASS),
            Some(OWN_LOCK_CLASS),
        ]
    );
    assert_eq!(receipt.route.result.as_deref(), Some("completed"));
    assert_eq!(receipt.route.digest.as_deref(), Some("abc"));
    assert_eq!(receipt.route.chapters, Some(2));
    assert_eq!(receipt.route.frames, Some(20));
    assert_eq!(
        receipt.route.tape_sha256.as_deref(),
        Some(sha256_hex(b"tape").as_str())
    );
    assert_eq!(receipt.expect.digest.as_deref(), Some("abc"));
    assert_eq!(receipt.expect.chapters, Some(2));
    assert!(receipt.failures.is_empty());
    assert_eq!(receipt.steps[2].receipt.as_deref(), Some("build/resume/x"));
    assert_eq!(
        receipt.steps[4].receipt.as_deref(),
        Some("build/flash-attack/x")
    );
    assert_eq!(receipt.steps[5].receipt.as_deref(), Some("build/gate/x"));

    let out = String::from_utf8_lossy(&stdout);
    assert!(out.contains(" OK; route completed 2 chapters digest abc; receipt="));
}

#[test]
fn digest_and_chapter_mismatches_and_bad_route_result_fail_with_receipt() {
    let repo = clean_repo("expect-fail");
    let mut runner = FakeRunner::ok();
    runner.route_digest = Some("def".to_owned());
    let config = test_config(
        &repo,
        Options {
            expect_digest: Some("abc".to_owned()),
            expect_chapters: Some(3),
            allow_dirty: false,
        },
    );
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let ok = candidate::run(&config, &runner, &mut stdout, &mut stderr).expect("run completes");
    assert!(!ok);
    let (_, receipt) = read_single_receipt(&repo);
    assert!(
        receipt
            .failures
            .contains(&"route digest def != expected abc".to_owned())
    );
    assert!(
        receipt
            .failures
            .contains(&"route chapters 2 != expected 3".to_owned())
    );

    // Corrupt report.json does not crash receipt writing and fails with route result None.
    let repo2 = clean_repo("corrupt-report");
    let mut runner2 = FakeRunner::ok();
    runner2.corrupt_report = true;
    let config2 = test_config(&repo2, Options::default());
    let mut out2 = Vec::new();
    let mut err2 = Vec::new();
    let ok2 = candidate::run(&config2, &runner2, &mut out2, &mut err2).expect("run completes");
    assert!(!ok2);
    let (_, receipt2) = read_single_receipt(&repo2);
    assert!(
        receipt2
            .failures
            .contains(&"route result None, not 'completed'".to_owned())
    );
}

#[test]
fn failing_step_fails_but_later_steps_still_run() {
    let repo = clean_repo("continue-on-fail");
    let mut runner = FakeRunner::ok();
    runner.codes.insert("flash-attack", 1);
    let config = test_config(&repo, Options::default());
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let ok = candidate::run(&config, &runner, &mut stdout, &mut stderr).expect("run completes");
    assert!(!ok);
    let names: Vec<&str> = runner.recorded().iter().map(|c| c.name).collect();
    assert_eq!(
        names,
        [
            "build",
            "route",
            "resume",
            "issue-refs",
            "flash-attack",
            "gate"
        ]
    );
    let (_, receipt) = read_single_receipt(&repo);
    assert!(
        receipt
            .failures
            .contains(&"step flash-attack exited 1".to_owned())
    );
}

#[test]
fn resume_check_runs_on_route_step_run_and_its_failure_fails() {
    let repo = clean_repo("resume-fail");
    let mut runner = FakeRunner::ok();
    runner.codes.insert("resume", 1);
    let config = test_config(&repo, Options::default());
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let ok = candidate::run(&config, &runner, &mut stdout, &mut stderr).expect("run completes");
    assert!(!ok);
    let calls = runner.recorded();
    let names: Vec<&str> = calls.iter().map(|c| c.name).collect();
    assert_eq!(
        names,
        [
            "build",
            "route",
            "resume",
            "issue-refs",
            "flash-attack",
            "gate"
        ]
    );
    let (_, receipt) = read_single_receipt(&repo);
    assert!(
        receipt
            .failures
            .contains(&"step resume exited 1".to_owned())
    );
    let route = Path::new(&receipt.steps[1].log)
        .parent()
        .expect("route log parent")
        .join("route");
    assert!(
        receipt.steps[2]
            .command
            .contains(&format!("--run {} ", route.display())),
        "resume command: {}",
        receipt.steps[2].command
    );
    assert_eq!(calls[2].args[1], OsString::from("--run"));
    assert_eq!(calls[2].args[2], route.into_os_string());
}

#[test]
fn dirty_tree_is_refused_before_anything_runs_and_allow_dirty_overrides() {
    let repo = clean_repo("dirty");
    repo.write("stray.txt", "x");
    let runner = FakeRunner::ok();
    let config = test_config(&repo, Options::default());
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let err = candidate::run(&config, &runner, &mut stdout, &mut stderr)
        .expect_err("dirty tree must be refused");
    assert!(err.contains("dirty"), "unexpected error: {err}");
    assert!(runner.recorded().is_empty());
    assert!(!repo.path("build/candidate").exists());

    // Negative control: --allow-dirty proceeds and records the dirty paths in receipt.json.
    let runner_allow = FakeRunner::ok();
    let config_allow = test_config(
        &repo,
        Options {
            allow_dirty: true,
            ..Options::default()
        },
    );
    let ok = candidate::run(&config_allow, &runner_allow, &mut stdout, &mut stderr)
        .expect("allow-dirty runs");
    assert!(ok);
    let (_, receipt) = read_single_receipt(&repo);
    assert_eq!(receipt.dirty, vec!["?? stray.txt".to_owned()]);
}

#[test]
fn raw_flock_parent_refusal_stops_before_any_writes_with_negative_control() {
    let repo = clean_repo("parent-refuse");
    let mut runner = FakeRunner::ok();
    runner.parent_error =
        Some("heavy lock /tmp/lock is already held by your parent pid 4242".to_owned());
    let config = test_config(&repo, Options::default());
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let err = candidate::run(&config, &runner, &mut stdout, &mut stderr)
        .expect_err("raw flock parent must be refused");
    assert!(
        err.contains("already held by your parent pid 4242"),
        "{err}"
    );
    assert!(runner.recorded().is_empty(), "no step may run");
    assert!(
        !repo.path("build/candidate").exists(),
        "no output directory may be written"
    );

    // Negative control: without the parent failure, every defined step runs in order.
    let ok_runner = FakeRunner::ok();
    let ok =
        candidate::run(&config, &ok_runner, &mut stdout, &mut stderr).expect("clean parent runs");
    assert!(ok);
    let expected_names: Vec<&str> = candidate::steps(
        Path::new("build/candidate/x"),
        None,
        &config.current_exe,
        config.gate_binary.as_deref(),
        config.native_verify_binary.as_deref(),
    )
    .into_iter()
    .map(|s| s.name)
    .collect();
    let ran_names: Vec<&str> = ok_runner.recorded().iter().map(|c| c.name).collect();
    assert_eq!(ran_names, expected_names);
}

#[test]
fn cargo_target_dir_with_spaces_sets_release_binaries_and_build_env() {
    let repo = clean_repo("target-dir");
    let runner = FakeRunner::ok();
    let mut config = test_config(&repo, Options::default());
    config.target_dir = Some(PathBuf::from("custom target/with spaces"));
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let ok = candidate::run(&config, &runner, &mut stdout, &mut stderr).expect("run");
    assert!(ok);
    let calls = runner.recorded();
    assert!(calls[0].env.contains(&(
        OsString::from("CARGO_TARGET_DIR"),
        OsString::from("custom target/with spaces")
    )));
    let path = Path::new("custom target/with spaces")
        .join("psiv-candidate")
        .join(calls[0].log_rel.parent().unwrap().file_name().unwrap());
    assert!(calls[0].env.contains(&(
        OsString::from("CARGO_BUILD_BUILD_DIR"),
        path.as_os_str().to_owned()
    )));
    let target = Some(path.as_path());
    let expected_campaign = candidate::campaign_binary(target);
    let expected_verify = candidate::native_verify_binary(target);
    let expected_gate = candidate::gate_binary(target);
    assert_eq!(calls[1].program, expected_campaign);
    assert_eq!(calls[2].program, expected_campaign);
    assert_eq!(calls[4].program, expected_verify);
    assert_eq!(calls[4].args, vec![OsString::from("flash-attack")]);
    assert_eq!(calls[5].program, expected_gate);
}

#[test]
fn explicit_binary_overrides_omit_overridden_packages_from_build() {
    let repo = clean_repo("overrides-step-plan");
    let gate_only_runner = FakeRunner::ok();
    let mut gate_only = test_config(&repo, Options::default());
    gate_only.gate_binary = Some(PathBuf::from("/opt/gate dir/psiv-gate"));
    gate_only.stamp = Some("20261212T000001Z".to_owned());
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    assert!(
        candidate::run(&gate_only, &gate_only_runner, &mut stdout, &mut stderr)
            .expect("gate-only override run")
    );
    let calls = gate_only_runner.recorded();
    assert!(
        calls[0]
            .args
            .contains(&OsString::from("psiv-native-verify"))
    );
    assert!(!calls[0].args.contains(&OsString::from("psiv-gate")));
    assert_eq!(calls[4].args[2], OsString::from("/opt/gate dir/psiv-gate"));
    assert_eq!(calls[5].program, PathBuf::from("/opt/gate dir/psiv-gate"));

    let verify_only_runner = FakeRunner::ok();
    let mut verify_only = test_config(&repo, Options::default());
    verify_only.native_verify_binary = Some(PathBuf::from("/opt/verify dir/psiv-native-verify"));
    verify_only.stamp = Some("20261212T000002Z".to_owned());
    assert!(
        candidate::run(&verify_only, &verify_only_runner, &mut stdout, &mut stderr)
            .expect("verify-only override run")
    );
    let calls = verify_only_runner.recorded();
    let target = Path::new("rust/target")
        .join("psiv-candidate")
        .join(calls[0].log_rel.parent().unwrap().file_name().unwrap());
    assert!(
        !calls[0]
            .args
            .contains(&OsString::from("psiv-native-verify"))
    );
    assert!(calls[0].args.contains(&OsString::from("psiv-gate")));
    assert_eq!(
        calls[4].program,
        PathBuf::from("/opt/verify dir/psiv-native-verify")
    );
    // An override for the verifier alone still uses its linked gate.
    assert_eq!(calls[4].args, vec![OsString::from("flash-attack")]);
    assert_eq!(calls[5].program, candidate::gate_binary(Some(&target)));
}

#[test]
fn cli_refuses_outside_git_repo_from_subdirectory_and_bad_args_without_side_effects() {
    // Not in a git repository -> exit 2, no writes.
    let plain = Repo::plain("not-git");
    let run = plain.run(&["candidate"]);
    assert_eq!(run.code, 2, "out: {}", run.out);
    assert!(run.has("not a git repository"), "out: {}", run.out);
    assert!(!plain.path("build/candidate").exists());

    // Inside a subdirectory of a git repository -> exit 2, no writes.
    let repo = clean_repo("subdir");
    let sub = repo.path("nested/dir");
    fs::create_dir_all(&sub).expect("mkdir sub");
    let run = repo.run_in(&sub, &["candidate"]);
    assert_eq!(run.code, 2, "out: {}", run.out);
    assert!(run.has("run from the repository root"), "out: {}", run.out);
    assert!(!repo.path("build/candidate").exists());

    // Help and invalid options return before reading or validating env overrides.
    let mut help_cmd = std::process::Command::new(env!("CARGO_BIN_EXE_psiv-check"));
    help_cmd
        .current_dir(&plain.root)
        .args(["candidate", "--help"])
        .env(GATE_BINARY_ENV, "")
        .env(NATIVE_VERIFY_BINARY_ENV, "/definitely/absent/verify");
    let help = help_cmd.output().expect("spawn help");
    assert_eq!(help.status.code(), Some(0));
    assert!(!plain.path("build/candidate").exists());

    let mut bad_cmd = std::process::Command::new(env!("CARGO_BIN_EXE_psiv-check"));
    bad_cmd
        .current_dir(&repo.root)
        .args(["candidate", "--expect-chapters", "abc"])
        .env(GATE_BINARY_ENV, "")
        .env(NATIVE_VERIFY_BINARY_ENV, "/definitely/absent/verify");
    let bad = bad_cmd.output().expect("spawn bad args");
    assert_eq!(bad.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&bad.stderr).contains("--expect-chapters"),
        "stderr: {}",
        String::from_utf8_lossy(&bad.stderr)
    );
    assert!(!repo.path("build/candidate").exists());
}

#[test]
fn process_runner_reports_127_for_missing_program_and_writes_step_log() {
    let repo = clean_repo("missing-bin");
    let log_rel = PathBuf::from("build/candidate/missing/route.log");
    fs::create_dir_all(repo.root.join(log_rel.parent().expect("parent"))).expect("mkdir");
    let config = test_config(&repo, Options::default());
    let step = StepSpec {
        name: "route",
        program: PathBuf::from("build/definitely-absent-dir/no-such-binary"),
        args: Vec::new(),
        env: Vec::new(),
        unset_env: Vec::new(),
        lock_class: None,
    };
    let mut stderr = Vec::new();
    let code = ProcessRunner.run_step(&config, &step, &log_rel, &mut stderr);
    assert_eq!(code, 127);
    let log = fs::read_to_string(repo.root.join(&log_rel)).expect("read log");
    assert!(log.contains("cannot run"), "log: {log}");
}

// Installing a process-wide signal handler must not affect sibling tests.
#[cfg(target_os = "linux")]
#[test]
fn cancellation_during_final_output_cannot_leave_a_passing_receipt() {
    const NAME: &str = "cancellation_during_final_output_cannot_leave_a_passing_receipt";
    const CHILD: &str = "PSIV_TEST_CANDIDATE_CANCEL_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", NAME, "--nocapture"])
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    #[derive(Default)]
    struct Interrupt {
        output: Vec<u8>,
        sent: bool,
    }

    impl Write for Interrupt {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.output.extend_from_slice(buf);
            if !self.sent
                && String::from_utf8_lossy(&self.output)
                    .lines()
                    .any(|line| line.starts_with("candidate "))
            {
                self.sent = true;
                assert!(
                    std::process::Command::new("/bin/sh")
                        .args([
                            "-c",
                            r#"kill -TERM "$1""#,
                            "_",
                            &std::process::id().to_string()
                        ])
                        .status()
                        .unwrap()
                        .success()
                );
                assert_eq!(psiv_gate::supervise::stopped().unwrap(), Some(15));
            }
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let repo = clean_repo("final-output");
    let config = test_config(&repo, Options::default());
    psiv_gate::supervise::install().unwrap();
    let mut output = Interrupt::default();
    let result = candidate::run(&config, &FakeRunner::ok(), &mut output, &mut Vec::new());
    assert!(output.sent);
    assert!(result.is_err(), "interrupted run returned {result:?}");
    for entry in fs::read_dir(repo.path("build/candidate")).unwrap() {
        assert!(!entry.unwrap().path().join("receipt.json").exists());
    }
}
