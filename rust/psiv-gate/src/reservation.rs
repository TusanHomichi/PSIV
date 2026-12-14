//! Shared heavy-lock and outer gate-lock reservations for `psiv-gate`.
//!
//! Coordinates `psiv-gate lock`, `psiv-gate gate`, and `psiv-gate local-inputs`
//! through one admission, wait-queue, and ancestor-verified nesting policy.

mod gate_lock;
mod status;
#[cfg(test)]
pub(crate) mod test_holder;
mod wait;

pub use gate_lock::{GateLock, GateLockError};

use self::wait::WaitError;
use crate::admission::{
    GODOT_SLOTS_ENV, LockClass, Need, QueueRank, UNITS_ENV, parse_godot_slots, parse_lock_units,
};
use crate::flock::{self, AncestorScope};
use crate::handoff;
use crate::lock_reporting::{NativeChannel, RUNNER_WAIT_ENV};
use std::env;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const HELD: &str = "PSIV_HEAVY_LOCK_HELD";
pub const CLASS: &str = "PSIV_HEAVY_LOCK_CLASS";
pub const SLOTS: &str = "PSIV_HEAVY_LOCK_SLOTS";
const PRIORITY: &str = "PSIV_LOCK_PRIORITY";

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
    parse_godot_slots(env.text(GODOT_SLOTS_ENV)?.as_deref()).map_err(|e| e.to_string())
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
    match path.canonicalize() {
        Ok(path) => Ok(path),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            let absolute = std::path::absolute(path)?;
            let Some(name) = absolute.file_name() else {
                return Err(err);
            };
            Ok(absolute.parent().ok_or(err)?.canonicalize()?.join(name))
        }
        Err(err) => Err(err),
    }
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

fn validate_nested_ancestor(path: &Path, outer: LockClass) -> Result<(), ObtainError> {
    let required = if outer.is_exclusive() {
        "an exclusive ancestor lock"
    } else {
        "an ancestor lock"
    };
    let is_regular = fs::metadata(path).is_ok_and(|meta| meta.is_file());
    if !is_regular {
        return Err(ObtainError::Refused(format!(
            "heavy lock {}: marked held ({HELD}) without {required}",
            path.display(),
        )));
    }
    let holders = flock::ancestor_holders(path, std::process::id(), AncestorScope::ExcludeSelf)
        .map_err(|err| {
            ObtainError::Refused(format!(
                "cannot verify nested heavy lock {}: {err}",
                path.display()
            ))
        })?;
    let valid = if outer.is_exclusive() {
        holders.iter().any(|holder| holder.mode.is_write())
    } else {
        !holders.is_empty()
    };
    if !valid {
        return Err(ObtainError::Refused(format!(
            "heavy lock {}: marked held ({HELD}) without {required}",
            path.display(),
        )));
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

    pub fn obtain_for_command(path: &Path, request: Request<'_>) -> Result<Self, String> {
        Self::obtain_with_env(
            path,
            request,
            Client::Command,
            &EnvView::PROCESS,
            Box::new(|| false),
        )
        .map_err(|err| match err {
            ObtainError::Refused(msg) => msg,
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
        let verify_nested = matches!(client, Client::Gate { .. } | Client::LocalBuild);
        let path = match resolved(&absolute) {
            Ok(path) => path,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                if verify_nested && marked_in(&absolute, env) {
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
                LockClass::Godot => {
                    env.text(SLOTS)
                        .map_err(ObtainError::Refused)?
                        .map_or(Ok(limit), |s| {
                            s.parse::<usize>()
                                .map_err(|_| ObtainError::Refused(format!("invalid {SLOTS}")))
                        })?
                }
                _ => 0,
            };
            if class == LockClass::Godot && request.slots > slots {
                return Err(ObtainError::Refused(format!(
                    "{} godot slots requested under a holder with {slots}",
                    request.slots
                )));
            }
            if verify_nested {
                validate_nested_ancestor(&path, outer)?;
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
        // The helper inherits the socket alone. A lock already held by
        // the requesting process (including a CLOEXEC shared descriptor)
        // cannot be detected from our own fdinfo. Check before a compatible
        // shared request can take the uncontested path.
        if let Client::Grant { .. } = client {
            let pid = u32::try_from(nix::unistd::getppid().as_raw())
                .map_err(|e| ObtainError::Refused(e.to_string()))?;
            if !flock::held_by_pid(pid, &path)
                .map_err(|e| ObtainError::Refused(e.to_string()))?
                .is_empty()
            {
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

    pub fn run(&self, argv: &[OsString], log: Option<&Path>) -> io::Result<u8> {
        let mut command = Command::new(&argv[0]);
        command.args(&argv[1..]);
        self.apply_env(&mut command);
        if let Some(path) = log {
            let file = File::create(path).map_err(|e| {
                io::Error::new(e.kind(), format!("cannot open log {}: {e}", path.display()))
            })?;
            command.stderr(file.try_clone()?).stdout(file);
        }
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(e) => {
                eprintln!("{}: {e}", argv[0].to_string_lossy());
                return Ok(if e.kind() == io::ErrorKind::NotFound {
                    127
                } else {
                    126
                });
            }
        };
        let status = child.wait()?;
        Ok(status
            .code()
            .unwrap_or_else(|| 128 + status.signal().unwrap_or(1)) as u8)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use psiv_testkit::scratch_dir;

    #[test]
    fn nested_marker_ancestor_verification_is_scoped_to_gate_and_local_build() {
        let dir = scratch_dir("reservation-nested-scope");
        let root = fs::canonicalize(dir.path()).unwrap();
        let lock = root.join("nested/heavy.lock");
        let env_overrides = vec![
            (OsString::from(HELD), Some(lock.as_os_str().to_os_string())),
            (OsString::from(CLASS), Some(OsString::from("exclusive"))),
        ];
        let env = EnvView::new(&env_overrides);

        // Gate and LocalBuild refuse forged markers without creating the lock dir.
        for (client, class) in [
            (Client::Gate { full: false }, "exclusive"),
            (Client::LocalBuild, "build"),
        ] {
            let err = Reservation::obtain_with_env(
                &lock,
                Request {
                    class,
                    priority: false,
                    slots: 1,
                },
                client,
                &env,
                Box::new(|| false),
            )
            .err()
            .expect("forged marker must refuse");
            match err {
                ObtainError::Refused(msg) => {
                    assert!(msg.contains("without an exclusive ancestor lock"), "{msg}");
                }
                ObtainError::Cancelled => panic!("unexpected cancellation"),
            }
            assert!(!lock.parent().unwrap().exists());
        }

        // Command and Grant preserve existing marker-based nesting policy.
        for client in [Client::Command, Client::Grant { gate: false }] {
            let granted = Reservation::obtain_with_env(
                &lock,
                Request {
                    class: "build",
                    priority: false,
                    slots: 1,
                },
                client,
                &env,
                Box::new(|| false),
            )
            .expect("command/grant marker policy unchanged");
            assert!(granted.is_nested());
            assert_eq!(granted.class(), LockClass::Exclusive);
        }
    }
}
