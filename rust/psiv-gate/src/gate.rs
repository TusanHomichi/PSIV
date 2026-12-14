//! Gate CLI (`psiv-gate gate`), sole executor of the repository gate.
//!
//! Runs toolchain preflight before locking, acquires the outer gate lock and
//! inner exclusive heavy reservation in order (or validates a genuine exclusive
//! ancestor for nested runs), then owns subreaper supervision, lane scheduling,
//! progress reporting, and atomic receipt publication.

mod counts;
mod lanes;
mod preflight;
mod supervise;

use crate::lock_cli::{
    self, ObtainError, Reservation,
    gate_lock::{GateLock, GateLockError},
};
use lanes::Record;
use psiv_gate::admission::LockClass;
use psiv_gate::flock::{self, AncestorScope};
use psiv_gate::locations::LockPaths;
use psiv_gate::tree_rss::format_utc;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::env;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Instant, SystemTime};

const GATE_INPUTS: [&str; 3] = [
    "Phantasy Star IV (USA).md",
    "reference/ps4disasm",
    "runtime-pack",
];
// Test and Clippy share Cargo's debug lock. Certify can wait on that lane,
// which never waits back. Repository checks build into their own target.
const GATE_LANES: [[&str; 2]; 3] = [["test", "clippy"], ["checks", "suite"], ["fmt", "certify"]];

#[derive(Serialize)]
#[serde(rename_all = "lowercase")]
enum Tier {
    Full,
    Fast,
}

#[derive(Serialize)]
struct Git {
    candidate_sha: Option<String>,
    short_sha: String,
    dirty: Option<bool>,
    dirty_paths: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    git_error: Option<String>,
}

#[derive(Deserialize)]
struct Inventory {
    commands: HashMap<String, String>,
    full: Vec<String>,
    fast: Vec<String>,
}

struct Step {
    name: String,
    command: String,
}

struct Plan {
    steps: Vec<Step>,
    lanes: Vec<Vec<usize>>,
}

impl Inventory {
    fn plan(&self, tier: &Tier) -> io::Result<Plan> {
        let names = match tier {
            Tier::Full => &self.full,
            Tier::Fast => &self.fast,
        };
        let mut steps = Vec::new();
        let mut seen = HashSet::new();
        for name in names {
            let Some(command) = self.commands.get(name) else {
                return Err(io::Error::other(format!("unknown command {name}")));
            };
            if !seen.insert(command) {
                return Err(io::Error::other(format!("duplicate command {name}")));
            }
            steps.push(Step {
                name: name.clone(),
                command: command.clone(),
            });
        }
        let lanes = match tier {
            Tier::Fast => vec![(0..steps.len()).collect()],
            Tier::Full => lanes_for(names, &GATE_LANES)?,
        };
        Ok(Plan { steps, lanes })
    }
}

fn lanes_for(names: &[String], lanes: &[[&str; 2]]) -> io::Result<Vec<Vec<usize>>> {
    let mut result = Vec::new();
    let mut seen = HashSet::new();
    for lane in lanes {
        let mut indices = Vec::new();
        for name in lane {
            let index = names
                .iter()
                .position(|v| v == name)
                .ok_or_else(|| io::Error::other(format!("unknown lane command {name}")))?;
            if indices.last().is_some_and(|&last| last >= index) || !seen.insert(index) {
                return Err(io::Error::other(format!(
                    "repeated or out-of-order command {name}"
                )));
            }
            indices.push(index);
        }
        result.push(indices);
    }
    if seen.len() != names.len() {
        return Err(io::Error::other(
            "lanes must hold every command exactly once",
        ));
    }
    Ok(result)
}

#[derive(Serialize)]
struct Receipt {
    #[serde(flatten)]
    git: Git,
    missing_inputs: Vec<&'static str>,
    started_utc: String,
    finished_utc: String,
    duration_s: f64,
    lanes: Vec<Vec<usize>>,
    exit_code: u8,
    receipt_dir: PathBuf,
    tier: Tier,
    heavy_lock_class: String,
    cpu_count: usize,
    cargo_build_jobs: usize,
    rust_test_threads: usize,
    commands: Vec<Record>,
    summary: String,
}

fn display_path(path: &Path, root: &Path) -> PathBuf {
    match path.strip_prefix(root) {
        Ok(p) if p.as_os_str().is_empty() => PathBuf::from("."),
        Ok(p) => p.into(),
        Err(_) => path.into(),
    }
}

fn utc() -> String {
    format_utc(SystemTime::now())
}

fn seconds(start: Instant) -> f64 {
    (start.elapsed().as_secs_f64() * 1000.0).round_ties_even() / 1000.0
}

fn progress(line: std::fmt::Arguments<'_>) -> io::Result<()> {
    let mut out = io::stdout().lock();
    writeln!(out, "{line}")?;
    out.flush()
}

impl Receipt {
    fn summary(&self) -> String {
        let label = match self.tier {
            Tier::Full => "gate",
            Tier::Fast => "fast tier",
        };
        let total = self.commands.len();
        let wall = self.duration_s;
        let failed: Vec<_> = self
            .commands
            .iter()
            .filter(|r| r.exit_code != 0)
            .map(|r| format!("{} exit={}", r.stem(), r.exit_code))
            .collect();
        let mut parts = vec![if failed.is_empty() {
            format!("{label} OK: {total}/{total} commands passed in {wall:.1}s")
        } else {
            format!(
                "{label} FAILED: {}/{total} commands failed in {wall:.1}s ({})",
                failed.len(),
                failed.join(", ")
            )
        }];
        if !self.missing_inputs.is_empty() {
            parts.push(format!(
                "partial: {} missing",
                self.missing_inputs.join(", ")
            ));
        }
        for r in &self.commands {
            if r.counts.reported() {
                parts.push(format!("{} {}", r.stem(), r.counts));
            }
        }
        parts.push(format!("receipt={}", self.receipt_dir.display()));
        parts.join("; ")
    }
}

// Do not expose a successful receipt until the final progress write has
// returned, all children are gone and no stop is pending. A private file
// also avoids writing through an existing link at the destination.
struct Pending {
    scratch: PathBuf,
    path: PathBuf,
    code: u8,
}

impl Pending {
    fn publish(self) -> io::Result<u8> {
        supervise::check_stop()?;
        fs::rename(&self.scratch, &self.path)?;
        if let Err(stopped) = supervise::check_stop() {
            fs::remove_file(&self.path)?;
            return Err(stopped);
        }
        Ok(self.code)
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.scratch);
    }
}

struct RunSpec {
    receipt_dir: PathBuf,
    git: Git,
    cpu_count: usize,
    tier: Tier,
    lock_class: String,
    cargo_build_jobs: usize,
    rust_test_threads: usize,
    child_env: BTreeMap<OsString, OsString>,
}

fn execute(spec: RunSpec, plan: Plan) -> io::Result<Pending> {
    let root = std::env::current_dir()?;
    let dir = &spec.receipt_dir;
    let receipt_dir = display_path(dir, &root);
    let missing_inputs = GATE_INPUTS
        .into_iter()
        .filter(|name| !root.join(name).exists())
        .collect();
    let started_utc = utc();
    fs::create_dir_all(dir)?;
    progress(format_args!(
        "gate: {} commands in {} lane(s) -> {}",
        plan.steps.len(),
        plan.lanes.len(),
        receipt_dir.display()
    ))?;
    let started = Instant::now();
    let records = lanes::run(
        &plan,
        &root,
        dir,
        &spec.lock_class,
        &spec.child_env,
        lanes::sample,
    )?;
    let mut receipt = Receipt {
        git: spec.git,
        missing_inputs,
        started_utc,
        finished_utc: utc(),
        duration_s: seconds(started),
        lanes: plan.lanes,
        exit_code: u8::from(records.iter().any(|r| r.exit_code != 0)),
        receipt_dir,
        tier: spec.tier,
        heavy_lock_class: spec.lock_class,
        cpu_count: spec.cpu_count,
        cargo_build_jobs: spec.cargo_build_jobs,
        rust_test_threads: spec.rust_test_threads,
        commands: records,
        summary: String::new(),
    };
    receipt.summary = receipt.summary();
    let mut json = serde_json::to_string_pretty(&receipt)?;
    json.push('\n');
    supervise::check_stop()?;
    let scratch = dir.join(format!(".receipt-{}.tmp", std::process::id()));
    let mut file = fs::File::create_new(&scratch)?;
    let pending = Pending {
        scratch,
        path: dir.join("receipt.json"),
        code: receipt.exit_code,
    };
    file.write_all(json.as_bytes())?;
    drop(file);
    supervise::check_stop()?;
    progress(format_args!("{}", receipt.summary))?;
    Ok(pending)
}

fn load_plan(tier: &Tier) -> io::Result<Plan> {
    let inventory: Inventory = serde_json::from_str(include_str!("../commands.json"))?;
    inventory.plan(tier)
}

#[derive(Debug, Default, PartialEq, Eq)]
struct GateArgs {
    fast: bool,
    wait: bool,
    list: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum CliAction {
    Help,
    Run(GateArgs),
}

fn gate_usage() -> &'static str {
    "usage: psiv-gate gate [--fast] [--wait] [--list]"
}

fn parse_gate_args(args: &[String]) -> Result<CliAction, String> {
    let mut parsed = GateArgs::default();
    for arg in args {
        match arg.as_str() {
            "-h" | "--help" => return Ok(CliAction::Help),
            "--fast" => parsed.fast = true,
            "--wait" => parsed.wait = true,
            "--list" => parsed.list = true,
            other => return Err(format!("unknown argument {other}")),
        }
    }
    Ok(CliAction::Run(parsed))
}

// Field order matters: release the inner heavy reservation before the outer
// gate lock once descendants are reaped and publication has finished.
struct GateLocks {
    _heavy: Reservation,
    _gate: GateLock,
}

enum GateError {
    Unequipped(Vec<String>),
    Refused(String),
    Stopped,
    Failed(io::Error),
}

impl From<io::Error> for GateError {
    fn from(err: io::Error) -> Self {
        if err.kind() == io::ErrorKind::Interrupted {
            Self::Stopped
        } else {
            Self::Failed(err)
        }
    }
}

fn regular_lock_identity(
    path: &Path,
    metadata: io::Result<fs::Metadata>,
) -> Result<(u64, u64), GateError> {
    let meta = metadata
        .map_err(|err| GateError::Refused(format!("lock file {}: {err}", path.display())))?;
    if !meta.is_file() {
        return Err(GateError::Refused(format!(
            "lock file {}: expected a regular lock file",
            path.display()
        )));
    }
    Ok((meta.dev(), meta.ino()))
}

fn same_lock_target(gate_canonical: &Path, gate_inode: (u64, u64), heavy_path: &Path) -> bool {
    if let Ok(heavy_abs) = std::path::absolute(heavy_path)
        && heavy_abs == gate_canonical
    {
        return true;
    }
    if let Ok(heavy_meta) = fs::metadata(heavy_path) {
        return (heavy_meta.dev(), heavy_meta.ino()) == gate_inode;
    }
    false
}

fn validate_nested_exclusive_ancestor(heavy_path: &Path) -> Result<(), GateError> {
    let is_regular = fs::metadata(heavy_path).is_ok_and(|meta| meta.is_file());
    if !is_regular {
        return Err(GateError::Refused(format!(
            "heavy lock {}: marked held ({}) without an exclusive ancestor lock",
            heavy_path.display(),
            lock_cli::HELD
        )));
    }
    let holders =
        flock::ancestor_holders(heavy_path, std::process::id(), AncestorScope::ExcludeSelf)
            .map_err(|err| {
                GateError::Refused(format!(
                    "cannot verify nested heavy lock {}: {err}",
                    heavy_path.display()
                ))
            })?;
    if !holders.iter().any(|holder| holder.mode.is_write()) {
        return Err(GateError::Refused(format!(
            "heavy lock {}: marked held ({}) without an exclusive ancestor lock",
            heavy_path.display(),
            lock_cli::HELD
        )));
    }
    Ok(())
}

fn is_stopped() -> bool {
    supervise::stopped().ok().flatten().is_some()
}

fn run_gate(
    opts: GateArgs,
    tier: Tier,
    plan: Plan,
    held_locks: &mut Option<GateLocks>,
) -> Result<Pending, GateError> {
    let root = env::current_dir()?;
    let preflight_cores = preflight::available_cores();
    let preflight_env = preflight::gate_environment(env::vars_os(), preflight_cores);
    let missing = preflight::toolchain_missing(&preflight_env, &root)?;
    if !missing.is_empty() {
        return Err(GateError::Unequipped(missing));
    }

    supervise::check_stop()?;
    let paths = LockPaths::detect(&root, env::var_os("PSIV_HEAVY_LOCK").as_deref(), |cmd| {
        preflight::run_cancellable(cmd.env_clear().envs(&preflight_env))
    })?;
    supervise::check_stop()?;

    // Refuse existing special files before waiting or creating queue
    // sidecars. Recheck the opened handles in case a path was replaced.
    for path in [&paths.gate, &paths.heavy] {
        match fs::metadata(path) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            result => {
                regular_lock_identity(path, result)?;
            }
        }
    }

    // Under a heavy holder the heavy lock is already taken, so waiting on the
    // outer gate lock would invert the lock order and could deadlock: refuse.
    let nested_marker = lock_cli::is_heavy_lock_marked(&paths.heavy);
    let gate_lock = lock_cli::gate_lock::acquire_file(
        &paths.gate,
        opts.wait && !nested_marker,
        Some(&is_stopped),
    )
    .map_err(|err| match err {
        GateLockError::Refused(msg) => GateError::Refused(msg),
        GateLockError::Cancelled => GateError::Stopped,
    })?;
    let gate_inode = regular_lock_identity(&gate_lock.path, gate_lock.file.metadata())?;

    if same_lock_target(&gate_lock.path, gate_inode, &paths.heavy) {
        return Err(GateError::Refused(format!(
            "gate refuses to start: gate lock and heavy lock resolve to the same file {}",
            gate_lock.path.display()
        )));
    }

    let heavy = lock_cli::obtain_for_gate(
        &paths.heavy,
        matches!(tier, Tier::Full),
        Box::new(is_stopped),
    )
    .map_err(|err| match err {
        ObtainError::Refused(msg) => GateError::Refused(msg),
        ObtainError::Cancelled => GateError::Stopped,
    })?;
    if heavy.class() != LockClass::Exclusive {
        return Err(GateError::Refused(format!(
            "gate refuses to start: expected exclusive heavy lock, got {}",
            heavy.class()
        )));
    }

    if heavy.is_nested() {
        if same_lock_target(&gate_lock.path, gate_inode, heavy.path()) {
            return Err(GateError::Refused(format!(
                "gate refuses to start: gate lock and heavy lock resolve to the same file {}",
                gate_lock.path.display()
            )));
        }
        validate_nested_exclusive_ancestor(heavy.path())?;
    } else {
        let primary = heavy.primary_file().ok_or_else(|| {
            GateError::Refused("gate refuses to start: missing exclusive heavy lock handle".into())
        })?;
        let heavy_inode = regular_lock_identity(heavy.path(), primary.metadata())?;
        if heavy_inode == gate_inode || heavy.path() == gate_lock.path {
            return Err(GateError::Refused(format!(
                "gate refuses to start: gate lock and heavy lock resolve to the same file {}",
                gate_lock.path.display()
            )));
        }
    }

    let heavy_path = heavy.path().to_path_buf();
    let heavy_class = heavy.class().as_str().to_owned();
    let heavy_slots = heavy.slots();
    *held_locks = Some(GateLocks {
        _heavy: heavy,
        _gate: gate_lock,
    });

    // Post-admission: read Git state, derive receipt directory, and execute
    // under both held locks.
    supervise::check_stop()?;
    let cores = preflight::available_cores();
    let jobs = preflight::cargo_parallelism(cores);
    let mut child_env = preflight::gate_environment(env::vars_os(), cores);
    child_env.insert(OsString::from(lock_cli::HELD), heavy_path.into_os_string());
    child_env.insert(
        OsString::from(lock_cli::CLASS),
        OsString::from(&heavy_class),
    );
    child_env.insert(
        OsString::from(lock_cli::SLOTS),
        OsString::from(heavy_slots.to_string()),
    );
    let exe = fs::canonicalize(env::current_exe()?)?;
    child_env.insert(
        OsString::from(preflight::GATE_BINARY_ENV),
        exe.into_os_string(),
    );

    let git = preflight::git_info(&root, &child_env)?;
    let receipt_dir = preflight::receipt_dir_for(
        &root,
        matches!(tier, Tier::Fast),
        env::var_os(preflight::RECEIPT_ENV).as_deref(),
        &git.short_sha,
        SystemTime::now(),
    )?;
    supervise::check_stop()?;

    execute(
        RunSpec {
            receipt_dir,
            git,
            cpu_count: cores,
            tier,
            lock_class: heavy_class,
            cargo_build_jobs: jobs,
            rust_test_threads: jobs,
            child_env,
        },
        plan,
    )
    .map_err(GateError::from)
}

pub fn run_cli(args: &[String]) -> ExitCode {
    let opts = match parse_gate_args(args) {
        Ok(CliAction::Help) => {
            println!("{}", gate_usage());
            return ExitCode::SUCCESS;
        }
        Ok(CliAction::Run(opts)) => opts,
        Err(msg) => {
            eprintln!("psiv-gate gate: {msg}");
            eprintln!("{}", gate_usage());
            return ExitCode::from(preflight::EXIT_REFUSED);
        }
    };
    let tier = if opts.fast { Tier::Fast } else { Tier::Full };
    let plan = match load_plan(&tier) {
        Ok(plan) => plan,
        Err(error) => {
            eprintln!("gate: {error}");
            return ExitCode::FAILURE;
        }
    };
    if opts.list {
        for step in &plan.steps {
            println!("{}", step.command);
        }
        return ExitCode::SUCCESS;
    }

    let mut held_locks: Option<GateLocks> = None;
    let outcome = supervise::install()
        .map_err(GateError::Failed)
        .and_then(|()| supervise::protect_descriptors().map_err(GateError::Failed))
        .and_then(|()| run_gate(opts, tier, plan, &mut held_locks));

    // Reap every descendant before publishing a receipt or releasing locks.
    supervise::stop_descendants();

    let published = match outcome {
        Ok(pending) => pending.publish().map_err(GateError::from),
        Err(err) => Err(err),
    };
    drop(held_locks);

    match published {
        Ok(code) => code.into(),
        Err(_) if let Ok(Some(signal)) = supervise::stopped() => {
            eprintln!(
                "gate: stopped by signal {signal}; every command it started was stopped, no receipt"
            );
            (128 + signal).into()
        }
        Err(GateError::Stopped) => {
            eprintln!("gate: stopped; every command it started was stopped, no receipt");
            ExitCode::FAILURE
        }
        Err(GateError::Unequipped(missing)) => {
            eprintln!(
                "gate: this environment can't run the gate, nothing was run: no {} (docs/DEVELOPMENT.md, \"Current environment\"; `nix develop` has all of it)",
                missing.join(", ")
            );
            ExitCode::from(preflight::EXIT_UNEQUIPPED)
        }
        Err(GateError::Refused(msg)) => {
            eprintln!("{msg}");
            ExitCode::from(preflight::EXIT_REFUSED)
        }
        Err(GateError::Failed(error)) => {
            eprintln!("gate: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests;
