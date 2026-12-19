//! Shared heavy-lock and outer gate-lock reservations for `psiv-gate`.
//!
//! Coordinates `psiv-gate lock`, `psiv-gate gate`, and `psiv-gate local-inputs`
//! through one admission, wait-queue, and ancestor-verified nesting policy.

mod evidence;
mod gate_lock;
mod status;
#[cfg(test)]
pub(crate) mod test_holder;
mod wait;

pub use gate_lock::{GateLock, GateLockError};

use self::wait::WaitError;
use crate::admission::{
    CAPTURE_SLOTS_ENV, LockClass, Need, QueueRank, UNITS_ENV, parse_capture_slots, parse_lock_units,
};
use crate::flock::{self, AncestorScope, ProcEnv};
use crate::handoff;
use crate::lock_reporting::{NativeChannel, RUNNER_WAIT_ENV};
use std::env;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, Write};
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

pub const HELD: &str = "PSIV_HEAVY_LOCK_HELD";
pub const CLASS: &str = "PSIV_HEAVY_LOCK_CLASS";
pub const SLOTS: &str = "PSIV_HEAVY_LOCK_SLOTS";
const PRIORITY: &str = "PSIV_LOCK_PRIORITY";
const LOCK_RUN_FORWARD_GRACE: Duration = Duration::from_secs(5);
const LOCK_RUN_REAP_GRACE: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Request<'a> {
    pub class: &'a str,
    pub priority: bool,
    pub slots: usize,
}

#[derive(Debug)]
pub enum ObtainError {
    Refused(String),
    Cancelled,
}

pub struct Reservation {
    path: PathBuf,
    class: LockClass,
    slots: usize,
    // Empty only for nested clients. Dropping each file closes our reference.
    files: Vec<File>,
}

enum Client {
    Command,
    Inherited,
    Grant { gate: bool },
    Gate { full: bool },
    LocalBuild,
}

struct EnvView<'a> {
    overrides: &'a [(OsString, Option<OsString>)],
}

impl<'a> EnvView<'a> {
    const PROCESS: Self = Self { overrides: &[] };

    const fn new(overrides: &'a [(OsString, Option<OsString>)]) -> Self {
        Self { overrides }
    }

    fn var_os(&self, key: &str) -> Option<OsString> {
        let target = OsStr::new(key);
        if let Some((_, val)) = self
            .overrides
            .iter()
            .rev()
            .find(|(k, _)| k.as_os_str() == target)
        {
            return val.clone();
        }
        env::var_os(target)
    }

    fn text(&self, key: &str) -> Result<Option<String>, String> {
        match self.var_os(key) {
            None => Ok(None),
            Some(val) if val.is_empty() => Ok(None),
            Some(val) => val
                .into_string()
                .map(Some)
                .map_err(|_| format!("{key} must be text")),
        }
    }
}

fn refusal(path: &Path, pid: u32) -> String {
    format!(
        "heavy lock {} is already held by your parent pid {pid}; use `python3 tools/heavy_lock.py run --class CLASS -- <command>` or run without a wrapper",
        path.display()
    )
}

fn cap_in(env: &EnvView<'_>) -> Result<usize, String> {
    parse_capture_slots(env.text(CAPTURE_SLOTS_ENV)?.as_deref()).map_err(|e| e.to_string())
}

fn budget_in(env: &EnvView<'_>) -> Result<Option<usize>, String> {
    parse_lock_units(env.text(UNITS_ENV)?.as_deref()).map_err(|e| e.to_string())
}

pub fn cap() -> Result<usize, String> {
    cap_in(&EnvView::PROCESS)
}

pub fn budget() -> Result<Option<usize>, String> {
    budget_in(&EnvView::PROCESS)
}

// Resolve a new leaf relative to its canonical parent, without creating
// the lock file before validation or changing a read-only query.
fn resolved(path: &Path) -> io::Result<PathBuf> {
    let mut path = std::path::absolute(path)?;
    // A symlink can point at a lock that the first caller has yet to
    // create. Resolve that name before deriving the queue and sidecars.
    // Bound a changing chain by Linux's limit for a single pathname.
    for _ in 0..=40 {
        let missing = match path.canonicalize() {
            Ok(real) => return Ok(real),
            Err(err) if err.kind() == io::ErrorKind::NotFound => err,
            Err(err) => return Err(err),
        };
        let Some(name) = path.file_name() else {
            return Err(missing);
        };
        let parent = path.parent().ok_or(missing)?.canonicalize()?;
        match fs::read_link(&path) {
            Ok(target) => path = parent.join(target),
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::InvalidInput
                ) =>
            {
                return Ok(parent.join(name));
            }
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::from_raw_os_error(nix::libc::ELOOP))
}

fn marked_in(path: &Path, env: &EnvView<'_>) -> bool {
    env.var_os(HELD).as_deref() == Some(path.as_os_str())
}

/// Whether `PSIV_HEAVY_LOCK_HELD` currently names `path`'s canonical location.
#[must_use]
pub fn is_heavy_lock_marked(path: &Path) -> bool {
    let Ok(absolute) = std::path::absolute(path) else {
        return false;
    };
    let candidate = resolved(&absolute).unwrap_or(absolute);
    marked_in(&candidate, &EnvView::PROCESS)
}

pub fn check_parent(path: &Path) -> Result<(), String> {
    if path.try_exists().map_err(|e| e.to_string())? {
        let path = path.canonicalize().map_err(|e| e.to_string())?;
        if !marked_in(&path, &EnvView::PROCESS)
            && let Some(parent) = flock::raw_flock_parent(&path, AncestorScope::IncludeSelf)
                .map_err(|e| e.to_string())?
        {
            return Err(refusal(&path, parent.pid));
        }
    }
    Ok(())
}

pub fn print_status(path: PathBuf, cap: usize, budget: Option<usize>) -> io::Result<()> {
    status::print(path, cap, budget)
}

fn missing_ancestor_refusal(path: &Path, outer: LockClass, budget: Option<usize>) -> ObtainError {
    let required = if outer.is_exclusive() {
        "an exclusive ancestor lock".to_owned()
    } else if let Some(units) = budget {
        format!("an ancestor lock for class {outer} ({UNITS_ENV}={units})")
    } else {
        format!("an ancestor lock for class {outer}")
    };
    ObtainError::Refused(format!(
        "heavy lock {}: marked held ({HELD}) without {required}",
        path.display(),
    ))
}

fn validate_nested_ancestor(
    proc_env: &ProcEnv,
    path: &Path,
    outer: LockClass,
    slots: usize,
    limit: usize,
    budget: Option<usize>,
) -> Result<(), ObtainError> {
    let need_slots = if outer == LockClass::Capture {
        slots
    } else {
        1
    };
    Need::validated(outer, need_slots, limit, budget)
        .map_err(|err| ObtainError::Refused(err.to_string()))?;
    let meta = match fs::metadata(path) {
        Ok(meta) if meta.is_file() => meta,
        Ok(_) => return Err(missing_ancestor_refusal(path, outer, budget)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Err(missing_ancestor_refusal(path, outer, budget));
        }
        Err(err) => {
            return Err(ObtainError::Refused(format!(
                "cannot verify nested heavy lock {}: {err}",
                path.display()
            )));
        }
    };
    let inventory = evidence::LockInventory::scan_with_main_inode(proc_env, path, meta.ino())
        .map_err(|err| {
            ObtainError::Refused(format!(
                "cannot verify nested heavy lock {}: {err}",
                path.display()
            ))
        })?;
    let held = proc_env
        .ancestor_locks_on_targets(
            proc_env.self_pid,
            AncestorScope::ExcludeSelf,
            inventory.main_inode,
            &inventory.file_devices,
            &inventory.sibling_inodes(),
            &inventory.dir_devices,
        )
        .map_err(|err| {
            ObtainError::Refused(format!(
                "cannot verify nested heavy lock {}: {err}",
                path.display()
            ))
        })?;
    let collected = evidence::LockEvidence::collect(&inventory, &held);
    let valid = collected
        .by_pid
        .values()
        .any(|pid_ev| pid_ev.satisfies_nested(outer, slots, limit, budget));
    if !valid {
        return Err(missing_ancestor_refusal(path, outer, budget));
    }
    Ok(())
}

impl Reservation {
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    #[must_use]
    pub const fn class(&self) -> LockClass {
        self.class
    }

    #[must_use]
    pub const fn slots(&self) -> usize {
        self.slots
    }

    #[must_use]
    pub fn is_nested(&self) -> bool {
        self.files.is_empty()
    }

    #[must_use]
    pub fn primary_file(&self) -> Option<&File> {
        self.files.first()
    }

    /// Verify a worker handoff against the parent's real lock and slot files.
    /// Never queue for, create or acquire a replacement reservation here.
    pub fn verify_inherited(path: &Path, request: Request<'_>) -> Result<(), String> {
        Self::obtain_with_env(
            path,
            request,
            Client::Inherited,
            &EnvView::PROCESS,
            Box::new(|| false),
        )
        .map(|_| ())
        .map_err(|error| match error {
            ObtainError::Refused(message) => message,
            ObtainError::Cancelled => "cancelled".into(),
        })
    }

    pub fn obtain_for_grant(path: &Path, request: Request<'_>, gate: bool) -> Result<Self, String> {
        Self::obtain_with_env(
            path,
            request,
            Client::Grant { gate },
            &EnvView::PROCESS,
            Box::new(|| false),
        )
        .map_err(|err| match err {
            ObtainError::Refused(msg) => msg,
            ObtainError::Cancelled => "cancelled".into(),
        })
    }

    pub fn obtain_for_gate(
        path: &Path,
        full: bool,
        should_stop: Box<dyn Fn() -> bool + Send>,
    ) -> Result<Self, ObtainError> {
        let request = Request {
            class: LockClass::Exclusive.as_str(),
            slots: 1,
            priority: false,
        };
        Self::obtain_with_env(
            path,
            request,
            Client::Gate { full },
            &EnvView::PROCESS,
            should_stop,
        )
    }

    pub(crate) fn obtain_for_local_build(
        path: &Path,
        class: &str,
        env_overrides: &[(OsString, Option<OsString>)],
    ) -> Result<Self, ObtainError> {
        let request = Request {
            class,
            slots: 1,
            priority: false,
        };
        let env = EnvView::new(env_overrides);
        Self::obtain_with_env(
            path,
            request,
            Client::LocalBuild,
            &env,
            Box::new(|| crate::supervise::check_stop().is_err()),
        )
    }

    fn obtain_with_env(
        path: &Path,
        request: Request<'_>,
        client: Client,
        env: &EnvView<'_>,
        should_stop: Box<dyn Fn() -> bool + Send>,
    ) -> Result<Self, ObtainError> {
        Self::obtain_with_proc_env(path, request, client, env, &ProcEnv::live(), should_stop)
    }

    fn obtain_with_proc_env(
        path: &Path,
        request: Request<'_>,
        client: Client,
        env: &EnvView<'_>,
        proc_env: &ProcEnv,
        should_stop: Box<dyn Fn() -> bool + Send>,
    ) -> Result<Self, ObtainError> {
        if should_stop() {
            return Err(ObtainError::Cancelled);
        }
        let class = request
            .class
            .parse::<LockClass>()
            .map_err(|e| ObtainError::Refused(e.to_string()))?;
        let limit = cap_in(env).map_err(ObtainError::Refused)?;
        let units = budget_in(env).map_err(ObtainError::Refused)?;
        let absolute =
            std::path::absolute(path).map_err(|e| ObtainError::Refused(e.to_string()))?;
        let dir = absolute
            .parent()
            .ok_or_else(|| ObtainError::Refused("missing lock directory".into()))?;
        let verify_nested = matches!(
            client,
            Client::Gate { .. } | Client::LocalBuild | Client::Inherited
        );
        let path = match resolved(&absolute) {
            Ok(path) => path,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                if matches!(client, Client::Inherited)
                    || (verify_nested && marked_in(&absolute, env))
                {
                    absolute
                } else {
                    fs::create_dir_all(dir)
                        .map_err(|e| ObtainError::Refused(format!("{}: {e}", dir.display())))?;
                    resolved(&absolute)
                        .map_err(|e| ObtainError::Refused(format!("{}: {e}", absolute.display())))?
                }
            }
            Err(err) => {
                return Err(ObtainError::Refused(format!(
                    "{}: {err}",
                    absolute.display()
                )));
            }
        };
        if marked_in(&path, env) {
            let outer = env
                .text(CLASS)
                .map_err(ObtainError::Refused)?
                .as_deref()
                .unwrap_or("exclusive")
                .parse::<LockClass>()
                .map_err(|e| ObtainError::Refused(e.to_string()))?;
            if outer != LockClass::Exclusive && outer != class {
                let article = if matches!(class, LockClass::Exclusive | LockClass::Extension) {
                    "an"
                } else {
                    "a"
                };
                return Err(ObtainError::Refused(format!(
                    "heavy lock {}: {article} {class} run was started under a {outer}-class holder; run it under an exclusive holder or on its own",
                    path.display()
                )));
            }
            let slots = match outer {
                LockClass::Exclusive => limit,
                LockClass::Capture => {
                    env.text(SLOTS)
                        .map_err(ObtainError::Refused)?
                        .map_or(Ok(limit), |s| {
                            s.parse::<usize>()
                                .map_err(|_| ObtainError::Refused(format!("invalid {SLOTS}")))
                        })?
                }
                _ => 0,
            };
            if class == LockClass::Capture && request.slots > slots {
                return Err(ObtainError::Refused(format!(
                    "{} capture slots requested under a holder with {slots}",
                    request.slots
                )));
            }
            if verify_nested {
                validate_nested_ancestor(proc_env, &path, outer, slots, limit, units)?;
            }
            return Ok(Self {
                path,
                class: outer,
                slots,
                files: Vec::new(),
            });
        }
        let need = Need::validated(class, request.slots, limit, units)
            .map_err(|e| ObtainError::Refused(e.to_string()))?;
        // Neither the grant helper nor a public runner inherits a parent's
        // CLOEXEC descriptors. A compatible shared lock can be granted
        // immediately, before the queued ancestor check ever runs.
        if matches!(client, Client::Grant { .. })
            || (matches!(client, Client::Command) && class != LockClass::Exclusive)
        {
            let pid = u32::try_from(nix::unistd::getppid().as_raw())
                .map_err(|e| ObtainError::Refused(e.to_string()))?;
            let parent_holds = if matches!(client, Client::Command) {
                proc_env.command_parent_holds(pid, &path)
            } else {
                proc_env
                    .held_by_pid(pid, &path)
                    .map(|locks| !locks.is_empty())
            };
            if parent_holds.map_err(|e| ObtainError::Refused(e.to_string()))? {
                return Err(ObtainError::Refused(refusal(&path, pid)));
            }
        }
        let gate_rank = matches!(
            client,
            Client::Grant { gate: true } | Client::Gate { full: true }
        );
        let priority = request.priority || env.var_os(PRIORITY).as_deref() == Some(OsStr::new("1"));
        let rank = if gate_rank {
            QueueRank::Gate
        } else if priority {
            QueueRank::Priority
        } else {
            QueueRank::Normal
        };
        let channel = match client {
            Client::Gate { .. } => NativeChannel::GateWaitStdout,
            Client::Grant { gate } => wait::channel_for(gate),
            Client::Command | Client::LocalBuild => wait::channel_for(false),
            Client::Inherited => {
                return Err(ObtainError::Refused(format!(
                    "heavy lock {}: expected a matching {HELD} from an ancestor",
                    path.display(),
                )));
            }
        };
        let runner_wait_dir = env
            .var_os(RUNNER_WAIT_ENV)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from);
        let grant =
            wait::acquire_with_channel(&path, need, rank, channel, runner_wait_dir, should_stop)
                .map_err(|err| match err {
                    WaitError::Refused(msg) => ObtainError::Refused(msg),
                    WaitError::Cancelled => ObtainError::Cancelled,
                })?;
        Ok(Self {
            path,
            class,
            slots: grant.granted_slots(),
            files: grant.into_files(),
        })
    }

    pub(crate) fn apply_env(&self, command: &mut Command) {
        command
            .env(HELD, &self.path)
            .env(CLASS, self.class.as_str())
            .env(SLOTS, self.slots.to_string());
    }

    pub fn send(self, socket: i32) -> Result<(), String> {
        let grant = handoff::Grant {
            path: self.path,
            lock_class: self.class.to_string(),
            slots: u32::try_from(self.slots).map_err(|_| "too many slots for the receiver")?,
            nested: self.files.is_empty(),
            count: self.files.len(),
        };
        handoff::send_grant(socket, &grant, self.files).map_err(|e| e.to_string())
    }

    /// Acquire a command reservation for `request`, run a preconfigured
    /// `command` with `PSIV_HEAVY_LOCK_{HELD,CLASS,SLOTS}` applied and
    /// optional combined stdout/stderr redirection to `log`, forward stop
    /// signals when process supervision is installed, and reap adopted
    /// descendants before releasing the lock.
    ///
    /// The caller owns all processes it starts and serializes spawning with
    /// descendant cleanup. CLI entrypoints install [`crate::supervise`] once at startup while
    /// library callers and unit tests keep their existing signal disposition.
    pub fn run_configured_command(
        path: &Path,
        request: Request<'_>,
        command: &mut Command,
        log: Option<&Path>,
        stderr: &mut dyn Write,
    ) -> Result<u8, String> {
        let acquired = match Self::obtain_with_env(
            path,
            request,
            Client::Command,
            &EnvView::PROCESS,
            Box::new(|| crate::supervise::check_stop().is_err()),
        ) {
            Ok(acquired) => acquired,
            Err(ObtainError::Refused(msg)) => return Err(msg),
            Err(ObtainError::Cancelled) => {
                let sig = crate::supervise::stopped()
                    .map_err(|error| error.to_string())?
                    .ok_or("lock acquisition cancelled without a stop signal")?;
                return Ok(128u8.saturating_add(sig));
            }
        };
        let code = acquired
            .run_command(command, log, stderr)
            .unwrap_or_else(|e| {
                let _ = writeln!(stderr, "psiv-gate lock: {e}");
                1
            });
        // Reap every adopted descendant before dropping `acquired` so no
        // worker, Xvfb, or detached grandchild outlives its heavy lock.
        if crate::supervise::is_installed() {
            crate::supervise::stop_descendants_within(LOCK_RUN_REAP_GRACE);
        }
        drop(acquired);
        // A stop can also arrive after the direct child has exited, while
        // adopted descendants still hold up the grant.
        Ok(crate::supervise::stopped()
            .map_err(|error| error.to_string())?
            .map_or(code, |sig| 128u8.saturating_add(sig)))
    }

    /// Execute a preconfigured `command` while this reservation is held,
    /// applying `PSIV_HEAVY_LOCK_{HELD,CLASS,SLOTS}` and optional combined
    /// stdout/stderr redirection to `log`.
    fn run_command(
        &self,
        command: &mut Command,
        log: Option<&Path>,
        stderr: &mut dyn Write,
    ) -> io::Result<u8> {
        if let Some(sig) = crate::supervise::stopped()? {
            return Ok(128u8.saturating_add(sig));
        }
        self.apply_env(command);
        if let Some(path) = log {
            let file = File::create(path).map_err(|e| {
                io::Error::new(e.kind(), format!("cannot open log {}: {e}", path.display()))
            })?;
            command.stderr(file.try_clone()?).stdout(file);
        }
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(e) => {
                let _ = writeln!(stderr, "{}: {e}", command.get_program().to_string_lossy());
                return Ok(if e.kind() == io::ErrorKind::NotFound {
                    127
                } else {
                    126
                });
            }
        };
        let exit = crate::supervise::wait_supervised_child(&mut child, LOCK_RUN_FORWARD_GRACE)?;
        if let Some(sig) = exit.stop_signal {
            return Ok(128u8.saturating_add(sig));
        }
        Ok(exit
            .status
            .code()
            .unwrap_or_else(|| 128 + exit.status.signal().unwrap_or(1)) as u8)
    }
}

#[cfg(test)]
mod tests;
