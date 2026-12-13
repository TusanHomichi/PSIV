//! `psiv-check candidate`: step order, heavy-lock dispatch, refusals,
//! `CARGO_TARGET_DIR` / space-safe argv, signal & spawn failure continuation,
//! route facts, receipts and verdicts.

mod common;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use psiv_check::candidate::{
    self, BUILD_LOCK_CLASS, Config, OWN_LOCK_CLASS, Options, ProcessRunner, Receipt, Runner,
    StepSpec,
};
use serde_json::json;
use sha2::{Digest as _, Sha256};

use common::Repo;

/// Make a throwaway repo with `.gitignore` ignoring `build/` and one clean commit.
fn clean_repo(label: &str) -> Repo {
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

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn read_single_receipt(repo: &Repo) -> (PathBuf, Receipt) {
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
        python: OsString::from("python3"),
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

    // Build step sets CARGO_BUILD_JOBS=2; issue-refs invokes current_exe directly.
    assert!(
        calls[0]
            .env
            .contains(&(OsString::from("CARGO_BUILD_JOBS"), OsString::from("2")))
    );
    assert_eq!(calls[3].program, PathBuf::from("/fake/bin dir/psiv-check"));
    assert_eq!(calls[3].args[0], OsString::from("issues"));
    assert_eq!(calls[3].args[1], OsString::from("--cache"));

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
        Some("heavy_lock.py: /tmp/lock is already held by your parent pid 4242".to_owned());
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
        &config.python,
    )
    .into_iter()
    .map(|s| s.name)
    .collect();
    let ran_names: Vec<&str> = ok_runner.recorded().iter().map(|c| c.name).collect();
    assert_eq!(ran_names, expected_names);
}

#[test]
fn cargo_target_dir_with_spaces_sets_campaign_binary_and_build_env() {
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
    let expected_bin = PathBuf::from("custom target/with spaces")
        .join("release")
        .join(format!("psiv-campaign{}", std::env::consts::EXE_SUFFIX));
    assert_eq!(calls[1].program, expected_bin);
    assert_eq!(calls[2].program, expected_bin);
}

#[test]
fn cli_refuses_outside_git_repo_and_from_subdirectory() {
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

    // Invalid option -> exit 2.
    let bad = repo.run(&["candidate", "--expect-chapters", "abc"]);
    assert_eq!(bad.code, 2, "out: {}", bad.out);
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

#[test]
fn locked_step_command_wraps_build_step_with_heavy_lock_log_contract() {
    let repo = clean_repo("lock-cmd");
    let config = test_config(&repo, Options::default());
    let step_list = candidate::steps(
        Path::new("build/candidate/20261212T000000Z-abcdef0"),
        None,
        &config.current_exe,
        &config.python,
    );
    let build = &step_list[0];
    let log_rel = Path::new("build/candidate/20261212T000000Z-abcdef0/build.log");
    let cmd = candidate::locked_step_command(&config, build, BUILD_LOCK_CLASS, log_rel);
    assert_eq!(cmd.get_program(), "python3");
    let args: Vec<&std::ffi::OsStr> = cmd.get_args().collect();
    assert_eq!(
        args,
        [
            "tools/heavy_lock.py",
            "run",
            "--class",
            "build",
            "--log",
            "build/candidate/20261212T000000Z-abcdef0/build.log",
            "--",
            "cargo",
            "build",
            "--release",
            "--manifest-path",
            "rust/Cargo.toml",
            "-p",
            "psiv-campaign",
        ]
    );
}

#[cfg(unix)]
mod unix_e2e {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;
    use std::process::Command;

    fn write_executable(path: &Path, content: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("mkdir parent");
        }
        fs::write(path, content).expect("write script");
        let mut perms = fs::metadata(path).expect("meta").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms).expect("chmod");
    }

    /// Fake `python3` implemented in POSIX `/bin/sh` (zero Python dependency).
    /// Controlled via env vars:
    /// - `FAKE_TRACE`: file recording each invocation line
    /// - `FAKE_CHECK_PARENT_EXIT`: exit code for `heavy_lock.py check-parent` (default 0)
    /// - `FAKE_CHECK_PARENT_STDERR`: stderr message on refusal
    /// - `FAKE_BUILD_MODE`: `ok` (creates campaign binary), `refuse` (exit 2, no log),
    ///   `no_bin` (exit 0 without creating campaign binary), `nonexec` (mode 0644),
    ///   `signal` (kills self with SIGTERM)
    /// - `FAKE_ROUTE_SIGNAL`: if `1`, generated campaign binary kills itself with SIGTERM on `run`
    const FAKE_PYTHON_SH: &str = r#"#!/bin/sh
set -eu
trace="${FAKE_TRACE:-}"
if [ -n "$trace" ]; then
  printf 'PY:' >> "$trace"
  for a in "$@"; do printf ' [%s]' "$a" >> "$trace"; done
  printf '\n' >> "$trace"
fi

script="${1:-}"
shift || true

case "$script" in
  tools/heavy_lock.py)
    sub="${1:-}"
    shift || true
    case "$sub" in
      check-parent)
        rc="${FAKE_CHECK_PARENT_EXIT:-0}"
        if [ -n "${FAKE_CHECK_PARENT_STDERR:-}" ]; then
          printf '%s\n' "$FAKE_CHECK_PARENT_STDERR" >&2
        fi
        exit "$rc"
        ;;
      run)
        cls=""
        log=""
        while [ "$#" -gt 0 ]; do
          case "$1" in
            --class) cls="$2"; shift 2 ;;
            --log) log="$2"; shift 2 ;;
            --) shift; break ;;
            *) shift ;;
          esac
        done
        if [ -n "$trace" ]; then
          printf 'LOCK: class=%s log=%s jobs=%s target=%s cmd=%s\n' \
            "$cls" "$log" "${CARGO_BUILD_JOBS:-}" "${CARGO_TARGET_DIR:-}" "${1:-}" >> "$trace"
        fi
        mode="${FAKE_BUILD_MODE:-ok}"
        if [ "$mode" = "refuse" ]; then
          printf 'heavy_lock.py: build class refused by holder\n' >&2
          exit 2
        fi
        if [ "$mode" = "signal" ]; then
          kill -TERM $$
        fi
        printf 'heavy_lock.py: waiting for lock (live stderr)\n' >&2
        # Simulate heavy_lock.py opening and truncating --log for child stdout+stderr.
        {
          printf 'cargo build stdout\n'
          printf 'cargo build stderr\n' >&2
          target="${CARGO_TARGET_DIR:-rust/target}"
          bin="$target/release/psiv-campaign"
          if [ "$mode" = "ok" ] || [ "$mode" = "nonexec" ]; then
            mkdir -p "$(dirname "$bin")"
            cat > "$bin" <<'EOF'
#!/bin/sh
set -eu
if [ -n "${FAKE_TRACE:-}" ]; then
  printf 'CAMPAIGN:' >> "$FAKE_TRACE"
  for a in "$@"; do printf ' [%s]' "$a" >> "$FAKE_TRACE"; done
  printf '\n' >> "$FAKE_TRACE"
fi
cmd="${1:-}"
shift || true
case "$cmd" in
  run)
    if [ "${FAKE_ROUTE_SIGNAL:-0}" = "1" ]; then
      kill -TERM $$
    fi
    save_dir=""
    tape=""
    report=""
    while [ "$#" -gt 0 ]; do
      case "$1" in
        --save-dir) save_dir="$2"; shift 2 ;;
        --tape) tape="$2"; shift 2 ;;
        --report) report="$2"; shift 2 ;;
        *) shift ;;
      esac
    done
    mkdir -p "$save_dir"
    printf '{"result":"completed","digest":"abc123"}\n' > "$report"
    printf 'tape-bytes' > "$tape"
    printf 'chapter one: 12 frames, 0 battles\n'
    printf 'chapter two: 8 frames, 1 battles\n'
    exit 0
    ;;
  resume-check)
    printf 'resume check: 2 of 2 resumes completed; summary=build/resume/run1\n'
    exit 0
    ;;
  *)
    exit 9
    ;;
esac
EOF
            if [ "$mode" = "nonexec" ]; then
              chmod 644 "$bin"
            else
              chmod 755 "$bin"
            fi
          fi
        } >"$log" 2>&1
        exit 0
        ;;
      *)
        exit 2
        ;;
    esac
    ;;
  tools/verify_native_flash_attack.py)
    printf 'flash-attack ok; receipt=build/flash-attack/fa1\n'
    exit 0
    ;;
  tools/gate.py)
    printf 'gate ok; receipt=build/gate/g1\n'
    exit 0
    ;;
  *)
    printf 'unexpected python script: %s\n' "$script" >&2
    exit 99
    ;;
esac
"#;

    fn run_candidate_cli(
        repo: &Repo,
        fake_bin: &Path,
        args: &[&str],
        extra_env: &[(&str, &str)],
    ) -> std::process::Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_psiv-check"));
        command.current_dir(&repo.root).arg("candidate").args(args);
        repo.scratch.hermetic(&mut command);
        let old_path = std::env::var_os("PATH").unwrap_or_default();
        let mut paths = vec![fake_bin.to_path_buf()];
        paths.extend(std::env::split_paths(&old_path));
        let new_path = std::env::join_paths(paths).expect("join PATH");
        command.env("PATH", new_path);
        command.env_remove("CARGO_TARGET_DIR");
        for (k, v) in extra_env {
            command.env(k, v);
        }
        command.output().expect("spawn psiv-check candidate")
    }

    #[test]
    fn e2e_candidate_wraps_only_build_honors_target_dir_with_spaces_and_uses_current_exe() {
        let repo = clean_repo("e2e-pass");
        let fake_bin = repo.scratch.path.join("fake bin dir");
        write_executable(&fake_bin.join("python3"), FAKE_PYTHON_SH);
        let trace = repo.scratch.path.join("trace.log");

        let target_rel = "build/target dir with spaces";
        let output = run_candidate_cli(
            &repo,
            &fake_bin,
            &["--expect-digest", "abc123", "--expect-chapters", "2"],
            &[
                ("FAKE_TRACE", trace.to_str().expect("utf8")),
                ("CARGO_TARGET_DIR", target_rel),
            ],
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(
            output.status.code(),
            Some(0),
            "stdout:\n{stdout}\nstderr:\n{stderr}"
        );

        // Lock wait diagnostic stayed on stderr and did NOT leak into build.log.
        assert!(stderr.contains("heavy_lock.py: waiting for lock (live stderr)"));

        let trace_text = fs::read_to_string(&trace).expect("read trace");
        let trace_lines: Vec<&str> = trace_text.lines().collect();
        // First call is check-parent, second is build lock wrapper, then campaign route & resume,
        // then flash-attack and gate (unwrapped). issue-refs ran the real psiv-check binary!
        assert_eq!(trace_lines[0], "PY: [tools/heavy_lock.py] [check-parent]");
        assert!(
            trace_lines[2].starts_with("LOCK: class=build log=build/candidate/"),
            "trace:\n{trace_text}"
        );
        assert!(trace_lines[2].contains("jobs=2"));
        assert!(trace_lines[2].contains("target=build/target dir with spaces"));
        assert!(trace_lines[2].ends_with("cmd=cargo"));
        // Only one LOCK line exists in the whole run.
        assert_eq!(
            trace_lines
                .iter()
                .filter(|l| l.starts_with("LOCK:"))
                .count(),
            1,
            "trace:\n{trace_text}"
        );
        assert!(trace_text.contains("CAMPAIGN: [run] [rust/psiv-campaign/routes/main.json]"));
        assert!(trace_text.contains("CAMPAIGN: [resume-check] [--run]"));
        assert!(trace_text.contains("PY: [tools/verify_native_flash_attack.py]"));
        assert!(trace_text.contains("PY: [tools/gate.py] [--wait]"));

        let (receipt_path, receipt) = read_single_receipt(&repo);
        let run_dir = receipt_path.parent().expect("receipt dir");
        let build_log = fs::read_to_string(run_dir.join("build.log")).expect("build.log");
        assert!(build_log.contains("cargo build stdout"));
        assert!(build_log.contains("cargo build stderr"));
        assert!(!build_log.contains("live stderr"));

        // Step 4 ran the real psiv-check executable (`issues --cache ...`) without gh -> skipped.
        let issues_log = fs::read_to_string(run_dir.join("issue-refs.log")).expect("issues log");
        assert!(
            issues_log.contains("issue refs: skipped"),
            "issues log: {issues_log}"
        );
        assert_eq!(receipt.steps[3].exit, 0);
        assert!(receipt.steps[3].command.contains("issues --cache"));

        assert_eq!(receipt.route.result.as_deref(), Some("completed"));
        assert_eq!(receipt.route.digest.as_deref(), Some("abc123"));
        assert_eq!(receipt.route.chapters, Some(2));
        assert_eq!(receipt.route.frames, Some(20));
        assert_eq!(
            receipt.route.tape_sha256.as_deref(),
            Some(sha256_hex(b"tape-bytes").as_str())
        );
        assert_eq!(
            receipt.steps[2].receipt.as_deref(),
            Some("build/resume/run1")
        );
        assert_eq!(
            receipt.steps[4].receipt.as_deref(),
            Some("build/flash-attack/fa1")
        );
        assert_eq!(receipt.steps[5].receipt.as_deref(), Some("build/gate/g1"));
        assert!(receipt.failures.is_empty());
    }

    #[test]
    fn e2e_check_parent_refuses_before_writes_with_negative_control() {
        let repo = clean_repo("e2e-check-parent");
        let fake_bin = repo.scratch.path.join("fake bin");
        write_executable(&fake_bin.join("python3"), FAKE_PYTHON_SH);
        let trace = repo.scratch.path.join("trace.log");

        let refused = run_candidate_cli(
            &repo,
            &fake_bin,
            &[],
            &[
                ("FAKE_TRACE", trace.to_str().expect("utf8")),
                ("FAKE_CHECK_PARENT_EXIT", "2"),
                (
                    "FAKE_CHECK_PARENT_STDERR",
                    "heavy_lock.py: /tmp/lock is already held by your parent pid 9999",
                ),
            ],
        );
        assert_eq!(refused.status.code(), Some(2));
        let stderr = String::from_utf8_lossy(&refused.stderr);
        assert!(
            stderr.contains("already held by your parent pid 9999"),
            "{stderr}"
        );
        assert!(!repo.path("build/candidate").exists());
        assert_eq!(
            fs::read_to_string(&trace).expect("trace").lines().count(),
            1,
            "only check-parent may run"
        );

        // Negative control: without refusal, all 6 steps run and exit 0.
        let passed = run_candidate_cli(&repo, &fake_bin, &[], &[]);
        assert_eq!(
            passed.status.code(),
            Some(0),
            "stderr: {}",
            String::from_utf8_lossy(&passed.stderr)
        );
    }

    #[test]
    fn e2e_build_refusal_spawn_errors_and_signals_continue_to_receipt() {
        // 1) Build lock refusal (exit 2, no build.log) + missing campaign binary (127).
        let repo = clean_repo("e2e-refuse-and-127");
        let fake_bin = repo.scratch.path.join("fake bin");
        write_executable(&fake_bin.join("python3"), FAKE_PYTHON_SH);
        let out = run_candidate_cli(
            &repo,
            &fake_bin,
            &[],
            &[
                ("FAKE_BUILD_MODE", "refuse"),
                ("CARGO_TARGET_DIR", "build/empty target"),
            ],
        );
        assert_eq!(out.status.code(), Some(1));
        assert!(
            String::from_utf8_lossy(&out.stderr)
                .contains("heavy_lock.py: build class refused by holder")
        );
        let (receipt_path, receipt) = read_single_receipt(&repo);
        let run_dir = receipt_path.parent().expect("run dir");
        assert!(
            !run_dir.join("build.log").exists(),
            "refused build leaves log absent"
        );
        let exits: Vec<(&str, i32)> = receipt
            .steps
            .iter()
            .map(|s| (s.step.as_str(), s.exit))
            .collect();
        assert_eq!(
            exits,
            [
                ("build", 2),
                ("route", 127),
                ("resume", 127),
                ("issue-refs", 0),
                ("flash-attack", 0),
                ("gate", 0),
            ]
        );

        // 2) Non-executable campaign binary (126).
        let repo2 = clean_repo("e2e-126");
        let fake_bin2 = repo2.scratch.path.join("fake bin");
        write_executable(&fake_bin2.join("python3"), FAKE_PYTHON_SH);
        let out2 = run_candidate_cli(
            &repo2,
            &fake_bin2,
            &[],
            &[
                ("FAKE_BUILD_MODE", "nonexec"),
                ("CARGO_TARGET_DIR", "build/nonexec target"),
            ],
        );
        assert_eq!(out2.status.code(), Some(1));
        let (_, receipt2) = read_single_receipt(&repo2);
        assert_eq!(receipt2.steps[0].exit, 0);
        assert_eq!(receipt2.steps[1].exit, 126);
        assert_eq!(receipt2.steps[2].exit, 126);
        assert_eq!(receipt2.steps[5].exit, 0);

        // 3) Signal termination (SIGTERM = 15 -> 128 + 15 = 143) on unlocked route step.
        let repo3 = clean_repo("e2e-route-sigterm");
        let fake_bin3 = repo3.scratch.path.join("fake bin");
        write_executable(&fake_bin3.join("python3"), FAKE_PYTHON_SH);
        let out3 = run_candidate_cli(
            &repo3,
            &fake_bin3,
            &[],
            &[
                ("FAKE_ROUTE_SIGNAL", "1"),
                ("CARGO_TARGET_DIR", "build/sig target"),
            ],
        );
        assert_eq!(out3.status.code(), Some(1));
        let (_, receipt3) = read_single_receipt(&repo3);
        assert_eq!(receipt3.steps[0].exit, 0);
        assert_eq!(receipt3.steps[1].exit, 143);
        assert_eq!(receipt3.steps[2].exit, 0);
        assert_eq!(receipt3.steps[5].exit, 0);
        assert!(
            receipt3
                .failures
                .contains(&"step route exited 143".to_owned())
        );

        // 4) Signal termination (SIGTERM = 15 -> 143) on locked build step.
        let repo4 = clean_repo("e2e-build-sigterm");
        let fake_bin4 = repo4.scratch.path.join("fake bin");
        write_executable(&fake_bin4.join("python3"), FAKE_PYTHON_SH);
        let out4 = run_candidate_cli(
            &repo4,
            &fake_bin4,
            &[],
            &[
                ("FAKE_BUILD_MODE", "signal"),
                ("CARGO_TARGET_DIR", "build/sigbuild target"),
            ],
        );
        assert_eq!(out4.status.code(), Some(1));
        let (_, receipt4) = read_single_receipt(&repo4);
        assert_eq!(receipt4.steps[0].exit, 143);
        assert_eq!(receipt4.steps[1].exit, 127);
        assert_eq!(receipt4.steps[5].exit, 0);
        assert!(
            receipt4
                .failures
                .contains(&"step build exited 143".to_owned())
        );
    }
}
