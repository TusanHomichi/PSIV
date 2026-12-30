//! User systemd scope isolation and temporary directory guards for `pr-gate`.

use super::{PrGateError, check_stopped};
use nix::sys::wait::{WaitPidFlag, WaitStatus, waitpid};
use psiv_gate::supervise;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::env;
use std::ffi::OsString;
use std::fs::{self, DirBuilder};
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Seconds a step's scope has to end after SIGTERM before SIGKILL.
pub(super) const GRACE_S: u64 = 10;

/// Kernel cgroupfs root; systemd's `ControlGroup=` is relative to this path.
pub(super) const CGROUPS: &str = "/sys/fs/cgroup";

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Private `0700` temporary directory under `TMPDIR` (or `/tmp`), removed on drop.
pub(super) struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    pub(super) fn new(prefix: &str) -> io::Result<Self> {
        let raw_base = env::var_os("TMPDIR")
            .filter(|v| !v.is_empty())
            .map_or_else(|| PathBuf::from("/tmp"), PathBuf::from);
        let base = if raw_base.is_absolute() {
            raw_base
        } else {
            env::current_dir()?.join(raw_base)
        };
        fs::create_dir_all(&base)?;
        let base = fs::canonicalize(&base)?;
        let pid = std::process::id();
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        loop {
            let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let candidate = base.join(format!("{prefix}{pid}-{nanos:x}-{seq}"));
            match DirBuilder::new().mode(0o700).create(&candidate) {
                Ok(()) => return Ok(Self { path: candidate }),
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(err) => return Err(err),
            }
        }
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Deterministic scope name shared by every step on `worktree`.
pub(super) fn scope_for(worktree: &Path) -> String {
    let digest = Sha256::digest(worktree.as_os_str().as_encoded_bytes());
    let mut hex = String::with_capacity(16);
    for byte in &digest[..8] {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    format!("psiv-pr-gate-{hex}.scope")
}

/// The unit of the user's systemd manager this process runs in, if any.
pub(super) fn caller_unit(cgroups: &Path) -> Option<String> {
    let text = fs::read_to_string(cgroups).ok()?;
    for line in text.lines() {
        let Some(rest) = line.strip_prefix("0::") else {
            continue;
        };
        let parts: Vec<&str> = rest.split('/').collect();
        let Some((&last, parents)) = parts.split_last() else {
            continue;
        };
        if parents
            .iter()
            .any(|p| p.starts_with("user@") && p.ends_with(".service"))
            && (last.ends_with(".service") || last.ends_with(".scope"))
        {
            return Some(last.to_owned());
        }
    }
    None
}

/// `systemd-run`'s `--property=` binding a scope to `unit`, doubling backslashes
/// so systemd's word parser delivers escaped unit names (`\x2d`) intact (#290).
pub(super) fn binds_to(unit: &str) -> String {
    format!("--property=BindsTo={}", unit.replace('\\', "\\\\"))
}

/// Whether the cgroup `group` under `cgroups` still holds a live process.
pub(super) fn populated(group: &str, cgroups: &Path) -> bool {
    if group.is_empty() {
        return false;
    }
    let events_path = cgroups
        .join(group.trim_start_matches('/'))
        .join("cgroup.events");
    match fs::read_to_string(&events_path) {
        Ok(text) => !text.lines().any(|line| line == "populated 0"),
        Err(err) if err.kind() == io::ErrorKind::NotFound => false,
        Err(_) => true,
    }
}

fn systemctl(args: &[&str]) -> Result<Output, PrGateError> {
    Command::new("systemctl")
        .arg("--user")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|_| PrGateError::Unsupervised("no user systemd manager ran its steps".into()))
}

/// Stop `scope` if running, then verify it is inactive/failed and its cgroup is
/// gone or empty. Runs to completion even when a stop signal is pending.
pub(super) fn stop_scope(scope: &str, cgroups: &Path) -> Result<(), PrGateError> {
    let _ = systemctl(&["stop", scope])?;
    let shown = systemctl(&[
        "show",
        "--property=ActiveState",
        "--property=ControlGroup",
        scope,
    ])?;
    if !shown.status.success() {
        return Err(PrGateError::Unsupervised(
            "no user systemd manager ran its steps".into(),
        ));
    }
    let stdout = String::from_utf8_lossy(&shown.stdout);
    let mut props = HashMap::new();
    for line in stdout.lines() {
        if let Some((k, v)) = line.split_once('=') {
            props.insert(k, v);
        }
    }
    let state = props.get("ActiveState").copied().unwrap_or("");
    let group = props.get("ControlGroup").copied().unwrap_or("");
    if !matches!(state, "inactive" | "failed") || populated(group, cgroups) {
        return Err(PrGateError::Unsupervised(
            "what a step started outlived its stop".into(),
        ));
    }
    Ok(())
}

fn reap_zombies() {
    while matches!(
        waitpid(None, Some(WaitPidFlag::WNOHANG)),
        Ok(WaitStatus::Exited(..) | WaitStatus::Signaled(..))
    ) {}
}

/// Run `command` in `cwd` inside user systemd `scope`, passing stdout/stderr
/// through. Always stops and verifies `scope` before returning.
pub(super) fn run_step(
    command: &[String],
    cwd: &Path,
    scope: &str,
    env: Option<&BTreeMap<OsString, OsString>>,
) -> Result<i32, PrGateError> {
    check_stopped()?;
    let marks = TempDirGuard::new("pr-gate-").map_err(|err| {
        let _ = std::io::Write::write_fmt(
            &mut psiv_gate::output::stderr(),
            format_args!("pr gate: cannot create step marker directory: {err}\n"),
        );
        PrGateError::Unsupervised("a step's marker directory couldn't be created".into())
    })?;
    let started = marks.path().join("started");
    let self_exe = env::current_exe().map_err(|err| {
        let _ = std::io::Write::write_fmt(
            &mut psiv_gate::output::stderr(),
            format_args!("pr gate: cannot locate psiv-gate executable: {err}\n"),
        );
        PrGateError::Unsupervised("psiv-gate couldn't locate its own executable".into())
    })?;
    let unit = caller_unit(Path::new("/proc/self/cgroup"));

    let mut cmd = Command::new("systemd-run");
    cmd.args([
        "--user",
        "--scope",
        "--quiet",
        "--collect",
        "--expand-environment=no",
    ])
    .arg(format!("--unit={scope}"))
    .arg(format!("--property=TimeoutStopSec={GRACE_S}s"));
    if let Some(ref caller) = unit {
        cmd.arg(binds_to(caller));
    }
    cmd.arg("--")
        .arg(&self_exe)
        .arg("pr-gate")
        .arg("--exec")
        .arg(&started)
        .arg("--")
        .args(command)
        .current_dir(cwd)
        .stdin(Stdio::null());
    if let Some(env_map) = env {
        cmd.env_clear().envs(env_map);
    }

    let mut child = cmd
        .spawn()
        .map_err(|_| PrGateError::Unsupervised("no user systemd manager ran its steps".into()))?;

    let wait_res = supervise::wait_child_interruptible(&mut child);
    let (final_status, stop_res) = match wait_res {
        Ok(status) => {
            let stop_res = stop_scope(scope, Path::new(CGROUPS));
            (Ok(status), stop_res)
        }
        Err(err) => {
            let _ = stop_scope(scope, Path::new(CGROUPS));
            // Bound and terminate the launcher if a stop hit before scope registration.
            let term_status =
                supervise::terminate_child_tree(&mut child, Duration::from_secs(GRACE_S));
            let stop_res = stop_scope(scope, Path::new(CGROUPS));
            let final_status = if err.kind() == io::ErrorKind::Interrupted {
                term_status
            } else {
                Err(err)
            };
            (final_status, stop_res)
        }
    };
    reap_zombies();

    stop_res?;
    check_stopped()?;

    let status = final_status.map_err(|err| {
        let _ = std::io::Write::write_fmt(
            &mut psiv_gate::output::stderr(),
            format_args!("pr gate: cannot wait on scoped step: {err}\n"),
        );
        PrGateError::Unsupervised("a scoped step couldn't be waited on".into())
    })?;
    if !started.exists() {
        return Err(PrGateError::Unsupervised(
            "a step's scope never ran its command".into(),
        ));
    }
    if let Some(sig) = status.signal() {
        return Err(PrGateError::Stopped(sig as u8));
    }
    Ok(status.code().unwrap_or(1))
}
