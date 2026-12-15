//! Verify a frozen integration candidate end to end (`psiv-check candidate`).
//!
//! Run from the repository root on a clean tree (or with `--allow-dirty`). It
//! checks for a raw `flock(1)` parent in-process through `psiv_gate::reservation`
//! (and validates any explicit `PSIV_GATE_BINARY` / `PSIV_NATIVE_VERIFY_BINARY`
//! overrides) before writing anything, then runs six steps in order:
//!
//! 1. `build`: `CARGO_BUILD_JOBS=2 cargo build --release --manifest-path
//!    rust/Cargo.toml -p psiv-campaign [-p psiv-native-verify] [-p psiv-gate]`,
//!    supervised in-process under `psiv_gate::reservation` (`--class build`) so
//!    only this step takes the build lock, lock wait diagnostics stay live on
//!    stderr, and descendants are reaped before the lock drops;
//! 2. `route`: `<target>/release/psiv-campaign run
//!    rust/psiv-campaign/routes/main.json` into the receipt directory (no lock);
//! 3. `resume`: `<target>/release/psiv-campaign resume-check` on that run (no
//!    lock);
//! 4. `issue-refs`: the current `psiv-check` executable running `issues --cache
//!    <out>/issue-states.json` (no lock);
//! 5. `flash-attack`: `<native-verify> flash-attack`
//!    (takes its own lock classes: `own`);
//! 6. `gate`: `<psiv-gate> gate --wait` (takes its own lock classes: `own`).
//!
//! `<target>` is a fresh per-run directory under `CARGO_TARGET_DIR` (default
//! `rust/target`). Unless overridden by `PSIV_NATIVE_VERIFY_BINARY` or
//! `PSIV_GATE_BINARY`, steps 5 and 6 invoke the exact release binaries built in
//! step 1 and never search `PATH` or stale debug target directories. All
//! commands use structured argv so paths with spaces work without shell
//! splitting. After a build failure, dependent commands are recorded as
//! unavailable while independent checks still run. Exit is 0 when every
//! step and expectation holds, 1 when any step fails or an expectation does not
//! hold, and 2 when refused before anything runs.

#[cfg(target_os = "linux")]
mod build;
mod steps;

pub use steps::{campaign_binary, gate_binary, native_verify_binary, steps};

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
/// Environment override naming an explicit `psiv-gate` executable.
pub const GATE_BINARY_ENV: &str = "PSIV_GATE_BINARY";
/// Environment override naming an explicit `psiv-native-verify` executable.
pub const NATIVE_VERIFY_BINARY_ENV: &str = "PSIV_NATIVE_VERIFY_BINARY";
/// Environment override naming the shared heavy-lock file path.
pub const HEAVY_LOCK_ENV: &str = "PSIV_HEAVY_LOCK";

#[cfg(target_os = "linux")]
const STEP_REAP_GRACE: Duration = Duration::from_secs(2);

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
    /// Validated `PSIV_GATE_BINARY` override when explicitly set; `None` builds
    /// and invokes `<target>/release/psiv-gate`.
    pub gate_binary: Option<PathBuf>,
    /// Validated `PSIV_NATIVE_VERIFY_BINARY` override when explicitly set;
    /// `None` builds and invokes `<target>/release/psiv-native-verify`.
    pub native_verify_binary: Option<PathBuf>,
    /// `PSIV_HEAVY_LOCK` when explicitly set and non-empty; `None` resolves
    /// through `psiv_gate::locations::LockPaths`.
    pub heavy_lock: Option<OsString>,
    /// Optional UTC timestamp override (`YYYYMMDDTHHMMSSZ`) for deterministic tests.
    pub stamp: Option<String>,
}

impl Config {
    /// Build a candidate config from the current process environment,
    /// validating explicit tool overrides before any side effects occur.
    pub fn from_env(root: &Path, options: Options) -> Result<Self, String> {
        let current_exe = env::current_exe()
            .map_err(|error| format!("cannot locate current psiv-check executable: {error}"))?;
        let target_dir = env::var_os("CARGO_TARGET_DIR")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from);
        let gate_binary = resolve_binary_override(
            root,
            GATE_BINARY_ENV,
            env::var_os(GATE_BINARY_ENV).as_deref(),
        )?;
        let native_verify_binary = resolve_binary_override(
            root,
            NATIVE_VERIFY_BINARY_ENV,
            env::var_os(NATIVE_VERIFY_BINARY_ENV).as_deref(),
        )?;
        let heavy_lock = env::var_os(HEAVY_LOCK_ENV).filter(|value| !value.is_empty());
        Ok(Self {
            root: root.to_path_buf(),
            options,
            target_dir,
            current_exe,
            gate_binary,
            native_verify_binary,
            heavy_lock,
            stamp: None,
        })
    }
}

/// Validate an explicit binary override environment variable without searching
/// `PATH`. An unset variable returns `Ok(None)`; an empty or non-executable
/// value refuses explicitly.
pub fn resolve_binary_override(
    root: &Path,
    env_name: &str,
    raw: Option<&OsStr>,
) -> Result<Option<PathBuf>, String> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    if raw.is_empty() || raw.to_str().is_some_and(|text| text.trim().is_empty()) {
        return Err(format!("{env_name} is set but empty"));
    }
    let candidate = Path::new(raw);
    let joined = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        root.join(candidate)
    };
    let resolved = std::path::absolute(&joined).unwrap_or(joined);
    if !is_executable_file(&resolved) {
        return Err(format!(
            "{env_name} is not an executable file: {}",
            resolved.display()
        ));
    }
    Ok(Some(resolved))
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        (meta.permissions().mode() & 0o111) != 0
    }
    #[cfg(not(unix))]
    {
        true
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

/// Production runner using in-process `psiv_gate::reservation` / `supervise`
/// for heavy-lock admission and child supervision.
pub struct ProcessRunner;

#[cfg(target_os = "linux")]
fn heavy_lock_path(config: &Config) -> Result<PathBuf, String> {
    let paths = psiv_gate::locations::LockPaths::detect(
        &config.root,
        config.heavy_lock.as_deref(),
        |cmd| git_output(cmd).map(Some),
    )
    .map_err(|e| format!("cannot resolve the heavy lock: {e}"))?;
    Ok(config.root.join(paths.heavy))
}

#[cfg(target_os = "linux")]
fn stopped_signal() -> Option<u8> {
    psiv_gate::supervise::stopped().ok().flatten()
}

#[cfg(not(target_os = "linux"))]
fn stopped_signal() -> Option<u8> {
    None
}

impl Runner for ProcessRunner {
    fn check_parent(&self, config: &Config) -> Result<(), String> {
        #[cfg(target_os = "linux")]
        {
            let lock_path = heavy_lock_path(config)?;
            psiv_gate::reservation::check_parent(&lock_path)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = config;
            Err("psiv-check candidate requires Linux heavy-lock support (psiv-gate)".to_owned())
        }
    }

    fn run_step(
        &self,
        config: &Config,
        step: &StepSpec,
        log_rel: &Path,
        stderr: &mut dyn Write,
    ) -> i32 {
        if let Some(lock_class) = step.lock_class.filter(|_| step.holds_heavy_lock()) {
            #[cfg(target_os = "linux")]
            {
                return build::run(config, step, lock_class, log_rel, stderr).unwrap_or_else(
                    |error| {
                        let _ = writeln!(stderr, "psiv-check candidate: {error}");
                        2
                    },
                );
            }
            #[cfg(not(target_os = "linux"))]
            {
                let _ = (lock_class, log_rel);
                let _ = writeln!(
                    stderr,
                    "psiv-check candidate: heavy-lock admission requires Linux (psiv-gate)"
                );
                return 2;
            }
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
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                if let Ok(mut log) = OpenOptions::new().append(true).open(&log_abs) {
                    let _ = writeln!(
                        log,
                        "psiv-check candidate: cannot run {}: {error}",
                        step.program.display()
                    );
                }
                return spawn_error_code(&error);
            }
        };

        #[cfg(target_os = "linux")]
        {
            let outcome = psiv_gate::supervise::wait_supervised_child(
                &mut child,
                psiv_gate::supervise::DEFAULT_STOP_GRACE,
            );
            if psiv_gate::supervise::is_installed() {
                psiv_gate::supervise::stop_descendants_within(STEP_REAP_GRACE);
            }
            match outcome {
                Ok(exit) => {
                    if let Some(sig) = exit.stop_signal {
                        128 + i32::from(sig)
                    } else {
                        exit_status_code(exit.status)
                    }
                }
                Err(error) => {
                    let _ = writeln!(
                        stderr,
                        "psiv-check candidate: cannot wait on {}: {error}",
                        step.program.display()
                    );
                    1
                }
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            match child.wait() {
                Ok(status) => exit_status_code(status),
                Err(error) => {
                    let _ = writeln!(
                        stderr,
                        "psiv-check candidate: cannot wait on {}: {error}",
                        step.program.display()
                    );
                    1
                }
            }
        }
    }
}

/// Build the `Command` for a step, resolving multi-component relative program
/// paths against `root`.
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
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(io::Error::other("expected a regular tape file"));
    }
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 8192];
    loop {
        #[cfg(target_os = "linux")]
        psiv_gate::supervise::check_stop()?;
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
/// (exit 2) or interrupted by a supervised stop signal.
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
    if !matches!(sha.len(), 40 | 64) || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("git rev-parse HEAD returned an invalid commit SHA".to_owned());
    }
    if let Some(sig) = stopped_signal() {
        return Err(format!("stopped by signal {sig}"));
    }

    let short_sha = sha[..7].to_owned();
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
        config.gate_binary.as_deref(),
        config.native_verify_binary.as_deref(),
    );
    let mut failures = Vec::new();
    let mut records = Vec::with_capacity(step_list.len());
    let mut build_failed = false;
    for step in &step_list {
        if let Some(sig) = stopped_signal() {
            return Err(format!("stopped by signal {sig}"));
        }
        let log_rel = out_rel.join(format!("{}.log", step.name));
        let start = Instant::now();
        // Never run an older release binary left behind by a failed or diverted build.
        let needs_build = match step.name {
            "route" | "resume" => true,
            "flash-attack" => config.native_verify_binary.is_none(),
            "gate" => config.gate_binary.is_none(),
            _ => false,
        };
        let code = if build_failed && needs_build {
            let path = resolve_program(&config.root, &step.program);
            let error = format!("no verified build product for {}", path.display());
            fs::write(config.root.join(&log_rel), format!("{error}\n"))
                .map_err(|e| e.to_string())?;
            if path.exists() { 126 } else { 127 }
        } else {
            runner.run_step(config, step, &log_rel, stderr)
        };
        if step.name == "build" {
            build_failed = code != 0;
        }
        if let Some(sig) = stopped_signal() {
            return Err(format!("stopped by signal {sig}"));
        }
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

    if let Some(sig) = stopped_signal() {
        return Err(format!("stopped by signal {sig}"));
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
    let staging = out_abs.join("receipt.json.tmp");
    if let Some(sig) = stopped_signal() {
        return Err(format!("stopped by signal {sig}"));
    }
    File::create_new(&staging)
        .and_then(|mut file| file.write_all(serialized.as_bytes()))
        .map_err(|error| format!("cannot write {}: {error}", staging.display()))?;
    if let Some(sig) = stopped_signal() {
        let _ = fs::remove_file(&staging);
        return Err(format!("stopped by signal {sig}"));
    }
    // Link a complete file without following or replacing an existing verdict.
    let published = fs::hard_link(&staging, &receipt_abs);
    let _ = fs::remove_file(&staging);
    published.map_err(|error| format!("cannot publish {}: {error}", receipt_abs.display()))?;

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

    if let Some(sig) = stopped_signal() {
        fs::remove_file(&receipt_abs)
            .map_err(|e| format!("cannot retract interrupted receipt: {e}"))?;
        return Err(format!("stopped by signal {sig}"));
    }
    Ok(failures.is_empty())
}

fn git_output(command: &mut Command) -> io::Result<std::process::Output> {
    #[cfg(target_os = "linux")]
    if psiv_gate::supervise::is_installed() {
        return psiv_gate::supervise::run_cancellable(command)?
            .ok_or_else(|| io::Error::other("could not launch git"));
    }
    command.output()
}

fn run_git(root: &Path, args: &[&str]) -> Result<String, String> {
    let mut cmd = Command::new("git");
    cmd.current_dir(root).args(args).stdin(Stdio::null());
    let output = git_output(&mut cmd)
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
mod tests;
