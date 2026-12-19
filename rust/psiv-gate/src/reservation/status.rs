//! Read a single ownership sample for the main file and its numbered
//! reservations. Reporting is advisory and never decides who gets a lock.
#[cfg(test)]
mod tests;

use super::evidence::{LockEvidence, LockInventory};
use crate::admission::{LockClass, Queue, UNIT_MB, UNITS_ENV};
use crate::flock::{HeldLock, ProcEnv, ProcLocksRead};
use crate::lock_reporting::{
    self, BoundedOutputStatus, BoundedWriter, DEFAULT_COMMAND_CHARS, DEFAULT_STATUS_TIMEOUT,
    DEFAULT_WRITE_TIMEOUT, HolderObservation, HolderObserver, LockOwner, ProcessMetadata,
};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

#[derive(Default, Debug, PartialEq, Eq)]
struct Sample {
    owners: Vec<LockOwner>,
    units: usize,
}

fn sample(env: &ProcEnv, path: &Path, policy: ProcLocksRead) -> io::Result<Sample> {
    let path = path.canonicalize()?;
    let held = env.held_locks(&path, policy)?;
    classify(env, &path, &held)
}

fn classify(env: &ProcEnv, path: &Path, held: &[HeldLock]) -> io::Result<Sample> {
    let inventory = LockInventory::scan(env, path)?;
    let evidence = LockEvidence::collect(&inventory, held);
    let owners = evidence
        .by_pid
        .into_iter()
        .filter(|(_, pid_evidence)| pid_evidence.holds_main())
        .map(|(pid, pid_evidence)| LockOwner::new(pid, pid_evidence.status_label()))
        .collect();
    Ok(Sample {
        owners,
        units: evidence.units.len(),
    })
}

struct Observer<'a>(&'a ProcEnv);

impl HolderObserver for Observer<'_> {
    type Error = io::Error;
    fn lock_owners(&self, lock: &Path, policy: ProcLocksRead) -> io::Result<Vec<LockOwner>> {
        sample(self.0, lock, policy).map(|s| s.owners)
    }
    fn process_metadata(&self, pid: u32) -> ProcessMetadata {
        let age = self
            .0
            .process_age(pid)
            .and_then(|secs| Duration::try_from_secs_f64(secs).ok());
        ProcessMetadata::from_text(age, Some(self.0.cmdline(pid)))
    }
}

/// A gate refusal needs the actual file's owners, without reading command
/// lines or process ages. A raw procfs snapshot may include sibling locks.
pub(super) fn gate_pids(env: &ProcEnv, path: &Path) -> io::Result<Vec<u32>> {
    Ok(sample(env, path, ProcLocksRead::WhenUnseen)?
        .owners
        .into_iter()
        .filter_map(|owner| (owner.pid != env.self_pid).then_some(owner.pid))
        .collect())
}

fn holders_in(env: &ProcEnv, path: &Path) -> io::Result<Vec<HolderObservation>> {
    lock_reporting::observe_holders_excluding(
        &Observer(env),
        path,
        env.self_pid,
        DEFAULT_COMMAND_CHARS,
    )
}

pub(super) fn holders(path: &Path) -> io::Result<Vec<HolderObservation>> {
    holders_in(&ProcEnv::live(), path)
}

fn status_cmdline(env: &ProcEnv, pid: u32) -> String {
    lock_reporting::format_cmdline(Some(env.cmdline(pid).as_bytes()), usize::MAX)
}

struct StatusRequest {
    env: ProcEnv,
    path: PathBuf,
    cap: usize,
    budget: Option<usize>,
}

fn describe_with<S>(
    out: &mut Vec<u8>,
    request: &StatusRequest,
    stopped: &AtomicBool,
    sample_lock: S,
) -> io::Result<()>
where
    S: FnOnce(&ProcEnv, &Path, ProcLocksRead) -> io::Result<Sample>,
{
    let shown = match request.budget {
        None => format!("none ({UNITS_ENV} unset)"),
        Some(n) => {
            let costs = LockClass::ALL
                .into_iter()
                .filter_map(|class| {
                    class
                        .units_per_holder()
                        .map(|units| format!("{class} {units}"))
                })
                .collect::<Vec<_>>()
                .join(", ");
            format!("{n} units of {UNIT_MB} MB; units per holder: {costs}")
        }
    };
    writeln!(
        out,
        "heavy lock {} (capture slots: {}; budget: {shown})",
        request.path.display(),
        request.cap
    )?;
    if !request.path.try_exists()? {
        return writeln!(out, "holders: none");
    }
    let sample = sample_lock(&request.env, &request.path, ProcLocksRead::Always)?;
    if stopped.load(Ordering::Acquire) {
        return Ok(());
    }
    if let Some(n) = request.budget {
        writeln!(out, "units in use: {} of {n}", sample.units)?;
    }
    writeln!(
        out,
        "holders:{}",
        if sample.owners.is_empty() {
            " none"
        } else {
            ""
        }
    )?;
    for holder in sample.owners {
        if stopped.load(Ordering::Acquire) {
            return Ok(());
        }
        writeln!(
            out,
            "  {} {}: {}",
            holder.pid,
            holder.mode,
            status_cmdline(&request.env, holder.pid)
        )?;
    }
    if stopped.load(Ordering::Acquire) {
        return Ok(());
    }
    let entries = Queue::open(request.path.canonicalize()?)?.snapshot()?;
    if stopped.load(Ordering::Acquire) {
        return Ok(());
    }
    writeln!(
        out,
        "waiters:{}",
        if entries.is_empty() { " none" } else { "" }
    )?;
    for entry in entries {
        if stopped.load(Ordering::Acquire) {
            return Ok(());
        }
        let prefix = entry
            .rank
            .label()
            .map_or_else(String::new, |s| format!("{s} "));
        writeln!(
            out,
            "  {} {prefix}{}: {}",
            entry.pid,
            entry.lock_class,
            status_cmdline(&request.env, entry.pid)
        )?;
    }
    Ok(())
}

fn print_with<S>(
    request: StatusRequest,
    sink: &BoundedWriter,
    scan_timeout: Duration,
    write_timeout: Duration,
    sample_lock: S,
) -> io::Result<BoundedOutputStatus>
where
    S: FnOnce(&ProcEnv, &Path, ProcLocksRead) -> io::Result<Sample> + Send + 'static,
{
    lock_reporting::bounded_output_to_writer(
        move |out, stopped| describe_with(out, &request, stopped, sample_lock),
        sink,
        scan_timeout,
        write_timeout,
    )
}

pub(super) fn print(path: PathBuf, cap: usize, budget: Option<usize>) -> io::Result<()> {
    let sink = lock_reporting::NativeChannel::StatusStdout.bounded_writer();
    let request = StatusRequest {
        env: ProcEnv::live(),
        path,
        cap,
        budget,
    };
    print_with(
        request,
        &sink,
        DEFAULT_STATUS_TIMEOUT,
        DEFAULT_WRITE_TIMEOUT,
        sample,
    )?;
    Ok(())
}
