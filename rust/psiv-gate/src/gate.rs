//! Execution after tools/gate.py has acquired both locks. This is a private
//! exec boundary, never a second public way to start a gate.

mod admission;
mod counts;
mod lanes;
mod supervise;

use lanes::Record;
use psiv_gate::tree_rss::format_utc;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Write};
use std::os::fd::RawFd;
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

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Tier {
    Full,
    Fast,
}

#[derive(Deserialize, Serialize)]
struct Git {
    candidate_sha: Option<String>,
    short_sha: String,
    dirty: Option<bool>,
    dirty_paths: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    git_error: Option<String>,
}

#[derive(Deserialize)]
struct Admission {
    locks: Vec<RawFd>,
    receipt_dir: PathBuf,
    git: Git,
    cpu_count: usize,
    tier: Tier,
    lock_class: String,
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

fn parallelism(key: &str) -> io::Result<usize> {
    std::env::var(key)
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|&v| v > 0)
        .ok_or_else(|| io::Error::other(format!("invalid {key}")))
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

fn execute(admission: Admission, plan: Plan) -> io::Result<Pending> {
    let root = std::env::current_dir()?;
    let dir = &admission.receipt_dir;
    let receipt_dir = display_path(dir, &root);
    let missing_inputs = GATE_INPUTS
        .into_iter()
        .filter(|name| !root.join(name).exists())
        .collect();
    let started_utc = utc();
    let cargo_build_jobs = parallelism("CARGO_BUILD_JOBS")?;
    let rust_test_threads = parallelism("RUST_TEST_THREADS")?;
    fs::create_dir_all(dir)?;
    progress(format_args!(
        "gate: {} commands in {} lane(s) -> {}",
        plan.steps.len(),
        plan.lanes.len(),
        receipt_dir.display()
    ))?;
    let started = Instant::now();
    let records = lanes::run(&plan, &root, dir, &admission.lock_class, lanes::sample)?;
    let mut receipt = Receipt {
        git: admission.git,
        missing_inputs,
        started_utc,
        finished_utc: utc(),
        duration_s: seconds(started),
        lanes: plan.lanes,
        exit_code: u8::from(records.iter().any(|r| r.exit_code != 0)),
        receipt_dir,
        tier: admission.tier,
        heavy_lock_class: admission.lock_class,
        cpu_count: admission.cpu_count,
        cargo_build_jobs,
        rust_test_threads,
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

fn admitted(args: &[String]) -> io::Result<Pending> {
    let [fd] = args else {
        return Err(io::Error::other("expected admission from tools/gate.py"));
    };
    let fd: RawFd = fd.parse().map_err(io::Error::other)?;
    if fd < 3 {
        return Err(io::Error::other("expected an inherited request descriptor"));
    }
    supervise::protect_descriptors()?;
    let admission: Admission =
        serde_json::from_reader(fs::File::open(format!("/proc/self/fd/{fd}"))?)?;
    admission::check(&admission.locks, &admission.lock_class)?;
    let inventory: Inventory = serde_json::from_str(include_str!("../commands.json"))?;
    let plan = inventory.plan(&admission.tier)?;
    supervise::check_stop()?;
    execute(admission, plan)
}

pub fn run_admitted(args: &[String]) -> ExitCode {
    let result = supervise::install().and_then(|()| admitted(args));
    // Covers bootstrap children even when admission or setup failed before
    // the first lane. The lane guard also reaps on panic or command error.
    supervise::stop_descendants();
    match result.and_then(Pending::publish) {
        Ok(code) => code.into(),
        Err(_) if let Ok(Some(signal)) = supervise::stopped() => {
            eprintln!(
                "gate: stopped by signal {signal}; every command it started was stopped, no receipt"
            );
            (128 + signal).into()
        }
        Err(error) => {
            eprintln!("gate: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests;
