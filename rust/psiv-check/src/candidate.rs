//! Verify a frozen integration candidate end to end (`psiv-check candidate`).
//!
//! Run from the repository root on a clean tree (or with `--allow-dirty`). It
//! checks for a raw `flock(1)` parent via `python3 tools/heavy_lock.py
//! check-parent` before writing anything, then runs six steps in order:
//!
//! 1. `build`: `CARGO_BUILD_JOBS=2 cargo build --release --manifest-path
//!    rust/Cargo.toml -p psiv-campaign`, wrapped by
//!    `python3 tools/heavy_lock.py run --class build --log <build.log> -- ...`
//!    so only this step takes the build lock and lock diagnostics stay live on
//!    stderr;
//! 2. `route`: `<target>/release/psiv-campaign run
//!    rust/psiv-campaign/routes/main.json` into the receipt directory (no lock);
//! 3. `resume`: `<target>/release/psiv-campaign resume-check` on that run (no
//!    lock);
//! 4. `issue-refs`: the current `psiv-check` executable running `issues --cache
//!    <out>/issue-states.json` (no lock);
//! 5. `flash-attack`: `python3 tools/verify_native_flash_attack.py` (takes its
//!    own lock classes: `own`);
//! 6. `gate`: `python3 tools/gate.py --wait` (takes its own lock classes:
//!    `own`).
//!
//! `<target>` honors `CARGO_TARGET_DIR` when set and non-empty, defaulting to
//! `rust/target`. All commands use structured argv so paths with spaces work
//! without shell splitting. A failing step does not stop later steps: exit is 0
//! when every step and expectation holds, 1 when any step fails or an
//! expectation does not hold, and 2 when refused before anything runs.

use std::env;
use std::ffi::{OsStr, OsString};
use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read as _, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};
use serde_json::{Number, Value};
use sha2::{Digest as _, Sha256};

/// Campaign route verified by the `route` step.
pub const ROUTE: &str = "rust/psiv-campaign/routes/main.json";
/// Default Cargo target directory relative to the repository root.
pub const DEFAULT_TARGET_DIR: &str = "rust/target";
/// Parent directory for timestamped candidate receipts.
pub const CANDIDATE_DIR: &str = "build/candidate";
/// Heavy-lock class held around step 1 (`build`).
pub const BUILD_LOCK_CLASS: &str = "build";
/// Marker for steps whose entry points acquire their own heavy-lock classes.
pub const OWN_LOCK_CLASS: &str = "own";
/// Heavy-lock CLI script invoked for parent checks and the build wrapper.
pub const HEAVY_LOCK_SCRIPT: &str = "tools/heavy_lock.py";
/// Native flash-only enemy attack verifier script.
pub const FLASH_ATTACK_SCRIPT: &str = "tools/verify_native_flash_attack.py";
/// Integration gate script.
pub const GATE_SCRIPT: &str = "tools/gate.py";

/// CLI options for `psiv-check candidate`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Options {
    pub expect_digest: Option<String>,
    pub expect_chapters: Option<usize>,
    pub allow_dirty: bool,
}

/// Resolved execution inputs for a candidate verification run.
#[derive(Debug, Clone)]
pub struct Config {
    pub root: PathBuf,
    pub options: Options,
    /// `CARGO_TARGET_DIR` when explicitly set and non-empty; `None` defaults to `rust/target`.
    pub target_dir: Option<PathBuf>,
    /// Path to this `psiv-check` executable, invoked directly for `issue-refs`.
    pub current_exe: PathBuf,
    /// Python interpreter used for `tools/heavy_lock.py`, flash-attack, and gate.
    pub python: OsString,
    /// Optional UTC timestamp override (`YYYYMMDDTHHMMSSZ`) for deterministic tests.
    pub stamp: Option<String>,
}

impl Config {
    /// Build a candidate config from the current process environment.
    pub fn from_env(root: &Path, options: Options) -> Result<Self, String> {
        let current_exe = env::current_exe()
            .map_err(|error| format!("cannot locate current psiv-check executable: {error}"))?;
        let target_dir = env::var_os("CARGO_TARGET_DIR")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from);
        Ok(Self {
            root: root.to_path_buf(),
            options,
            target_dir,
            current_exe,
            python: OsString::from("python3"),
            stamp: None,
        })
    }
}

/// Structured command specification for one candidate step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepSpec {
    pub name: &'static str,
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub env: Vec<(OsString, OsString)>,
    pub unset_env: Vec<OsString>,
    pub lock_class: Option<&'static str>,
}

impl StepSpec {
    /// Whether the candidate driver wraps this step in the heavy lock.
    pub fn holds_heavy_lock(&self) -> bool {
        matches!(self.lock_class, Some(class) if class != OWN_LOCK_CLASS)
    }

    /// Human-readable shell-quoted representation recorded in `receipt.json`.
    pub fn display_command(&self) -> String {
        let mut parts = Vec::with_capacity(self.env.len() + 1 + self.args.len());
        for (key, value) in &self.env {
            parts.push(format!(
                "{}={}",
                key.to_string_lossy(),
                format_shell_token(value)
            ));
        }
        parts.push(format_shell_token(self.program.as_os_str()));
        for arg in &self.args {
            parts.push(format_shell_token(arg));
        }
        parts.join(" ")
    }
}

/// Per-step entry in `receipt.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StepRecord {
    pub step: String,
    pub command: String,
    pub lock_class: Option<String>,
    pub exit: i32,
    pub seconds: Number,
    pub log: String,
    pub receipt: Option<String>,
}

/// Extracted facts about the `route` step.
#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RouteFacts {
    pub result: Option<String>,
    pub digest: Option<String>,
    pub chapters: Option<usize>,
    pub frames: Option<u64>,
    pub tape_sha256: Option<String>,
}

/// Route expectations passed on the command line.
#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Expectations {
    pub digest: Option<String>,
    pub chapters: Option<usize>,
}

/// Full candidate verification receipt written to `receipt.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Receipt {
    pub sha: String,
    pub dirty: Vec<String>,
    pub steps: Vec<StepRecord>,
    pub route: RouteFacts,
    pub expect: Expectations,
    pub failures: Vec<String>,
}

/// Execution boundary for parent lock checking and running steps.
pub trait Runner {
    /// Verify no ancestor holds a raw flock on the heavy lock.
    fn check_parent(&self, config: &Config) -> Result<(), String>;

    /// Run `step`, writing its output to `log_rel` (relative to `config.root`),
    /// and return its shell-convention exit code.
    fn run_step(
        &self,
        config: &Config,
        step: &StepSpec,
        log_rel: &Path,
        stderr: &mut dyn Write,
    ) -> i32;
}

/// Production runner executing real child processes via `std::process::Command`.
pub struct ProcessRunner;

impl Runner for ProcessRunner {
    fn check_parent(&self, config: &Config) -> Result<(), String> {
        let output = Command::new(&config.python)
            .current_dir(&config.root)
            .arg(HEAVY_LOCK_SCRIPT)
            .arg("check-parent")
            .stdin(Stdio::null())
            .output()
            .map_err(|error| {
                format!(
                    "cannot run {} {HEAVY_LOCK_SCRIPT} check-parent: {error}",
                    config.python.to_string_lossy()
                )
            })?;
        if output.status.success() {
            return Ok(());
        }
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        if !stderr.is_empty() {
            return Err(stderr);
        }
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        if !stdout.is_empty() {
            return Err(stdout);
        }
        Err(format!(
            "{HEAVY_LOCK_SCRIPT} check-parent failed (exit {})",
            exit_status_code(output.status)
        ))
    }

    fn run_step(
        &self,
        config: &Config,
        step: &StepSpec,
        log_rel: &Path,
        stderr: &mut dyn Write,
    ) -> i32 {
        if let Some(lock_class) = step.lock_class.filter(|_| step.holds_heavy_lock()) {
            let mut command = locked_step_command(config, step, lock_class, log_rel);
            command
                .stdin(Stdio::null())
                .stdout(Stdio::inherit())
                .stderr(Stdio::inherit());
            return match command.status() {
                Ok(status) => exit_status_code(status),
                Err(error) => {
                    let _ = writeln!(
                        stderr,
                        "psiv-check candidate: cannot run {}: {error}",
                        config.python.to_string_lossy()
                    );
                    spawn_error_code(&error)
                }
            };
        }

        let log_abs = config.root.join(log_rel);
        let stdout_file = match File::create(&log_abs) {
            Ok(file) => file,
            Err(error) => {
                let _ = writeln!(
                    stderr,
                    "psiv-check candidate: cannot open {}: {error}",
                    log_abs.display()
                );
                return 1;
            }
        };
        let stderr_file = match stdout_file.try_clone() {
            Ok(file) => file,
            Err(error) => {
                let _ = writeln!(
                    stderr,
                    "psiv-check candidate: cannot duplicate log handle {}: {error}",
                    log_abs.display()
                );
                return 1;
            }
        };

        let mut command = direct_step_command(&config.root, step);
        command
            .stdin(Stdio::null())
            .stdout(Stdio::from(stdout_file))
            .stderr(Stdio::from(stderr_file));
        match command.status() {
            Ok(status) => exit_status_code(status),
            Err(error) => {
                if let Ok(mut log) = OpenOptions::new().append(true).open(&log_abs) {
                    let _ = writeln!(
                        log,
                        "psiv-check candidate: cannot run {}: {error}",
                        step.program.display()
                    );
                }
                spawn_error_code(&error)
            }
        }
    }
}

/// Resolve the `psiv-campaign` release executable path for `target_dir`
/// (defaulting to `rust/target`).
pub fn campaign_binary(target_dir: Option<&Path>) -> PathBuf {
    let base = match target_dir {
        Some(dir) if !dir.as_os_str().is_empty() => dir.to_path_buf(),
        _ => PathBuf::from(DEFAULT_TARGET_DIR),
    };
    base.join("release")
        .join(format!("psiv-campaign{}", env::consts::EXE_SUFFIX))
}

/// Build the six candidate verification steps in execution order.
pub fn steps(
    out: &Path,
    target_dir: Option<&Path>,
    current_exe: &Path,
    python: &OsStr,
) -> Vec<StepSpec> {
    let route = out.join("route");
    let campaign = campaign_binary(target_dir);
    let mut build_env = vec![(OsString::from("CARGO_BUILD_JOBS"), OsString::from("2"))];
    let mut build_unset = Vec::new();
    match target_dir {
        Some(dir) if !dir.as_os_str().is_empty() => {
            build_env.push((
                OsString::from("CARGO_TARGET_DIR"),
                dir.as_os_str().to_owned(),
            ));
        }
        _ => {
            build_unset.push(OsString::from("CARGO_TARGET_DIR"));
        }
    }
    vec![
        StepSpec {
            name: "build",
            program: PathBuf::from("cargo"),
            args: [
                "build",
                "--release",
                "--manifest-path",
                "rust/Cargo.toml",
                "-p",
                "psiv-campaign",
            ]
            .into_iter()
            .map(OsString::from)
            .collect(),
            env: build_env,
            unset_env: build_unset,
            lock_class: Some(BUILD_LOCK_CLASS),
        },
        StepSpec {
            name: "route",
            program: campaign.clone(),
            args: vec![
                OsString::from("run"),
                OsString::from(ROUTE),
                OsString::from("--save-dir"),
                route.as_os_str().to_owned(),
                OsString::from("--tape"),
                route.join("run.tape").into_os_string(),
                OsString::from("--report"),
                route.join("report.json").into_os_string(),
            ],
            env: Vec::new(),
            unset_env: Vec::new(),
            lock_class: None,
        },
        StepSpec {
            name: "resume",
            program: campaign,
            args: vec![
                OsString::from("resume-check"),
                OsString::from("--run"),
                route.into_os_string(),
                OsString::from("--out"),
                out.join("resume").into_os_string(),
            ],
            env: Vec::new(),
            unset_env: Vec::new(),
            lock_class: None,
        },
        StepSpec {
            name: "issue-refs",
            program: current_exe.to_path_buf(),
            args: vec![
                OsString::from("issues"),
                OsString::from("--cache"),
                out.join("issue-states.json").into_os_string(),
            ],
            env: Vec::new(),
            unset_env: Vec::new(),
            lock_class: None,
        },
        StepSpec {
            name: "flash-attack",
            program: PathBuf::from(python),
            args: vec![OsString::from(FLASH_ATTACK_SCRIPT)],
            env: Vec::new(),
            unset_env: Vec::new(),
            lock_class: Some(OWN_LOCK_CLASS),
        },
        StepSpec {
            name: "gate",
            program: PathBuf::from(python),
            args: vec![OsString::from(GATE_SCRIPT), OsString::from("--wait")],
            env: Vec::new(),
            unset_env: Vec::new(),
            lock_class: Some(OWN_LOCK_CLASS),
        },
    ]
}

/// Build the `Command` for a heavy-lock-wrapped step (`heavy_lock.py run --class ... --log ... --`).
pub fn locked_step_command(
    config: &Config,
    step: &StepSpec,
    lock_class: &str,
    log_rel: &Path,
) -> Command {
    let mut command = Command::new(&config.python);
    command
        .current_dir(&config.root)
        .arg(HEAVY_LOCK_SCRIPT)
        .arg("run")
        .arg("--class")
        .arg(lock_class)
        .arg("--log")
        .arg(log_rel)
        .arg("--")
        .arg(&step.program)
        .args(&step.args);
    apply_step_env(&mut command, step);
    command
}

/// Build the `Command` for an unwrapped step, resolving multi-component
/// relative program paths against `root`.
pub fn direct_step_command(root: &Path, step: &StepSpec) -> Command {
    let program = resolve_program(root, &step.program);
    let mut command = Command::new(program);
    command.current_dir(root).args(&step.args);
    apply_step_env(&mut command, step);
    command
}

fn apply_step_env(command: &mut Command, step: &StepSpec) {
    for key in &step.unset_env {
        command.env_remove(key);
    }
    for (key, value) in &step.env {
        command.env(key, value);
    }
}

fn resolve_program(root: &Path, program: &Path) -> PathBuf {
    if !program.is_absolute() && program.components().count() > 1 {
        root.join(program)
    } else {
        program.to_path_buf()
    }
}

/// Convert a child `ExitStatus` to a shell exit code (`128 + signal` on Unix signals).
pub fn exit_status_code(status: ExitStatus) -> i32 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt as _;
        if let Some(signal) = status.signal() {
            return 128 + signal;
        }
    }
    status.code().unwrap_or(1)
}

/// Convert a process spawn error to a shell exit code (`127` not found, `126` otherwise).
pub fn spawn_error_code(error: &io::Error) -> i32 {
    if error.kind() == io::ErrorKind::NotFound {
        127
    } else {
        126
    }
}

// A failed step may produce no files. If it did produce a file, an I/O
// failure must fail the verification while leaving a diagnostic receipt.
fn evidence<T>(
    path: &Path,
    failures: &mut Vec<String>,
    read: impl FnOnce(&Path) -> io::Result<T>,
) -> Option<T> {
    if matches!(path.symlink_metadata(), Err(e) if e.kind() == io::ErrorKind::NotFound) {
        return None;
    }
    let file = path.metadata().and_then(|meta| {
        if meta.is_file() {
            read(path)
        } else {
            Err(io::Error::other("expected a regular file"))
        }
    });
    match file {
        Ok(value) => Some(value),
        Err(e) => {
            failures.push(format!("cannot read {}: {e}", path.display()));
            None
        }
    }
}

fn route_facts(out: &Path, failures: &mut Vec<String>) -> RouteFacts {
    let route = out.join("route");
    let mut facts = RouteFacts::default();

    let report = route.join("report.json");
    if let Some(text) = evidence(&report, failures, |p| fs::read_to_string(p))
        && let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&text)
    {
        facts.result = map.get("result").and_then(Value::as_str).map(str::to_owned);
        facts.digest = map.get("digest").and_then(Value::as_str).map(str::to_owned);
    }

    let log = out.join("route.log");
    if let Some(bytes) = evidence(&log, failures, |p| fs::read(p)) {
        let text = String::from_utf8_lossy(&bytes);
        let mut count = 0usize;
        let mut total_frames = 0u64;
        for line in text.lines() {
            if let Some(frames) = parse_chapter_frames(line) {
                count += 1;
                total_frames = total_frames.saturating_add(frames);
            }
        }
        facts.chapters = Some(count);
        facts.frames = Some(total_frames);
    }

    let tape = route.join("run.tape");
    facts.tape_sha256 = evidence(&tape, failures, sha256_file);

    facts
}

fn parse_chapter_frames(line: &str) -> Option<u64> {
    let rest = line.strip_prefix("chapter ")?;
    let (id, after_colon) = rest.split_once(": ")?;
    if id.is_empty() || id.chars().any(char::is_whitespace) {
        return None;
    }
    let after_digits = after_colon.trim_start_matches(|c: char| c.is_ascii_digit());
    let digits = &after_colon[..after_colon.len() - after_digits.len()];
    if digits.is_empty() || !after_digits.starts_with(" frames") {
        return None;
    }
    digits.parse::<u64>().ok()
}

fn sha256_file(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 8192];
    loop {
        let read = file.read(&mut buf)?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        let _ = write!(&mut hex, "{byte:02x}");
    }
    Ok(hex)
}

/// Contradictions between observed route facts and the expected values.
pub fn expectation_failures(
    facts: &RouteFacts,
    digest: Option<&str>,
    chapters: Option<usize>,
) -> Vec<String> {
    let mut failures = Vec::new();
    if facts.result.as_deref() != Some("completed") {
        let repr = match &facts.result {
            Some(value) => format!("'{value}'"),
            None => "None".to_owned(),
        };
        failures.push(format!("route result {repr}, not 'completed'"));
    }
    if let Some(expected) = digest
        && facts.digest.as_deref() != Some(expected)
    {
        let actual = facts.digest.as_deref().unwrap_or("None");
        failures.push(format!("route digest {actual} != expected {expected}"));
    }
    if let Some(expected) = chapters
        && facts.chapters != Some(expected)
    {
        let actual = facts
            .chapters
            .map_or_else(|| "None".to_owned(), |value| value.to_string());
        failures.push(format!("route chapters {actual} != expected {expected}"));
    }
    failures
}

/// The last `receipt=<path>` or `summary=<path>` token printed in `log`.
fn named_receipt(log: &Path, failures: &mut Vec<String>) -> Option<String> {
    let bytes = evidence(log, failures, |p| fs::read(p))?;
    let text = String::from_utf8_lossy(&bytes);
    extract_named_receipt(&text)
}

/// Extract the last non-whitespace value after `receipt=` or `summary=`.
pub fn extract_named_receipt(text: &str) -> Option<String> {
    let mut last = None;
    let mut pos = 0;
    while pos < text.len() {
        let rest = &text[pos..];
        let next_receipt = rest.find("receipt=").map(|idx| (idx, "receipt=".len()));
        let next_summary = rest.find("summary=").map(|idx| (idx, "summary=".len()));
        let Some((rel, prefix_len)) = (match (next_receipt, next_summary) {
            (Some(a), Some(b)) => Some(if a.0 <= b.0 { a } else { b }),
            (Some(a), None) | (None, Some(a)) => Some(a),
            (None, None) => None,
        }) else {
            break;
        };
        let value_start = pos + rel + prefix_len;
        let value_len = text[value_start..]
            .find(char::is_whitespace)
            .unwrap_or(text.len() - value_start);
        if value_len > 0 {
            last = Some(text[value_start..value_start + value_len].to_owned());
            pos = value_start + value_len;
        } else {
            pos = value_start;
        }
    }
    last
}

/// Run the full candidate verification workflow.
///
/// Returns `Ok(true)` on pass (exit 0), `Ok(false)` when any step or
/// expectation fails (exit 1), and `Err(message)` when refused before running
/// (exit 2).
pub fn run(
    config: &Config,
    runner: &dyn Runner,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> Result<bool, String> {
    runner.check_parent(config)?;

    let status_out = run_git(&config.root, &["status", "--porcelain"])?;
    let dirty: Vec<String> = status_out
        .lines()
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect();
    if !dirty.is_empty() && !config.options.allow_dirty {
        return Err("the tree is dirty; freeze the candidate first (or --allow-dirty)".to_owned());
    }

    let sha = run_git(&config.root, &["rev-parse", "HEAD"])?
        .trim()
        .to_owned();
    if sha.is_empty() {
        return Err("git rev-parse HEAD returned an empty commit SHA".to_owned());
    }
    let short_sha = sha[..sha.len().min(7)].to_owned();
    let stamp = config
        .stamp
        .clone()
        .unwrap_or_else(|| utc_stamp(SystemTime::now()));

    let out_rel = PathBuf::from(CANDIDATE_DIR).join(format!("{stamp}-{short_sha}"));
    let out_abs = config.root.join(&out_rel);
    if let Some(parent) = out_abs.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
    }
    fs::create_dir(&out_abs)
        .map_err(|error| format!("cannot create {}: {error}", out_abs.display()))?;

    let step_list = steps(
        &out_rel,
        config.target_dir.as_deref(),
        &config.current_exe,
        &config.python,
    );
    let mut failures = Vec::new();
    let mut records = Vec::with_capacity(step_list.len());
    for step in &step_list {
        let log_rel = out_rel.join(format!("{}.log", step.name));
        let start = Instant::now();
        let code = runner.run_step(config, step, &log_rel, stderr);
        let seconds = tenths(start.elapsed());
        if code != 0 {
            failures.push(format!("step {} exited {code}", step.name));
        }
        let receipt_path = named_receipt(&config.root.join(&log_rel), &mut failures);
        let log_str = log_rel.display().to_string();
        let _ = writeln!(
            stdout,
            "[{}] exit {code} in {seconds}s -> {log_str}",
            step.name
        );
        let _ = stdout.flush();
        records.push(StepRecord {
            step: step.name.to_owned(),
            command: step.display_command(),
            lock_class: step.lock_class.map(str::to_owned),
            exit: code,
            seconds,
            log: log_str,
            receipt: receipt_path,
        });
    }

    let facts = route_facts(&out_abs, &mut failures);
    failures.extend(expectation_failures(
        &facts,
        config.options.expect_digest.as_deref(),
        config.options.expect_chapters,
    ));

    let receipt = Receipt {
        sha,
        dirty,
        steps: records,
        route: facts.clone(),
        expect: Expectations {
            digest: config.options.expect_digest.clone(),
            chapters: config.options.expect_chapters,
        },
        failures: failures.clone(),
    };
    let mut serialized = serde_json::to_string_pretty(&receipt)
        .map_err(|error| format!("cannot serialize candidate receipt: {error}"))?;
    serialized.push('\n');
    let receipt_rel = out_rel.join("receipt.json");
    let receipt_abs = config.root.join(&receipt_rel);
    fs::write(&receipt_abs, serialized)
        .map_err(|error| format!("cannot write {}: {error}", receipt_abs.display()))?;

    let verdict = if failures.is_empty() {
        "OK".to_owned()
    } else {
        format!("FAILED: {}", failures.join("; "))
    };
    let result_display = facts.result.as_deref().unwrap_or("None");
    let chapters_display = facts
        .chapters
        .map_or_else(|| "None".to_owned(), |value| value.to_string());
    let digest_display = facts.digest.as_deref().unwrap_or("None");
    let _ = writeln!(
        stdout,
        "candidate {short_sha} {verdict}; route {result_display} {chapters_display} \
         chapters digest {digest_display}; receipt={}",
        receipt_rel.display()
    );
    let _ = stdout.flush();

    Ok(failures.is_empty())
}

fn run_git(root: &Path, args: &[&str]) -> Result<String, String> {
    let output = Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .map_err(|error| format!("cannot run git {}: {error}", args.join(" ")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(format!("git {} failed: {stderr}", args.join(" ")));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn format_shell_token(token: &OsStr) -> String {
    let text = token.to_string_lossy();
    if !text.is_empty()
        && text.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(
                    byte,
                    b'/' | b'.' | b'-' | b'_' | b':' | b'=' | b'+' | b'@' | b'\\'
                )
        })
    {
        text.into_owned()
    } else {
        format!("'{}'", text.replace('\'', "'\"'\"'"))
    }
}

/// Format `elapsed` in seconds to the nearest tenth as a JSON number (`12.3`).
pub fn tenths(elapsed: Duration) -> Number {
    let tenths = elapsed.as_millis().saturating_add(50) / 100;
    format!("{}.{}", tenths / 10, tenths % 10)
        .parse()
        .expect("digits, a point and a digit form a JSON number")
}

/// Format `time` in UTC as `YYYYMMDDTHHMMSSZ`.
pub fn utc_stamp(time: SystemTime) -> String {
    psiv_gate::tree_rss::format_utc(time).replace(['-', ':'], "")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::UNIX_EPOCH;

    #[test]
    fn unreadable_route_evidence_fails_even_with_a_completed_report() {
        let out = psiv_testkit::scratch_dir("bad-route-artifact");
        let route = out.join("route");
        fs::create_dir(&route).unwrap();
        fs::write(route.join("report.json"), br#"{"result":"completed"}"#).unwrap();
        let mut failures = Vec::new();
        let facts = route_facts(&out, &mut failures);
        assert!(failures.is_empty());
        assert_eq!(facts.result.as_deref(), Some("completed"));
        // Directories in place of files reliably fail, even as root.
        for file in [route.join("run.tape"), out.join("route.log")] {
            fs::create_dir(&file).unwrap();
            let facts = route_facts(&out, &mut failures);
            assert_eq!(facts.result.as_deref(), Some("completed"));
            assert_eq!(failures.len(), 1);
            assert!(failures[0].contains(&file.display().to_string()));
            fs::remove_dir(file).unwrap();
            failures.clear();
        }
    }

    #[test]
    fn utc_stamp_formats_epoch_and_leap_day() {
        assert_eq!(utc_stamp(UNIX_EPOCH), "19700101T000000Z");
        // 2024-02-29T23:59:59Z = 1709251199 seconds since Unix epoch.
        let leap = UNIX_EPOCH + Duration::from_secs(1_709_251_199);
        assert_eq!(utc_stamp(leap), "20240229T235959Z");
    }

    #[test]
    fn tenths_rounds_without_floats() {
        assert_eq!(tenths(Duration::from_millis(0)).to_string(), "0.0");
        assert_eq!(tenths(Duration::from_millis(49)).to_string(), "0.0");
        assert_eq!(tenths(Duration::from_millis(50)).to_string(), "0.1");
        assert_eq!(tenths(Duration::from_millis(1_250)).to_string(), "1.3");
    }

    #[test]
    fn extract_named_receipt_takes_last_receipt_or_summary() {
        assert_eq!(extract_named_receipt("no receipt here\n"), None);
        assert_eq!(extract_named_receipt("receipt= trailing space\n"), None);
        assert_eq!(
            extract_named_receipt("resume check: summary=build/resume/a\n"),
            Some("build/resume/a".to_owned())
        );
        assert_eq!(
            extract_named_receipt("first receipt=build/a/1\nsecond summary=build/b/2\n"),
            Some("build/b/2".to_owned())
        );
        assert_eq!(
            extract_named_receipt("summary=build/a/1 receipt=build/b/2 done\n"),
            Some("build/b/2".to_owned())
        );
    }

    #[test]
    fn parse_chapter_frames_matches_only_anchored_chapter_lines() {
        assert_eq!(
            parse_chapter_frames("chapter one: 10 frames, 0 battles"),
            Some(10)
        );
        assert_eq!(parse_chapter_frames("chapter ch-02_a: 0 frames"), Some(0));
        assert_eq!(parse_chapter_frames("  chapter one: 10 frames"), None);
        assert_eq!(parse_chapter_frames("chapter one two: 10 frames"), None);
        assert_eq!(parse_chapter_frames("chapter : 10 frames"), None);
        assert_eq!(parse_chapter_frames("chapter one: x frames"), None);
    }

    #[test]
    fn campaign_binary_honors_custom_target_dir_and_default() {
        let exe = format!("psiv-campaign{}", env::consts::EXE_SUFFIX);
        assert_eq!(
            campaign_binary(None),
            PathBuf::from("rust")
                .join("target")
                .join("release")
                .join(&exe)
        );
        assert_eq!(
            campaign_binary(Some(Path::new(""))),
            PathBuf::from("rust")
                .join("target")
                .join("release")
                .join(&exe)
        );
        assert_eq!(
            campaign_binary(Some(Path::new("target with spaces"))),
            PathBuf::from("target with spaces")
                .join("release")
                .join(&exe)
        );
    }

    #[test]
    fn spawn_error_code_distinguishes_not_found_and_other() {
        assert_eq!(
            spawn_error_code(&io::Error::new(io::ErrorKind::NotFound, "missing")),
            127
        );
        assert_eq!(
            spawn_error_code(&io::Error::new(io::ErrorKind::PermissionDenied, "denied")),
            126
        );
    }

    #[test]
    fn display_command_quotes_only_tokens_with_spaces_or_specials() {
        let list = steps(
            Path::new("build/candidate/20261212T000000Z-abcdef0"),
            Some(Path::new("target dir/with spaces")),
            Path::new("/tmp/psiv check/psiv-check"),
            OsStr::new("python3"),
        );
        assert_eq!(
            list[0].display_command(),
            "CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR='target dir/with spaces' cargo build --release --manifest-path rust/Cargo.toml -p psiv-campaign"
        );
        let campaign = Path::new("target dir/with spaces")
            .join("release")
            .join(format!("psiv-campaign{}", env::consts::EXE_SUFFIX));
        assert!(
            list[1]
                .display_command()
                .starts_with(&format!("'{}' run ", campaign.display()))
        );
        assert!(
            list[3]
                .display_command()
                .starts_with("'/tmp/psiv check/psiv-check' issues --cache ")
        );
    }
}
