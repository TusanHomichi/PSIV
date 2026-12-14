//! Coordination shared by command wrappers and Python clients. Admission
//! either produces a live set of lock files or reuses the caller's grant.
mod args;
pub(crate) mod gate_lock;
mod status;
#[cfg(test)]
pub(crate) mod test_holder;
mod wait;

use self::args::{Action, Request};
use self::wait::WaitError;
use psiv_gate::admission::{
    GODOT_SLOTS_ENV, LockClass, Need, QueueRank, UNITS_ENV, parse_godot_slots, parse_lock_units,
};
use psiv_gate::flock::{self, AncestorScope};
use psiv_gate::handoff;
use psiv_gate::locations::LockPaths;
use psiv_gate::lock_reporting::NativeChannel;
use std::env;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

pub(crate) const HELD: &str = "PSIV_HEAVY_LOCK_HELD";
pub(crate) const CLASS: &str = "PSIV_HEAVY_LOCK_CLASS";
pub(crate) const SLOTS: &str = "PSIV_HEAVY_LOCK_SLOTS";
const PRIORITY: &str = "PSIV_LOCK_PRIORITY";

fn usage() {
    eprintln!("usage: psiv-gate lock [--gate | status | slots | check-parent]");
    eprintln!(
        "       psiv-gate lock run [--priority] --class CLASS [--slots N] [--log FILE] -- COMMAND..."
    );
    for class in LockClass::ALL {
        let cost = class
            .units_per_holder()
            .map_or_else(|| "exclusive".to_owned(), |n| format!("{n} unit(s)"));
        eprintln!("  {class}  {cost}");
    }
}

fn refusal(path: &Path, pid: u32) -> String {
    format!(
        "heavy lock {} is already held by your parent pid {pid}; use `python3 tools/heavy_lock.py run --class CLASS -- <command>` or run without a wrapper",
        path.display()
    )
}

fn config(key: &str) -> Result<Option<String>, String> {
    match env::var(key) {
        Ok(value) if !value.is_empty() => Ok(Some(value)),
        Ok(_) | Err(env::VarError::NotPresent) => Ok(None),
        Err(env::VarError::NotUnicode(_)) => Err(format!("{key} must be text")),
    }
}

fn cap() -> Result<usize, String> {
    parse_godot_slots(config(GODOT_SLOTS_ENV)?.as_deref()).map_err(|e| e.to_string())
}

fn budget() -> Result<Option<usize>, String> {
    parse_lock_units(config(UNITS_ENV)?.as_deref()).map_err(|e| e.to_string())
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

fn marked(path: &Path) -> bool {
    env::var_os(HELD).as_deref() == Some(path.as_os_str())
}

/// Whether `PSIV_HEAVY_LOCK_HELD` currently names `path`'s canonical location.
pub(crate) fn is_heavy_lock_marked(path: &Path) -> bool {
    let Ok(absolute) = std::path::absolute(path) else {
        return false;
    };
    let candidate = resolved(&absolute).unwrap_or(absolute);
    marked(&candidate)
}

fn check_parent(path: &Path) -> Result<(), String> {
    if path.try_exists().map_err(|e| e.to_string())? {
        let path = path.canonicalize().map_err(|e| e.to_string())?;
        if !marked(&path)
            && let Some(parent) = flock::raw_flock_parent(&path, AncestorScope::IncludeSelf)
                .map_err(|e| e.to_string())?
        {
            return Err(refusal(&path, parent.pid));
        }
    }
    Ok(())
}

#[derive(Debug)]
pub(crate) enum ObtainError {
    Refused(String),
    Cancelled,
}

pub(crate) struct Reservation {
    path: PathBuf,
    class: LockClass,
    slots: usize,
    // Empty only for nested clients. Dropping each file closes our reference.
    files: Vec<File>,
}

impl Reservation {
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) const fn class(&self) -> LockClass {
        self.class
    }

    pub(crate) const fn slots(&self) -> usize {
        self.slots
    }

    pub(crate) fn is_nested(&self) -> bool {
        self.files.is_empty()
    }

    pub(crate) fn primary_file(&self) -> Option<&File> {
        self.files.first()
    }
}

enum Client {
    Command,
    Grant { gate: bool },
    Gate { full: bool },
}

pub(crate) fn obtain_for_gate(
    path: &Path,
    full: bool,
    should_stop: Box<dyn Fn() -> bool + Send>,
) -> Result<Reservation, ObtainError> {
    let request = Request {
        class: LockClass::Exclusive.as_str(),
        slots: 1,
        priority: false,
    };
    Reservation::obtain_with(path, request, Client::Gate { full }, should_stop)
}

impl Reservation {
    fn obtain(path: &Path, request: Request<'_>, client: Client) -> Result<Self, String> {
        Self::obtain_with(path, request, client, Box::new(|| false)).map_err(|err| match err {
            ObtainError::Refused(msg) => msg,
            ObtainError::Cancelled => "cancelled".into(),
        })
    }

    fn obtain_with(
        path: &Path,
        request: Request<'_>,
        client: Client,
        should_stop: Box<dyn Fn() -> bool + Send>,
    ) -> Result<Self, ObtainError> {
        if should_stop() {
            return Err(ObtainError::Cancelled);
        }
        let class = request
            .class
            .parse::<LockClass>()
            .map_err(|e| ObtainError::Refused(e.to_string()))?;
        let limit = cap().map_err(ObtainError::Refused)?;
        let units = budget().map_err(ObtainError::Refused)?;
        let absolute =
            std::path::absolute(path).map_err(|e| ObtainError::Refused(e.to_string()))?;
        let dir = absolute
            .parent()
            .ok_or_else(|| ObtainError::Refused("missing lock directory".into()))?;
        fs::create_dir_all(dir)
            .map_err(|e| ObtainError::Refused(format!("{}: {e}", dir.display())))?;
        let path = resolved(&absolute)
            .map_err(|e| ObtainError::Refused(format!("{}: {e}", absolute.display())))?;
        if marked(&path) {
            let outer = config(CLASS)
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
                    config(SLOTS)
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
        let priority =
            request.priority || env::var_os(PRIORITY).as_deref() == Some(OsStr::new("1"));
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
            Client::Command => wait::channel_for(false),
        };
        let grant =
            wait::acquire_with_channel(&path, need, rank, channel, should_stop).map_err(|err| {
                match err {
                    WaitError::Refused(msg) => ObtainError::Refused(msg),
                    WaitError::Cancelled => ObtainError::Cancelled,
                }
            })?;
        Ok(Self {
            path,
            class,
            slots: grant.granted_slots(),
            files: grant.into_files(),
        })
    }

    fn send(self, socket: i32) -> Result<(), String> {
        let grant = handoff::Grant {
            path: self.path,
            lock_class: self.class.to_string(),
            slots: u32::try_from(self.slots).map_err(|_| "too many slots for the receiver")?,
            nested: self.files.is_empty(),
            count: self.files.len(),
        };
        handoff::send_grant(socket, &grant, self.files).map_err(|e| e.to_string())
    }

    fn run(&self, argv: &[OsString], log: Option<&Path>) -> io::Result<u8> {
        let mut command = Command::new(&argv[0]);
        command
            .args(&argv[1..])
            .env(HELD, &self.path)
            .env(CLASS, self.class.as_str())
            .env(SLOTS, self.slots.to_string());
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

/// The client can disappear while we are queued in a blocking flock.
/// Arm the parent-death signal before probing the socket so a client
/// that exited even before exec cannot leave a waiter behind.
fn bind_to_client(socket: i32) -> Result<(), String> {
    use nix::errno::Errno;
    use nix::sys::{
        prctl,
        signal::Signal,
        socket::{MsgFlags, recv},
    };
    prctl::set_pdeathsig(Some(Signal::SIGKILL)).map_err(|e| e.to_string())?;
    handoff::validate_seqpacket_socket(socket).map_err(|e| e.to_string())?;
    // This protocol only sends grants. Consume a stray packet before
    // refusing it so a peer can distinguish EOF from a connection reset.
    match recv(socket, &mut [0u8], MsgFlags::MSG_DONTWAIT) {
        Err(Errno::EAGAIN) => Ok(()),
        Ok(0) => Err("lock client closed the handoff socket".into()),
        Ok(_) => Err("unexpected request on the grant socket".into()),
        Err(e) => Err(format!("invalid handoff socket: {e}")),
    }
}

fn dispatch(action: Action<'_>) -> Result<u8, String> {
    if let Action::GateLock { socket, .. } | Action::Acquire { socket, .. } = &action {
        bind_to_client(*socket)?;
    }
    let paths = LockPaths::current().map_err(|e| e.to_string())?;
    match action {
        Action::Path { gate } => {
            let path = if gate { paths.gate } else { paths.heavy };
            let mut out = io::stdout().lock();
            out.write_all(path.as_os_str().as_bytes())
                .and_then(|_| writeln!(out))
                .map_err(|e| e.to_string())?;
        }
        Action::GateLock { path, wait, socket } => gate_lock::acquire(&path, wait, socket)?,
        Action::Status => {
            status::print(paths.heavy, cap()?, budget()?).map_err(|e| e.to_string())?
        }
        Action::CheckParent => check_parent(&paths.heavy)?,
        Action::Run { options, argv, log } => {
            let acquired = Reservation::obtain(&paths.heavy, options, Client::Command)?;
            return Ok(acquired.run(argv, log.as_deref()).unwrap_or_else(|e| {
                eprintln!("psiv-gate lock: {e}");
                1
            }));
        }
        Action::Acquire {
            options,
            gate,
            socket,
        } => Reservation::obtain(&paths.heavy, options, Client::Grant { gate })?.send(socket)?,
    }
    Ok(0)
}

pub(super) fn main(args: &[OsString]) -> ExitCode {
    if let [key] = args {
        if key == "--help" || key == "-h" {
            usage();
            return ExitCode::SUCCESS;
        }
        if key == "slots" {
            return match cap() {
                Ok(n) => {
                    println!("{n}");
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("{e}");
                    ExitCode::from(2)
                }
            };
        }
    }
    let action = match args::parse(args) {
        Ok(action) => action,
        Err(e) => {
            eprintln!("psiv-gate lock: {e}");
            usage();
            return ExitCode::from(2);
        }
    };
    match dispatch(action) {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("{e}");
            ExitCode::from(2)
        }
    }
}
